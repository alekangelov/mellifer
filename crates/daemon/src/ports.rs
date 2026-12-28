//! Ports on boxes, reachable at `127.0.0.1:<port>` on this computer.
//!
//! A forward is opened by the user (`box.forward`) or by itself: one ssh per
//! box runs a small loop that prints which TCP ports the box user listens on,
//! and the daemon opens and closes forwards to match. Only the box user's own
//! ports in [`AUTO_PORTS`] count, so sshd, system services and short-lived
//! ephemeral ports stay out.
//!
//! Where ssh can share a connection, forwards go through the box's
//! ControlMaster (`ssh -O forward`). Windows OpenSSH can't, so there each
//! forward is its own `ssh -N -L`, restarted when it dies and after the
//! computer slept.
//!
//! Forwards of a project also have a name, see [`crate::proxy`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::ops::Range;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use mellifer_core::BoxHost;
use mellifer_core::ports::{
    Listening, PortOwner, Reach, SCAN_END, WSL_BOX, is_ssh, is_web, listening_port, port_owner,
    port_watch_script, project_of,
};
use mellifer_core::remote::{printable, sh_c};
use mellifer_protocol::ForwardView;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::boxes::{CHECK_TIMEOUT, checked, fail_step, opts, ssh_ctl, ssh_sh};
use crate::proxy::{self, Route};
use crate::{Daemon, Error, Result};

/// Ports that are forwarded by themselves: not privileged, not ephemeral.
const AUTO_PORTS: Range<u16> = 1024..32768;
/// At most this many automatic forwards per box, so a box can't take over
/// this computer's ports.
const MAX_AUTO: usize = 20;
/// Scans in a row a port must be missing before its forward closes (a dev
/// server restarting shouldn't lose it).
const GONE_SCANS: u8 = 3;
/// Failed tries before a port is left alone until it closes on the box.
const MAX_FAILURES: u8 = 3;
/// How far above a taken port to look for a free one.
const LOCAL_SEARCH: u16 = 50;
/// How long a new tunnel may take to connect.
const TUNNEL_TIMEOUT: Duration = Duration::from_secs(20);
/// Dead tunnels brought back at a time: sshd turns away a rush of logins.
const REVIVE_AT_ONCE: usize = 4;
/// For tunnels and the watcher, before the usual options (ssh takes the first
/// of each): find out in half a minute that a connection is dead, and don't
/// spend long on a network that isn't back yet.
const LASTING: [&str; 6] = [
    "-o",
    "ServerAliveInterval=10",
    "-o",
    "ServerAliveCountMax=3",
    "-o",
    "ConnectTimeout=8",
];
/// How often tunnels are looked after.
const KEEP_EVERY: Duration = Duration::from_secs(1);
/// The clock moving this much in one [`KEEP_EVERY`] means the computer slept.
const SLEPT: Duration = Duration::from_secs(10);
/// The longest line taken from a box.
const MAX_LINE: u64 = 16 * 1024;
/// At most this many processes remembered per box.
const MAX_OWNERS: usize = 1024;
/// The watcher prints every few seconds; silence this long means it hangs.
const WATCH_SILENCE: Duration = Duration::from_secs(60);
const WATCH_RETRY_MIN: Duration = Duration::from_secs(2);
const WATCH_RETRY_MAX: Duration = Duration::from_secs(60);

/// What the daemon knows about forwards.
pub(crate) struct Ports {
    /// In the order they were opened.
    list: Mutex<Vec<Fwd>>,
    /// Numbers for [`Fwd::id`].
    ids: AtomicU64,
    /// Without a ControlMaster: the ssh behind each forward, by local port.
    tunnels: Mutex<HashMap<u16, Tunnel>>,
    /// Held while forwards change, so two changes can't pick the same port.
    change: tokio::sync::Mutex<()>,
    auto: Mutex<HashMap<String, Auto>>,
    watchers: Mutex<HashMap<String, Watcher>>,
    /// Looks after the tunnels.
    keeper: Mutex<Option<Task>>,
    /// Told when a box answers again, for watchers waiting to retry.
    online: Notify,
    reviving: Arc<Semaphore>,
    /// The proxy for names and its port, once a forward has a name.
    names: Mutex<Option<(u16, Task)>>,
}

impl Default for Ports {
    fn default() -> Self {
        Self {
            list: Default::default(),
            ids: Default::default(),
            tunnels: Default::default(),
            change: Default::default(),
            auto: Default::default(),
            watchers: Default::default(),
            keeper: Default::default(),
            online: Notify::new(),
            reviving: Arc::new(Semaphore::new(REVIVE_AT_ONCE)),
            names: Default::default(),
        }
    }
}

/// An open forward.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fwd {
    /// Higher is newer.
    id: u64,
    /// Without the `url`, which depends on the others.
    view: ForwardView,
    /// Where on the box it leads.
    to: Reach,
}

/// What a box printed in one scan.
#[derive(Debug, Clone, Default)]
struct Scan {
    open: BTreeMap<u16, Listening>,
    /// By socket inode.
    owners: HashMap<u64, PortOwner>,
}

/// Automatic forwarding for one box.
#[derive(Debug, Default)]
struct Auto {
    /// Ports the user closed: left alone until they close on the box too.
    dismissed: HashSet<u16>,
    failures: HashMap<u16, u8>,
    /// The box is a WSL distro. One on this PC shares its `localhost` already.
    wsl: bool,
    /// WSL only: ports that nobody had here in the last scan.
    unshared: HashSet<u16>,
    /// WSL only: servers that Windows shares, by port, with their inode.
    shared: HashMap<u16, u64>,
    /// Forwarded ports not seen in the last scans.
    missing: HashMap<u16, u8>,
    /// The last scan.
    scan: Scan,
}

