//! The side of the box: Mellifer's own service there, put in place and
//! started by `melliferd always-on install`, and `melliferd pipe`, through
//! which the user's computer talks to it. ssh runs both; nothing listens on a
//! port.
//!
//! It has a data folder of its own, `~/.mellifer/home`, so it shares nothing
//! with a Mellifer that somebody uses on that machine, nor with the folders
//! of work that another computer runs there (`boxes.rs`).

use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mellifer_core::BoxHost;
use mellifer_keep::files::Reply;
use mellifer_keep::link::Trouble;
use mellifer_protocol::homes::{MARK, method as homes};
use mellifer_protocol::{Client, ClientError, PingResult, Request, Response, RpcError, method};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Before what we say: a login shell may greet first.
pub const SAYS: &str = "mellifer-home 1 ";
/// The service there can't be asked. In answers to single calls.
pub const DOWN: i64 = -32001;
/// Calls at once over one connection.
const AT_ONCE: usize = 64;
/// Holds why the service wouldn't last a restart of the box.
const LASTING: &str = "melliferd.lasting";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Hello {
    pub version: String,
    /// Which program it is, see [`super::setup::build_of`].
    pub build: String,
    /// The service answers.
    pub up: bool,
    /// Why not.
    pub why: Option<String>,
    /// Why it wouldn't start by itself after the box restarts.
    pub lasting: Option<String>,
}

/// In place of a box, for the files of a project of our own.
pub(crate) fn this_box() -> BoxHost {
    BoxHost {
        name: "this computer".into(),
        destination: String::new(),
        added_at: 0,
        check: None,
    }
}

/// What the helper for boxes does (`mellifer_keep`), on this computer.
pub(crate) fn helper<T>(
    verb: &str,
    args: &[String],
    input: &[u8],
    read: impl Fn(&mut Reply<std::process::ChildStdout>) -> std::io::Result<T>,
) -> Result<T, Trouble> {
    let said = |e: std::io::Error| Trouble::Said(e.to_string());
    let exe = std::env::current_exe().map_err(said)?;
    let mut child = std::process::Command::new(exe)
        .arg("box-here")
        .arg(verb)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(said)?;
    if let Some(mut to) = child.stdin.take() {
        // When this fails, the answer says why.
        let _ = to.write_all(input);
    }
    let r = match child.stdout.take() {
        Some(from) => Reply::open(from).and_then(|mut r| read(&mut r)),
        None => Err(std::io::Error::other("no pipes")),
    };
    let _ = child.kill();
    let _ = child.wait();
    r.map_err(said)
}

/// `melliferd box-here <verb> …`: see [`helper`].
pub fn helper_main(args: &[String]) -> i32 {
    #[cfg(unix)]
    if let Some((verb, args)) = args.split_first()
        && verb == "files"
    {
        return i32::from(mellifer_keep::files::main(args).is_err());
    }
    let _ = args;
    2
}

/// What only the user's own computer does. The socket is private to the user,
/// so this keeps mistakes out, not somebody else.
pub(crate) fn refused(m: &str) -> bool {
    let fine = [method::BOX_LIST, method::BOX_FORWARDS, homes::PLACE];
    // The first two open a port.
    let mine = [method::PHONE_ON, method::PHONE_PAIR, method::SESSION_MOVE];
    !fine.contains(&m) && (mine.contains(&m) || m.starts_with("box.") || m.starts_with("home."))
}

fn ping(socket: &Path) -> Option<PingResult> {
    let mut c = Client::connect(socket).ok()?;
    c.wait_at_most(Duration::from_secs(5)).ok()?;
    c.call(method::PING, json!({})).ok()
}

/// `melliferd-<build>`, however this one was started.
fn build() -> String {
    let exe = std::env::current_exe().unwrap_or_default();
    let exe = exe.canonicalize().unwrap_or(exe);
    let name = exe.file_name().unwrap_or_default().to_string_lossy();
    name.strip_prefix("melliferd-").unwrap_or("").into()
}

fn say(h: &Hello) {
    println!("{SAYS}{}", serde_json::to_string(h).unwrap_or_default());
}