struct Tunnel {
    /// The [`Fwd::id`] it carries.
    id: u64,
    /// `None` while it is down and waiting for `retry_at`.
    child: Option<Child>,
    retry_at: Instant,
    /// Tries that failed since it was last up.
    fails: u32,
    /// A try is under way.
    busy: bool,
}

type Watcher = Task;

/// Ends with its handle.
struct Task(JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn forwards(d: &Daemon) -> Vec<ForwardView> {
    let port = lock(&d.inner.ports.names).as_ref().map(|n| n.0);
    let list = lock(&d.inner.ports.list);
    list.iter()
        .map(|f| ForwardView {
            url: port.and_then(|p| Some(format!("http://{}.localhost:{p}/", name_of(&list, f)?))),
            ..f.view.clone()
        })
        .collect()
}

/// The forwards of one box.
fn of_box(d: &Daemon, name: &str) -> Vec<Fwd> {
    let list = lock(&d.inner.ports.list);
    let mine = list.iter().filter(|f| f.view.box_name == name);
    mine.cloned().collect()
}

fn spec(f: &Fwd) -> String {
    format!(
        "127.0.0.1:{}:{}:{}",
        f.view.local_port, f.to, f.view.remote_port
    )
}

// ---- names ----

/// The project's part of a name; `None` when it can't be in one, or a browser
/// has no use for it.
fn project_slug(v: &ForwardView) -> Option<String> {
    let p = v.project.as_deref()?;
    let ok = is_web(v.remote_port, v.command.as_deref())
        && p.contains(|c: char| c.is_ascii_alphanumeric());
    ok.then(|| mellifer_core::slug(p, 40))
}

/// The forward behind `shop` (the project's newest) or `3000-shop`.
fn find<'a>(list: &'a [Fwd], name: &str) -> Option<&'a Fwd> {
    let newest = |slug: &str, port: Option<u16>| {
        list.iter()
            .filter(|f| port.is_none_or(|p| p == f.view.remote_port))
            .filter(|f| project_slug(&f.view).as_deref() == Some(slug))
            .max_by_key(|f| f.id)
    };
    newest(name, None).or_else(|| {
        let (port, slug) = name.split_once('-')?;
        newest(slug, Some(port.parse().ok()?))
    })
}

/// The shortest name that leads to `f`.
fn name_of(list: &[Fwd], f: &Fwd) -> Option<String> {
    let slug = project_slug(&f.view)?;
    let long = format!("{}-{slug}", f.view.remote_port);
    [slug, long]
        .into_iter()
        .find(|n| find(list, n).is_some_and(|x| x.id == f.id))
}

/// Start the proxy when the first of `views` can have a name. The caller holds
/// `change`, and calls this before it lists them: a client that hears of a new
/// port should get its name with it.
async fn serve_names(d: &Daemon, views: &[ForwardView]) {
    // No port is opened on a box.
    if d.inner.always_on {
        return;
    }
    let wanted = views.iter().any(|v| project_slug(v).is_some());
    if !wanted || lock(&d.inner.ports.names).is_some() {
        return;
    }
    let Some((port, listeners)) = proxy::bind(proxy::PORT).await else {
        return;
    };
    let d2 = d.clone();
    let routes: proxy::Routes = Arc::new(move |name| {
        let list = lock(&d2.inner.ports.list);
        let v = &find(&list, name)?.view;
        let what = v.command.as_deref().unwrap_or("The server");
        Some(Route {
            local_port: v.local_port,
            remote_port: v.remote_port,
            what: format!("{what} on port {} of box {}", v.remote_port, v.box_name),
        })
    });
    eprintln!("melliferd: names like shop.localhost:{port} lead to the ports of boxes");
    let task = Task(tokio::spawn(proxy::serve(listeners, routes)));
    *lock(&d.inner.ports.names) = Some((port, task));
}

// ---- opening and closing ----

/// Make sure the box's ControlMaster is up (a no-op command starts it).
async fn ensure_master(d: &Daemon, host: &BoxHost) -> Result<()> {
    if ssh_ctl(d, host, "check", &[]).await.ok() {
        return Ok(());
    }
    let out = ssh_sh(d, host, "true", CHECK_TIMEOUT).await;
    if out.ok() {
        Ok(())
    } else {
        Err(fail_step(d, host, "could not connect", &out))
    }
}

/// Whether something answers on `port` on this computer, over IPv4 or IPv6
/// (a browser asked for `localhost` may try either).
pub(crate) async fn answers(port: u16) -> bool {
    let up = |a: SocketAddr| async move {
        matches!(
            tokio::time::timeout(
                Duration::from_millis(250),
                tokio::net::TcpStream::connect(a)
            )
            .await,
            Ok(Ok(_))
        )
    };
    let (v4, v6) = tokio::join!(
        up((Ipv4Addr::LOCALHOST, port).into()),
        up((Ipv6Addr::LOCALHOST, port).into())
    );
    v4 || v6
}

/// Whether something listens on `port` at this computer's own address, over
/// IPv4 or IPv6, without a connection to it: who listens could be an sshd, or
/// a database that notes each one. Windows says so of what listens in a WSL
/// that shares its ports, too.
fn is_taken(port: u16) -> bool {
    let bind = |a: SocketAddr| std::net::TcpListener::bind(a).map(drop);
    [
        (Ipv4Addr::LOCALHOST, port).into(),
        (Ipv6Addr::LOCALHOST, port).into(),
    ]
    .into_iter()
    .any(|a| bind(a).is_err_and(|e| e.kind() == std::io::ErrorKind::AddrInUse))
}

/// Whether a forward can listen on `port`. Binding alone isn't enough: on
/// Windows it succeeds next to a server listening on every address.
async fn free(port: u16) -> bool {
    std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok() && !answers(port).await
}

/// `ssh -N -L …` for one forward, up when this returns.
async fn start_tunnel(d: &Daemon, host: &BoxHost, f: &Fwd) -> Result<Child> {
    checked(host)?;
    let mut c = Command::new(&d.inner.cfg.ssh_bin);
    c.args(LASTING)
        .args(opts(d))
        .args(["-o", "ExitOnForwardFailure=yes"])
        .args(["-N", "-L"])
        .arg(spec(f))
        .arg("--")
        .arg(&host.destination)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    mellifer_sys::isolate(c.as_std_mut());
    let failed = |why: &str| {
        Error::Invalid(format!(
            "could not forward port {} of box {}: {}",
            f.view.remote_port,
            f.view.box_name,
            printable(why, 300)
        ))
    };
    let mut child = c.spawn().map_err(|e| failed(&e.to_string()))?;
    if let Some(pid) = child.id() {
        let _ = mellifer_sys::die_with_us(pid);
    }
    // Keep reading stderr: ssh writes a line for every refused connection,
    // and a full pipe would stall the tunnel.
    let last = Arc::new(Mutex::new(String::new()));
    if let Some(err) = child.stderr.take() {
        let last = last.clone();
        tokio::spawn(async move {
            let mut err = BufReader::new(err);
            let mut l = Vec::new();
            // It lives as long as the tunnel, so no line may grow for ever.
            while matches!(
                (&mut err).take(MAX_LINE).read_until(b'\n', &mut l).await,
                Ok(1..)
            ) {
                let text = String::from_utf8_lossy(&l);
                if !text.trim().is_empty() {
                    *lock(&last) = text.trim().to_string();
                }
                l.clear();
            }
        });
    }
    let until = Instant::now() + TUNNEL_TIMEOUT;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            // Let the reader take the last line.
            tokio::time::sleep(Duration::from_millis(50)).await;
            let why = lock(&last).clone();
            return Err(failed(&if why.is_empty() {
                format!("ssh ended ({status})")
            } else {
                why
            }));
        }
        // A connection to it would go on to the server on the box.
        if is_taken(f.view.local_port) {
            return Ok(child);
        }
        if Instant::now() >= until {
            return Err(failed("ssh took too long to connect"));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Open a forward and list it. The caller holds `change`.
async fn open(d: &Daemon, host: &BoxHost, view: ForwardView, to: Reach) -> Result<()> {
    let id = d.inner.ports.ids.fetch_add(1, Ordering::Relaxed);
    let f = Fwd { id, view, to };
    if d.inner.cfg.ssh_mux {
        ensure_master(d, host).await?;
        let out = ssh_ctl(d, host, "forward", &["-L".into(), spec(&f)]).await;
        if !out.ok() {
            return Err(Error::Invalid(format!(
                "could not forward port {} of box {}: {}",
                f.view.remote_port,
                f.view.box_name,
                out.why()
            )));
        }
    } else {
        if !free(f.view.local_port).await {
            return Err(Error::Invalid(format!(
                "port {} is already used on {}; pick another with {}:<local port>",
                f.view.local_port,
                mellifer_sys::THIS_MACHINE,
                f.view.remote_port
            )));
        }
        let child = start_tunnel(d, host, &f).await?;
        lock(&d.inner.ports.tunnels).insert(
            f.view.local_port,
            Tunnel {
                id,
                child: Some(child),
                retry_at: Instant::now(),
                fails: 0,
                busy: false,
            },
        );
    }
    lock(&d.inner.ports.list).push(f);
    Ok(())
}

/// Take `f` off the list and stop it. The caller holds `change`.
async fn close(d: &Daemon, host: Option<&BoxHost>, f: &Fwd) {
    lock(&d.inner.ports.list).retain(|x| x.id != f.id);
    if d.inner.cfg.ssh_mux {
        if let Some(host) = host {
            let _ = ssh_ctl(d, host, "cancel", &["-L".into(), spec(f)]).await;
        }
        return;
    }
    let child = lock(&d.inner.ports.tunnels)
        .remove(&f.view.local_port)
        .and_then(|t| t.child);
    if let Some(mut c) = child {
        // An ssh that only carries a port, not an agent run.
        let _ = c.kill().await;
    }
}

/// Forward `127.0.0.1:<local>` here to `localhost:<remote>` on the box.
/// `local_port` 0: the forward there is, else one that closes by itself.
pub async fn forward(
    d: &Daemon,
    name: &str,
    remote_port: u16,
    local_port: u16,
) -> Result<ForwardView> {
    if remote_port == 0 {
        return Err(Error::Invalid("ports must be 1-65535".into()));
    }
    let host = d.db(|s| s.box_named(name))?;
    let _change = d.inner.ports.change.lock().await;
    let any = local_port == 0;
    let local_port = if any {
        let is = |v: &ForwardView| v.box_name == host.name && v.remote_port == remote_port;
        if let Some(v) = forwards(d).into_iter().find(is) {
            return Ok(v);
        }
        pick_local(d, remote_port)
            .await
            .ok_or_else(|| Error::Invalid(format!("no free local port near {remote_port}")))?
    } else {
        local_port
    };
    let taken = {
        let mut list = lock(&d.inner.ports.list);
        let other = list.iter_mut().find(|f| f.view.local_port == local_port);
        match other.map(|f| &mut f.view) {
            Some(v) if v.box_name == host.name && v.remote_port == remote_port => {
                // It may have opened by itself; now the user asked for it.
                v.auto = false;
                true
            }
            Some(v) => {
                return Err(Error::Invalid(format!(
                    "local port {local_port} already forwards to {}:{}",
                    v.box_name, v.remote_port
                )));
            }
            None => false,
        }
    };
    if !taken {
        let scan = lock(&d.inner.ports.auto)
            .get(name)
            .map(|a| a.scan.clone())
            .unwrap_or_default();
        let mut v = ForwardView {
            box_name: host.name.clone(),
            remote_port,
            local_port,
            // A click on a link isn't a wish to keep it.
            auto: any,
            ..Default::default()
        };
        describe(&mut v, &scan, &box_projects(d, name));
        let to = scan.open.get(&remote_port).map(|l| l.reach);
        serve_names(d, std::slice::from_ref(&v)).await;
        open(d, &host, v, to.unwrap_or_default()).await?;
    }
    forwards(d)
        .into_iter()
        .find(|v| v.local_port == local_port)
        .ok_or_else(|| Error::Invalid(format!("port {remote_port} was closed again")))
}

/// Name and path of the projects on a box, and of the copies chats have.
fn box_projects(d: &Daemon, name: &str) -> Vec<(String, String)> {
    let all = d.db(|s| s.projects()).unwrap_or_default();
    all.into_iter()
        .filter(|p| p.box_name.as_deref() == Some(name))
        .map(|p| (p.name, p.path))
        .chain(crate::copies::on(d, name))
        .collect()
}

/// Fill in what listens on the port, from a scan that has it.
fn describe(v: &mut ForwardView, scan: &Scan, projects: &[(String, String)]) {
    let Some(l) = scan.open.get(&v.remote_port) else {
        return;
    };
    let owner = scan.owners.get(&l.inode);
    v.pid = owner.map(|o| o.pid);
    v.command = owner.and_then(|o| o.command.clone());
    v.project = owner.and_then(|o| {
        project_of(
            &o.cwd,
            projects.iter().map(|(n, p)| (n.as_str(), p.as_str())),
        )
    });
}

pub async fn unforward(d: &Daemon, name: &str, local_port: u16) -> Result<ForwardView> {
    let _change = d.inner.ports.change.lock().await;
    let f = of_box(d, name)
        .into_iter()
        .find(|f| f.view.local_port == local_port)
        .ok_or_else(|| {
            Error::Invalid(format!(
                "box {name} has no forward on local port {local_port}"
            ))
        })?;
    // Otherwise the next scan would open it again.
    lock(&d.inner.ports.auto)
        .entry(name.to_string())
        .or_default()
        .dismissed
        .insert(f.view.remote_port);
    let host = d.db(|s| s.box_named(name)).ok();
    close(d, host.as_ref(), &f).await;
    Ok(f.view)
}

/// Turn automatic forwarding for a box on or off. Off closes what it opened;
/// forwards the user asked for stay.
pub async fn set_auto(d: &Daemon, name: &str, on: bool) -> Result<()> {
    d.db(|s| s.set_auto_ports(name, on))?;
    if on {
        if let Some(a) = lock(&d.inner.ports.auto).get_mut(name) {
            a.dismissed.clear();
            a.failures.clear();
        }
        d.wake();
        return Ok(());
    }
    lock(&d.inner.ports.watchers).remove(name);
    let _change = d.inner.ports.change.lock().await;
    let host = d.db(|s| s.box_named(name)).ok();
    for f in of_box(d, name) {
        if f.view.auto {
            close(d, host.as_ref(), &f).await;
        }
    }
    Ok(())
}

/// Close everything open to a box (on `box.remove`).
pub async fn disconnect(d: &Daemon, host: &BoxHost) {
    lock(&d.inner.ports.watchers).remove(&host.name);
    {
        let _change = d.inner.ports.change.lock().await;
        for f in of_box(d, &host.name) {
            close(d, Some(host), &f).await;
        }
        lock(&d.inner.ports.auto).remove(&host.name);
    }
    if d.inner.cfg.ssh_mux {
        let _ = ssh_ctl(d, host, "exit", &[]).await;
    }
}

/// End watchers, tunnels and the proxy when the daemon stops.
pub(crate) fn stop_all(d: &Daemon) {
    *lock(&d.inner.ports.keeper) = None;
    *lock(&d.inner.ports.names) = None;
    lock(&d.inner.ports.watchers).clear();
    lock(&d.inner.ports.tunnels).clear(); // killed on drop
}

// ---- keeping them up ----

/// Keep boxes with forwards connected: an idle ControlMaster exits after
/// ControlPersist (10 min) and takes its forwards with it. A short command
/// resets that timer; a master that died is started again with its forwards.
pub async fn keep_masters(d: &Daemon) {
    if !d.inner.cfg.ssh_mux {
        return;
    }
    let fw = lock(&d.inner.ports.list).clone();
    let names: BTreeSet<String> = fw.iter().map(|f| f.view.box_name.clone()).collect();
    for name in names {
        let Ok(host) = d.db(|s| s.box_named(&name)) else {
            continue;
        };
        let alive = ssh_ctl(d, &host, "check", &[]).await.ok();
        if ssh_sh(d, &host, "true", CHECK_TIMEOUT).await.ok() && !alive {
            for f in fw.iter().filter(|f| f.view.box_name == name) {
                let _ = ssh_ctl(d, &host, "forward", &["-L".into(), spec(f)]).await;
            }
        }
    }
}

/// Look after the tunnels every second, and notice when the computer slept:
/// connections from before are dead then, but take a while to say so.
async fn keep(d: Daemon) {
    loop {
        let before = SystemTime::now();
        tokio::time::sleep(KEEP_EVERY).await;
        if slept(before, SystemTime::now()) {
            woke(&d);
        }
        if !d.inner.cfg.ssh_mux {
            revive_tunnels(&d);
        }
    }
}

/// Whether the computer slept between two looks at its clock, a second apart.
fn slept(before: SystemTime, now: SystemTime) -> bool {
    now.duration_since(before).is_ok_and(|gap| gap >= SLEPT)
}

/// Connect everything again. Only the daemon's own ssh processes end.
fn woke(d: &Daemon) {
    eprintln!("melliferd: back from sleep; connecting ports again");
    if d.inner.cfg.ssh_mux {
        // Agent runs may share the master: check it, never end it.
        let d = d.clone();
        tokio::spawn(async move { keep_masters(&d).await });
    }
    for t in lock(&d.inner.ports.tunnels).values_mut() {
        t.child = None; // killed on drop
        t.retry_at = Instant::now();
        t.fails = 0;
    }
    // The scheduler starts them again at once.
    lock(&d.inner.ports.watchers).clear();
    d.wake();
}

/// How long to wait after the `fails`th failed try. Quick for the first two
/// minutes: a network comes back some seconds after a drop or a sleep.
fn retry_wait(fails: u32) -> Duration {
    Duration::from_secs(match fails {
        0..5 => u64::from(fails).max(1),
        5..24 => 5,
        _ => 15,
    })
}

/// Restart tunnels whose ssh ended (the network dropped, the box rebooted),
/// each on the port it had.
fn revive_tunnels(d: &Daemon) {
    let now = Instant::now();
    let mut due = Vec::new();
    for t in lock(&d.inner.ports.tunnels).values_mut() {
        if t.child
            .as_mut()
            .is_some_and(|c| !matches!(c.try_wait(), Ok(None)))
        {
            t.child = None;
        }
        if t.child.is_none() && !t.busy && t.retry_at <= now {
            t.busy = true;
            due.push(t.id);
        }
    }
    for id in due {
        let d = d.clone();
        tokio::spawn(async move {
            let child = revive(&d, id).await;
            let up = child.is_some();
            // Unless it was closed meanwhile: then the new ssh ends here.
            let mut tunnels = lock(&d.inner.ports.tunnels);
            if let Some(t) = tunnels.values_mut().find(|t| t.id == id) {
                t.busy = false;
                t.child = child;
                t.fails = if up { 0 } else { t.fails + 1 };
                t.retry_at = Instant::now() + retry_wait(t.fails);
            }
            drop(tunnels);
            if up {
                d.inner.ports.online.notify_waiters();
            }
        });
    }
}

async fn revive(d: &Daemon, id: u64) -> Option<Child> {
    let _slot = d.inner.ports.reviving.clone().acquire_owned().await.ok()?;
    let f = lock(&d.inner.ports.list)
        .iter()
        .find(|f| f.id == id)
        .cloned()?;
    let host = d.db(|s| s.box_named(&f.view.box_name)).ok()?;
    if !free(f.view.local_port).await {
        return None;
    }
    start_tunnel(d, &host, &f).await.ok()
}

// ---- opening them by themselves ----

/// Called on every scheduler tick: one watcher per box that wants one.
pub fn supervise(d: &Daemon) {
    lock(&d.inner.ports.keeper).get_or_insert_with(|| Task(tokio::spawn(keep(d.clone()))));
    if !d.inner.cfg.auto_ports {
        return;
    }
    let Ok(wanted) = d.db(|s| {
        let on = s.auto_port_boxes()?;
        let rentals = s.box_rentals()?;
        Ok(s.boxes()?
            .into_iter()
            // Not before its first check, and not while a rented box installs:
            // the readiness poll makes the first contact.
            .filter(|b| {
                b.check.is_some()
                    && on.contains(&b.name)
                    && rentals.get(&b.name).and_then(|r| r.provision.as_deref())
                        != Some(mellifer_store::provision::INSTALLING)
            })
            .map(|b| b.name)
            .collect::<BTreeSet<String>>())
    }) else {
        return;
    };
    let mut w = lock(&d.inner.ports.watchers);
    w.retain(|name, w| wanted.contains(name) && !w.0.is_finished());
    for name in wanted {
        w.entry(name.clone())
            .or_insert_with(|| Task(tokio::spawn(watch(d.clone(), name))));
    }
}

/// Follow one box's listening ports, reconnecting when ssh ends.
async fn watch(d: Daemon, name: String) {
    let mut wait = WATCH_RETRY_MIN;
    loop {
        let Ok(host) = d.db(|s| s.box_named(&name)) else {
            return;
        };
        if watch_once(&d, &host).await {
            wait = WATCH_RETRY_MIN;
        }
        let online = d.inner.ports.online.notified();
        let _ = tokio::time::timeout(wait, online).await;
        wait = (wait * 2).min(WATCH_RETRY_MAX);
    }
}

/// One ssh until it ends. True if it got at least one full scan.
async fn watch_once(d: &Daemon, host: &BoxHost) -> bool {
    if checked(host).is_err() {
        return false;
    }
    let mut c = Command::new(&d.inner.cfg.ssh_bin);
    c.args(LASTING)
        .args(opts(d))
        .arg(&host.destination)
        .arg("--")
        .arg(sh_c(port_watch_script()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    mellifer_sys::isolate(c.as_std_mut());
    let Ok(mut child) = c.spawn() else {
        return false;
    };
    if let Some(pid) = child.id() {
        let _ = mellifer_sys::die_with_us(pid);
    }
    let Some(out) = child.stdout.take() else {
        return false;
    };
    let mut out = BufReader::new(out);
    let mut scan = Scan::default();
    let mut scanned = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        let mut one = (&mut out).take(MAX_LINE);
        let read = tokio::time::timeout(WATCH_SILENCE, one.read_until(b'\n', &mut line));
        if !matches!(read.await, Ok(Ok(1..))) || !line.ends_with(b"\n") {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\r', '\n']);
        if text.trim() == SCAN_END {
            if !scanned {
                // It is a new connection: what failed before may work now.
                if let Some(a) = lock(&d.inner.ports.auto).get_mut(&host.name) {
                    a.failures.clear();
                }
            }
            scanned = true;
            let open: HashSet<u64> = scan.open.values().map(|l| l.inode).collect();
            scan.owners.retain(|i, _| open.contains(i));
            apply(d, host, &scan).await;
            scan.open.clear();
        } else if text.trim() == WSL_BOX {
            lock(&d.inner.ports.auto)
                .entry(host.name.clone())
                .or_default()
                .wsl = cfg!(windows);
        } else if let Some(l) = listening_port(text) {
            let known = scan.open.entry(l.port).or_insert(l);
            if l.reach.better_than(known.reach) {
                *known = l;
            }
        } else if let Some((inode, owner)) = port_owner(text)
            && scan.owners.len() < MAX_OWNERS
        {
            scan.owners.insert(inode, owner);
        }
    }
    let _ = child.kill().await;
    scanned
}

/// What a scan changes: remote ports to open, and forwards to close.
fn plan(mine: &[ForwardView], open: &BTreeSet<u16>, a: &mut Auto) -> (Vec<u16>, Vec<ForwardView>) {
    a.dismissed.retain(|p| open.contains(p));
    a.failures.retain(|p, _| open.contains(p));
    a.missing.retain(|p, _| !open.contains(p));
    let autos = mine.iter().filter(|f| f.auto).count();
    let to_open = open
        .iter()
        .copied()
        .filter(|p| {
            AUTO_PORTS.contains(p)
                && !a.dismissed.contains(p)
                && a.failures.get(p).copied().unwrap_or(0) < MAX_FAILURES
                && !mine.iter().any(|f| f.remote_port == *p)
        })
        .take(MAX_AUTO.saturating_sub(autos))
        .collect();
    let to_close = mine
        .iter()
        .filter(|f| f.auto && !open.contains(&f.remote_port))
        .filter(|f| {
            let n = a.missing.entry(f.remote_port).or_default();
            *n += 1;
            *n >= GONE_SCANS
        })
        .cloned()
        .collect();
    (to_open, to_close)
}

/// The same port here if it's free, else the next free one above it.
async fn pick_local(d: &Daemon, remote: u16) -> Option<u16> {
    for p in remote..=remote.saturating_add(LOCAL_SEARCH) {
        let used = lock(&d.inner.ports.list)
            .iter()
            .any(|f| f.view.local_port == p);
        if !used && free(p).await {
            return Some(p);
        }
    }
    None
}

/// Of `ports` on a WSL box, those Windows doesn't share by itself. A port that
/// is taken here is thought to be the box's own; sharing a new one can take a
/// moment, so a port must be silent for two scans before it is forwarded.
async fn unshared(
    d: &Daemon,
    name: &str,
    ports: Vec<u16>,
    open: &BTreeMap<u16, Listening>,
) -> Vec<u16> {
    let mut autos = lock(&d.inner.ports.auto);
    let a = autos.entry(name.to_string()).or_default();
    // Once for each server: it stays shared for as long as it listens.
    let inode = |p: &u16| open.get(p).map_or(0, |l| l.inode);
    a.shared.retain(|p, i| *i != 0 && inode(p) == *i);
    let mut silent = Vec::new();
    for p in ports {
        if a.shared.contains_key(&p) {
            continue;
        }
        match is_taken(p) {
            true => drop(a.shared.insert(p, inode(&p))),
            false => silent.push(p),
        }
    }
    let before = std::mem::replace(&mut a.unshared, silent.iter().copied().collect());
    silent.retain(|p| before.contains(p));
    silent
}

/// Whether `port` of a WSL box is one that [`unshared`] leaves to Windows:
/// open there, and at `localhost` without a forward.
pub(crate) async fn is_shared(d: &Daemon, name: &str, port: u16) -> bool {
    let open = lock(&d.inner.ports.auto)
        .get(name)
        .is_some_and(|a| a.wsl && a.scan.open.contains_key(&port));
    open && answers(port).await
}

/// Which ports are open on box `name`, as far as the last look at it tells,
/// and whose `port` is: the folder its program runs in.
pub(crate) fn seen(d: &Daemon, name: &str, port: u16) -> (HashSet<u16>, Option<String>) {
    let autos = lock(&d.inner.ports.auto);
    let Some(scan) = autos.get(name).map(|a| &a.scan) else {
        return Default::default();
    };
    let owner = scan.open.get(&port).and_then(|l| scan.owners.get(&l.inode));
    let dir = owner.map(|o| o.cwd.clone()).filter(|d| !d.is_empty());
    (scan.open.keys().copied().collect(), dir)
}

/// Bring the forwards in line with a scan.
async fn apply(d: &Daemon, host: &BoxHost, scan: &Scan) {
    let _change = d.inner.ports.change.lock().await;
    let projects = box_projects(d, &host.name);
    let mine: Vec<ForwardView> = {
        let mut list = lock(&d.inner.ports.list);
        list.iter_mut()
            .filter(|f| f.view.box_name == host.name)
            .map(|f| {
                describe(&mut f.view, scan, &projects);
                f.view.clone()
            })
            .collect()
    };
    // Not an sshd: it has no use for a browser, and is not to be knocked at.
    let is_sshd = |l: &Listening| {
        let owner = scan.owners.get(&l.inode);
        owner.is_some_and(|o| o.command.as_deref().is_some_and(is_ssh))
    };
    let ours = scan.open.values().filter(|l| !is_sshd(l));
    let open_ports: BTreeSet<u16> = ours.map(|l| l.port).collect();
    let (mut to_open, to_close, wsl) = {
        let mut autos = lock(&d.inner.ports.auto);
        let a = autos.entry(host.name.clone()).or_default();
        a.scan = scan.clone();
        let (to_open, to_close) = plan(&mine, &open_ports, a);
        (to_open, to_close, a.wsl)
    };
    serve_names(d, &mine).await;
    if wsl {
        to_open = unshared(d, &host.name, to_open, &scan.open).await;
    }
    let owner = |port: &u16| {
        let l = scan.open.get(port)?;
        scan.owners.get(&l.inode)
    };
    // The project's name goes to the last one opened. For servers found
    // together that is the one started last.
    to_open.sort_by_key(|p| owner(p).map(|o| o.pid));
    for f in of_box(d, &host.name) {
        if to_close.iter().any(|v| v.local_port == f.view.local_port) {
            close(d, Some(host), &f).await;
            eprintln!(
                "melliferd: port {} closed on box {}; no longer at 127.0.0.1:{}",
                f.view.remote_port, f.view.box_name, f.view.local_port
            );
            continue;
        }
        // The server came back on another address (`::1` instead of
        // 127.0.0.1): follow it, on the same port here.
        let moved = scan
            .open
            .get(&f.view.remote_port)
            .filter(|l| f.view.auto && l.reach != f.to);
        if let Some(l) = moved {
            close(d, Some(host), &f).await;
            // Windows can take a moment to give the port back.
            for _ in 0..20 {
                if d.inner.cfg.ssh_mux || free(f.view.local_port).await {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if let Err(e) = open(d, host, f.view.clone(), l.reach).await {
                eprintln!("melliferd: {e}");
            }
        }
    }
    for remote_port in to_open {
        let to = scan.open.get(&remote_port).map(|l| l.reach);
        let r = match pick_local(d, remote_port).await {
            Some(local_port) => {
                let mut v = ForwardView {
                    box_name: host.name.clone(),
                    remote_port,
                    local_port,
                    auto: true,
                    ..Default::default()
                };
                describe(&mut v, scan, &projects);
                serve_names(d, std::slice::from_ref(&v)).await;
                open(d, host, v, to.unwrap_or_default())
                    .await
                    .map(|()| local_port)
            }
            None => Err(Error::Invalid(format!(
                "no free local port near {remote_port}"
            ))),
        };
        match r {
            Ok(local) => eprintln!(
                "melliferd: port {remote_port} of box {} is at 127.0.0.1:{local}",
                host.name
            ),
            Err(e) => {
                eprintln!("melliferd: {e}");
                *lock(&d.inner.ports.auto)
                    .entry(host.name.clone())
                    .or_default()
                    .failures
                    .entry(remote_port)
                    .or_default() += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fw(remote: u16, local: u16, auto: bool) -> ForwardView {
        ForwardView {
            box_name: "b".into(),
            remote_port: remote,
            local_port: local,
            auto,
            ..Default::default()
        }
    }

    fn named(id: u64, port: u16, project: &str, command: &str) -> Fwd {
        Fwd {
            id,
            view: ForwardView {
                project: Some(project.into()),
                command: Some(command.into()),
                ..fw(port, port, true)
            },
            to: Reach::Localhost,
        }
    }

    #[test]
    fn names_lead_to_the_newest_web_port() {
        let list = [
            named(1, 5173, "My Shop", "vite"),
            named(2, 3000, "My Shop", "node api.js"),
            named(3, 5432, "My Shop", "postgres"),
            named(4, 8000, "docs", "python -m http.server"),
        ];
        let port = |n: &str| find(&list, n).map(|f| f.view.remote_port);
        assert_eq!(port("my-shop"), Some(3000));
        assert_eq!(port("5173-my-shop"), Some(5173));
        assert_eq!(port("3000-my-shop"), Some(3000));
        assert_eq!(port("docs"), Some(8000));
        assert_eq!(port("5432-my-shop"), None);
        assert_eq!(port("8000-my-shop"), None);
        let names: Vec<_> = list.iter().map(|f| name_of(&list, f)).collect();
        let want = [Some("5173-my-shop"), Some("my-shop"), None, Some("docs")];
        assert_eq!(names, want.map(|n| n.map(String::from)));
        // The newest one closes: the name goes back to the one before.
        assert_eq!(find(&list[..1], "my-shop").map(|f| f.id), Some(1));
    }

    #[test]
    fn two_boxes_never_share_an_address() {
        let list = [
            named(1, 3000, "shop", "vite"),
            named(2, 3000, "shop", "vite"),
        ];
        assert_eq!(name_of(&list, &list[0]), None);
        assert_eq!(name_of(&list, &list[1]).as_deref(), Some("shop"));
        // Letters no address can have.
        assert_eq!(
            project_slug(&named(1, 3000, "\u{43c}\u{430}\u{433}", "vite").view),
            None
        );
    }

    #[test]
    fn a_forward_goes_where_the_server_listens() {
        let mut f = named(1, 3000, "shop", "vite");
        f.view.local_port = 3001;
        assert_eq!(spec(&f), "127.0.0.1:3001:localhost:3000");
        f.to = Reach::V6;
        assert_eq!(spec(&f), "127.0.0.1:3001:[::1]:3000");
    }

    #[test]
    fn a_scan_says_what_listens() {
        let l = listening_port("port\t0100007F:0BB8\t77").unwrap();
        let (inode, owner) = port_owner("proc\t77\t42\t/w/shop/web\tvite").unwrap();
        let scan = Scan {
            open: [(l.port, l)].into(),
            owners: [(inode, owner)].into(),
        };
        let projects = [("shop".to_string(), "/w/shop".to_string())];
        let mut v = fw(3000, 3000, true);
        describe(&mut v, &scan, &projects);
        assert_eq!(v.label(), "shop \u{b7} vite");
        assert_eq!(v.pid, Some(42));
        // Not in the scan (the server is restarting): keep what is known.
        describe(&mut v, &Scan::default(), &projects);
        assert_eq!(v.pid, Some(42));
    }

    #[test]
    fn sleep_is_a_jump_of_the_clock() {
        let t = SystemTime::now();
        assert!(!slept(t, t + KEEP_EVERY));
        assert!(slept(t, t + Duration::from_secs(60)));
        assert!(!slept(t, t - Duration::from_secs(60)), "set back by hand");
    }

    #[test]
    fn retries_are_quick_at_first() {
        assert_eq!(retry_wait(0), Duration::from_secs(1));
        let first: Duration = (0..5).map(retry_wait).sum();
        assert!(first <= Duration::from_secs(11));
        assert_eq!(retry_wait(1000), Duration::from_secs(15));
    }

    fn set(p: &[u16]) -> BTreeSet<u16> {
        p.iter().copied().collect()
    }

    #[test]
    fn opens_new_dev_ports_only() {
        let mut a = Auto::default();
        let mine = [fw(5173, 5173, false)];
        let (open, close) = plan(&mine, &set(&[22, 80, 3000, 5173, 40000]), &mut a);
        assert_eq!(open, [3000]);
        assert!(close.is_empty());
    }

    #[test]
    fn closes_after_a_few_missing_scans() {
        let mut a = Auto::default();
        let mine = [fw(3000, 3001, true), fw(8080, 8080, false)];
        assert!(plan(&mine, &set(&[]), &mut a).1.is_empty());
        // Back for one scan: the count starts over.
        assert!(plan(&mine, &set(&[3000]), &mut a).1.is_empty());
        for _ in 1..GONE_SCANS {
            assert!(plan(&mine, &set(&[]), &mut a).1.is_empty());
        }
        // The one the user asked for stays.
        assert_eq!(plan(&mine, &set(&[]), &mut a).1, [fw(3000, 3001, true)]);
    }

    #[test]
    fn dismissed_until_it_closes_on_the_box() {
        let mut a = Auto::default();
        a.dismissed.insert(3000);
        assert!(plan(&[], &set(&[3000]), &mut a).0.is_empty());
        assert!(plan(&[], &set(&[]), &mut a).0.is_empty());
        assert_eq!(plan(&[], &set(&[3000]), &mut a).0, [3000]);
    }

    #[test]
    fn gives_up_and_has_a_limit() {
        let mut a = Auto::default();
        a.failures.insert(3000, MAX_FAILURES);
        assert!(plan(&[], &set(&[3000]), &mut a).0.is_empty());
        let many: BTreeSet<u16> = (4000..4100).collect();
        assert_eq!(plan(&[], &many, &mut a).0.len(), MAX_AUTO);
        let mine: Vec<_> = (4000..4000 + MAX_AUTO as u16)
            .map(|p| fw(p, p, true))
            .collect();
        assert!(plan(&mine, &many, &mut a).0.is_empty());
    }

    /// Looking at a box must not show in what listens there: an sshd shuts out
    /// who connects again and again without a login.
    #[tokio::test]
    async fn looking_at_a_port_does_not_knock() {
        let (_dir, d) = crate::exec::tests::daemon();
        d.db(|s| s.add_box("pc", "box")).unwrap();
        // As WSL does it: what listens there is at this address here too.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        l.set_nonblocking(true).unwrap();
        let mut knocks = 0;
        for inode in [77, 77, 77, 78, 78] {
            let at = Listening {
                port,
                reach: Reach::Localhost,
                inode,
            };
            let left = unshared(&d, "pc", vec![port], &[(port, at)].into()).await;
            assert!(left.is_empty(), "it is here already");
            while l.accept().is_ok() {
                knocks += 1;
            }
        }
        assert_eq!(knocks, 0);
        // Not there: only then it is for us, and after a second look.
        drop(l);
        let none = BTreeMap::new();
        assert!(unshared(&d, "pc", vec![port], &none).await.is_empty());
        // A program that another test starts can hold it a moment longer.
        let mut free = Vec::new();
        for _ in 0..100 {
            free = unshared(&d, "pc", vec![port], &none).await;
            if !free.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(free, [port]);
    }

    /// Nobody opens an sshd in a browser.
    #[tokio::test]
    async fn an_sshd_is_not_forwarded() {
        let (_dir, d) = crate::exec::tests::daemon();
        let host = d.db(|s| s.add_box("far", "box")).unwrap();
        let mut scan = Scan::default();
        let sshd = "sshd: /usr/sbin/sshd -D [listener] 0 of 10-100 startups";
        for (inode, port, args) in [(1, 2229, sshd), (2, 3000, "vite")] {
            let reach = Reach::Localhost;
            scan.open.insert(port, Listening { port, reach, inode });
            let line = format!("proc\t{inode}\t{inode}\t/w\t{args}");
            scan.owners.extend(port_owner(&line));
        }
        apply(&d, &host, &scan).await;
        // No ssh starts here, so what was tried failed.
        let autos = lock(&d.inner.ports.auto);
        let tried: Vec<u16> = autos["far"].failures.keys().copied().collect();
        assert_eq!(tried, [3000]);
    }

    #[tokio::test]
    async fn a_listening_port_is_not_free() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let p = l.local_addr().unwrap().port();
        assert!(!free(p).await);
        drop(l);
        assert!(free(p).await);
    }
}