fn hello(home: &Path, up: Result<(), String>) -> Hello {
    Hello {
        version: mellifer_protocol::VERSION.into(),
        build: build(),
        up: up.is_ok(),
        why: up.err(),
        lasting: std::fs::read_to_string(home.join(LASTING)).ok(),
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// `melliferd pipe`: requests come in, one JSON object a line, and go to the
/// service here; answers go out as they come, in any order. Ends with its
/// input.
pub fn pipe() -> i32 {
    let home = mellifer_protocol::home_dir();
    if !home.join(MARK).exists() {
        eprintln!("Mellifer isn't set up there");
        return 97;
    }
    let socket = home.join("d.sock");
    let up = match ping(&socket) {
        Some(_) => Ok(()),
        // The box restarted, and nothing there starts it by itself.
        None => os::start(&home),
    };
    say(&hello(&home, up));
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let idle: Arc<Mutex<Vec<Client>>> = Arc::default();
    let busy = Arc::new(());
    let mut from = std::io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = (&mut from)
            .take(super::wire::MOST)
            .read_until(b'\n', &mut line);
        if !matches!(n, Ok(1..)) {
            return 0;
        }
        let Ok(req) = serde_json::from_slice::<Request>(&line) else {
            continue;
        };
        while Arc::strong_count(&busy) > AT_ONCE {
            std::thread::sleep(Duration::from_millis(5));
        }
        let (out, idle, socket, slot) = (out.clone(), idle.clone(), socket.clone(), busy.clone());
        std::thread::spawn(move || {
            let _slot = slot;
            let id = req.id.clone().unwrap_or(Value::Null);
            let r = match call(&idle, &socket, &req) {
                Ok(v) => Response::ok(id, v),
                Err(e) => Response::err(id, e),
            };
            let Ok(mut text) = serde_json::to_vec(&r) else {
                return;
            };
            text.push(b'\n');
            let mut out = lock(&out);
            if out.write_all(&text).and_then(|()| out.flush()).is_err() {
                // Nobody hears it any more.
                std::process::exit(0);
            }
        });
    }
}

fn call(idle: &Mutex<Vec<Client>>, socket: &Path, r: &Request) -> Result<Value, RpcError> {
    let down = |e: ClientError| RpcError::new(DOWN, e.plain());
    let had = lock(idle).pop();
    let mut c = match had {
        Some(c) => c,
        None => Client::connect(socket).map_err(down)?,
    };
    // Longer than the other side waits.
    let _ = c.wait_at_most(Duration::from_secs(120));
    let r = match c.call(&r.method, r.params.clone()) {
        Err(ClientError::Rpc { code, message }) => Err(RpcError::new(code, message)),
        // The connection is no use any more.
        Err(e) => return Err(down(e)),
        Ok(v) => Ok(v),
    };
    lock(idle).push(c);
    r
}

/// `melliferd always-on install <time zone>`, or `… remove`.
pub fn manage(args: &[String]) -> i32 {
    let home = mellifer_protocol::home_dir();
    let arg = |i: usize| args.get(i).map_or("", |a| a);
    let r = match arg(0) {
        "install" => os::install(&home, arg(1)).map(|()| hello(&home, Ok(()))),
        "remove" => os::remove(&home).map(|()| hello(&home, Err("removed".into()))),
        _ => Err("install or remove".into()),
    };
    match r {
        Ok(h) => {
            say(&h);
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// Ask the service of `home` to end, and wait until it has. Who is at work
/// goes on when the next one starts.
fn end(home: &Path) -> Result<(), String> {
    if let Ok(mut c) = Client::connect(&home.join("d.sock")) {
        let _ = c.wait_at_most(Duration::from_secs(10));
        let _: Result<bool, _> = c.call(method::SHUTDOWN, json!({"go_on": true}));
    }
    let until = Instant::now() + Duration::from_secs(45);
    while mellifer_protocol::service_holds(home).is_some() {
        if Instant::now() > until {
            return Err("the service that runs there doesn't end".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn wait_up(home: &Path) -> Result<(), String> {
    let until = Instant::now() + Duration::from_secs(20);
    while ping(&home.join("d.sock")).is_none() {
        if Instant::now() > until {
            let log = std::fs::read(home.join("melliferd.log")).unwrap_or_default();
            let log = String::from_utf8_lossy(&log).into_owned();
            let last = log.trim().lines().last().unwrap_or("it says nothing");
            return Err(format!("Mellifer didn't start there: {last}"));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

#[cfg(not(unix))]
mod os {
    use super::*;

    pub fn start(home: &Path) -> Result<(), String> {
        let _ = (end, wait_up, home, PathBuf::new());
        Err("only a box with Linux can be an always-on home".into())
    }
    pub fn install(home: &Path, _: &str) -> Result<(), String> {
        start(home)
    }
    pub use start as remove;
}

#[cfg(unix)]
mod os {
    use std::process::Command;

    use super::*;

    const UNIT: &str = "mellifer-home.service";
    /// We let the user's services run without a sign-in, so we take it back.
    const LINGER: &str = "melliferd.linger";
    /// Started without systemd.
    const PLAIN: &str = "melliferd.plain";
    /// The user's time zone, by which schedules go.
    const ZONE: &str = "melliferd.zone";

    /// `zone` if this box knows it.
    fn known_zone(zone: &str) -> Option<String> {
        let plain = |c: char| c.is_ascii_alphanumeric() || "/_+-".contains(c);
        let ok = !zone.is_empty() && !zone.starts_with('/') && zone.chars().all(plain);
        let file = Path::new("/usr/share/zoneinfo").join(zone);
        (ok && file.is_file()).then(|| zone.into())
    }

    fn zone(home: &Path) -> Option<String> {
        known_zone(std::fs::read_to_string(home.join(ZONE)).ok()?.trim())
    }

    /// Where `systemctl --user` finds the user's systemd, if there is one.
    fn runtime() -> Option<PathBuf> {
        let uid = nix::unistd::getuid();
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map_or_else(|| format!("/run/user/{uid}").into(), PathBuf::from);
        dir.join("systemd/private").exists().then_some(dir)
    }

    fn unit_file() -> Option<PathBuf> {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(mellifer_sys::user_home()?.join(".config")))?;
        Some(config.join("systemd/user").join(UNIT))
    }

    /// The user's systemd and our unit in it, when the service was put there.
    fn in_systemd(home: &Path) -> Option<(PathBuf, PathBuf)> {
        let file = unit_file().filter(|f| f.exists() && !home.join(PLAIN).exists())?;
        Some((runtime()?, file))
    }

    fn systemctl(run: &Path, args: &[&str]) -> Result<(), String> {
        let out = Command::new("systemctl")
            .arg("--user")
            .args(args)
            .env("XDG_RUNTIME_DIR", run)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("systemctl: {e}"))?;
        match out.status.success() {
            true => Ok(()),
            false => Err(String::from_utf8_lossy(&out.stderr).trim().into()),
        }
    }

    pub fn unit(home: &Path, zone: Option<&str>) -> String {
        let zone = zone.map_or(String::new(), |z| format!("Environment=TZ={z}\n"));
        let plain = home.to_string_lossy().replace('%', "%%");
        let quoted = plain.replace('\\', "\\\\").replace('"', "\\\"");
        // A login shell, so that it finds claude, codex, git and gh; the
        // folders are those of `REMOTE_PATH`. `$$` is a `$` for the shell.
        format!(
            r#"[Unit]
Description=Mellifer, always on

[Service]
Environment="MELLIFER_HOME={quoted}"
{zone}ExecStart=/bin/sh -lc 'PATH="$$HOME/.local/bin:$$HOME/.npm-global/bin:$$HOME/.bun/bin:$$PATH" exec "$$MELLIFER_HOME/bin/melliferd" run'
StandardOutput=append:{plain}/melliferd.log
StandardError=append:{plain}/melliferd.log
Restart=on-failure
RestartSec=5
# It stops its agents itself, and gives them time to end.
KillMode=mixed
TimeoutStopSec=40

[Install]
WantedBy=default.target
"#
        )
    }

    fn lingers() -> bool {
        let out = Command::new("loginctl")
            .args(["show-user", &nix::unistd::getuid().to_string()])
            .args(["-p", "Linger", "--value"])
            .stdin(Stdio::null())
            .output();
        out.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "yes")
    }

    fn linger(on: bool) {
        let what = ["disable-linger", "enable-linger"][usize::from(on)];
        // Whether it did is asked afterwards.
        let _ = Command::new("loginctl")
            .arg(what)
            .stdin(Stdio::null())
            .output();
    }

    fn detach(home: &Path) -> Result<(), String> {
        let mut c = Command::new(home.join("bin/melliferd"));
        if let Some(z) = zone(home) {
            c.env("TZ", z);
        }
        let out = c
            .args(["run", "--detach"])
            .env("MELLIFER_HOME", home)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        match out.status.success() {
            true => Ok(()),
            false => Err(String::from_utf8_lossy(&out.stderr).trim().into()),
        }
    }

    pub fn start(home: &Path) -> Result<(), String> {
        // It may be starting right now, or be busy: a second one ends by
        // itself then.
        match in_systemd(home) {
            Some((run, _)) => systemctl(&run, &["start", UNIT])?,
            None => detach(home)?,
        }
        wait_up(home)
    }

    pub fn install(home: &Path, mine: &str) -> Result<(), String> {
        let text = |e: std::io::Error| e.to_string();
        let me = std::env::current_exe().and_then(|p| p.canonicalize());
        let me = me.map_err(text)?;
        let bin = home.join("bin");
        let there = bin.canonicalize().ok();
        if me.parent() != there.as_deref() || build().is_empty() {
            return Err(format!("not started from {}", bin.display()));
        }
        // It would refuse to start. Said before the one that works is ended.
        let kind = mellifer_store::Store::kind_of(&home.join("mellifer.db"));
        if kind.map_err(|e| e.to_string())? > mellifer_store::Store::newest_kind() {
            return Err(
                "Mellifer on that box is newer than on this computer. Update Mellifer here.".into(),
            );
        }
        std::fs::write(home.join(MARK), "").map_err(text)?;
        end(home)?;
        let (link, new) = (bin.join("melliferd"), bin.join(".melliferd-new"));
        let _ = std::fs::remove_file(&new);
        std::os::unix::fs::symlink(me.file_name().unwrap_or_default(), &new).map_err(text)?;
        std::fs::rename(&new, &link).map_err(text)?;

        let mut lasting = Some(
            "This box has no systemd for its users. After it restarts, Mellifer starts there \
             when this computer connects."
                .to_string(),
        );
        std::fs::write(home.join(ZONE), mine).map_err(text)?;
        std::fs::write(home.join(PLAIN), "").map_err(text)?;
        if let (Some(run), Some(file)) = (runtime(), unit_file()) {
            std::fs::create_dir_all(file.parent().unwrap_or(&file)).map_err(text)?;
            std::fs::write(&file, unit(home, zone(home).as_deref())).map_err(text)?;
            systemctl(&run, &["daemon-reload"])?;
            systemctl(&run, &["enable", UNIT])?;
            let _ = std::fs::remove_file(home.join(PLAIN));
            if !lingers() {
                linger(true);
                if lingers() {
                    std::fs::write(home.join(LINGER), "").map_err(text)?;
                }
            }
            lasting = (!lingers()).then_some(
                "It ends when nobody is signed in on the box. To keep it running, type there: \
                 sudo loginctl enable-linger $USER"
                    .to_string(),
            );
        }
        if zone(home).is_none() {
            let more = "Schedules there go by the box’s own clock: it doesn’t know your time zone.";
            lasting = Some(
                [lasting.as_deref().unwrap_or(""), more]
                    .join(" ")
                    .trim()
                    .into(),
            );
        }
        match lasting {
            Some(why) => std::fs::write(home.join(LASTING), why).map_err(text)?,
            None => drop(std::fs::remove_file(home.join(LASTING))),
        }
        start(home)?;
        // Those of before. Whatever still runs one of them keeps it.
        for e in std::fs::read_dir(&bin).into_iter().flatten().flatten() {
            let name = e.file_name();
            let ours = name.to_string_lossy().starts_with("melliferd-");
            if ours && Some(name.as_os_str()) != me.file_name() {
                let _ = std::fs::remove_file(e.path());
            }
        }
        Ok(())
    }

    /// The service and its programs go. The database and the work stay.
    pub fn remove(home: &Path) -> Result<(), String> {
        end(home)?;
        if let Some((run, file)) = in_systemd(home) {
            systemctl(&run, &["disable", UNIT])?;
            std::fs::remove_file(file).map_err(|e| e.to_string())?;
            systemctl(&run, &["daemon-reload"])?;
        }
        if home.join(LINGER).exists() {
            linger(false);
        }
        for f in [MARK, LINGER, LASTING, PLAIN, ZONE] {
            let _ = std::fs::remove_file(home.join(f));
        }
        std::fs::remove_dir_all(home.join("bin")).map_err(|e| e.to_string())
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn a_zone_is_a_name_and_nothing_else() {
            for z in [
                "",
                "/etc/passwd",
                "a b",
                "x\nExecStart=y",
                "../../../etc/passwd",
            ] {
                assert_eq!(super::known_zone(z), None, "{z}");
            }
        }

        #[test]
        fn the_unit_takes_any_folder() {
            let u = super::unit("/home/a b%/x".as_ref(), Some("Europe/Sofia"));
            let has = |t: &str| assert!(u.contains(t), "{t}: {u}");
            has("Environment=\"MELLIFER_HOME=/home/a b%%/x\"\n");
            has("%/x\"\nEnvironment=TZ=Europe/Sofia\nExecStart=");
            has("StandardError=append:/home/a b%%/x/melliferd.log\n");
            has(" exec \"$$MELLIFER_HOME/bin/melliferd\" run'\n");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_does_not_open_ports_or_have_boxes() {
        for m in ["phone.on", "phone.pair", "box.add", "box.rent"] {
            assert!(refused(m), "{m}");
        }
        for m in ["home.set_up", "home.remove", "session.move"] {
            assert!(refused(m), "{m}");
        }
        for m in ["box.list", "home.place", "status", "reach.telegram"] {
            assert!(!refused(m), "{m}");
        }
    }
}
