//! The user's chats on their phone: a few pages in the phone's own browser.
//!
//! Whoever gets in here can run agents on this computer, so:
//! - it is off until the user switches it on, and going off ends every open
//!   connection before the answer to `phone.off` is sent;
//! - it listens on one address the user chose, Tailscale's or a private one
//!   of the local network, and talks to nobody whose own address is not from
//!   there. Never on every address, never through somebody else's server;
//! - on the local network it is for the network it was switched on in, and
//!   goes off in any other;
//! - a phone is let in with a one-time code from this computer's screen. It
//!   then keeps a random token in a cookie, of which only a hash is stored.
//!   Over Tailscale the token is good for that phone's address alone;
//! - a page can send a message, stop an answer, start a chat and answer an
//!   agent's question: "no", or "yes, this once" to what the page showed to the
//!   last sign, and that only where what is sent is encrypted. There is no way
//!   from here to modes, settings, boxes, files or schedules.
//!   Do not add a general one: every form has its own arm in [`act`].
//!
//! The pages have no scripts. An answer is read while it is written because
//! its page is sent piece by piece and stays open meanwhile.

mod pages;

use std::collections::HashMap;
use std::io;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mellifer_core::phone::{self as rules, Address, CODE_ABC, CODE_LEN, Way};
use mellifer_core::session::ChatOptions;
use mellifer_core::{Id, Session, SessionKind, SessionState};
use mellifer_protocol::ChatMessage;
use mellifer_protocol::phone::{PairCode, PhoneInfo, PhoneView};
use mellifer_store::PhoneAccess;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

use crate::proxy::{self, Body, Request};
use crate::{Daemon, Error, Result, chats};

/// Where it listens if it can.
const PORT: u16 = 7345;
/// How far above it to look for a free one.
const PORT_SEARCH: u16 = 50;
const MAX_CONNECTIONS: usize = 64;
/// From one address where a paired phone is, and from any other.
const MAX_FROM_ONE: usize = 16;
const MAX_FROM_STRANGER: usize = 8;
/// From all addresses without a paired phone. The rest is kept for those.
const MAX_STRANGERS: usize = 32;
/// How long an address counts as a phone's after it was last here.
const KNOWN_SECS: i64 = 7 * 86_400;
const MAX_KNOWN: usize = 64;
const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 256 * 1024;
/// The longest message, in characters.
const MAX_MESSAGE: usize = 50_000;
const MAX_PHONES: usize = 10;
/// How long a request may take to arrive, and a piece of an answer to leave.
const PATIENCE: Duration = Duration::from_secs(10);
/// How long everything but a chat may take to leave.
const REPLY_LIVES: Duration = Duration::from_secs(30);
const CODE_LIVES: Duration = Duration::from_secs(3 * 60);
/// Wrong tries that end a code, from everybody together. Few enough to guess
/// nothing, too many for one neighbour to spoil it.
const CODE_TRIES: u32 = 100;
/// Wrong tries from one address before it has to wait, and how long.
const WRONG_TRIES: u32 = 5;
const WRONG_WAIT: Duration = Duration::from_secs(10 * 60);
const MAX_WRONG: usize = 1024;
/// The values of our cookie that are looked at. Another page on the same
/// address can plant one beside the phone's own.
const MAX_COOKIES: usize = 4;
/// How often an open chat looks for more to say.
const STREAM_EVERY: Duration = Duration::from_millis(150);
/// How often it says something anyway, so a phone that is gone is noticed.
const STREAM_PING: Duration = Duration::from_secs(15);
const STREAM_LIVES: Duration = Duration::from_secs(60 * 60);
/// Events of a long chat that are shown.
const SHOWN_EVENTS: i64 = 600;
const COOKIE: &str = "mellifer_phone";
/// Offers 127.0.0.1 and nothing else, to try it without a network.
const HERE_ENV: &str = "MELLIFER_PHONE_HERE";

#[derive(Default)]
pub struct Phone {
    /// Held by whoever switches it on or off.
    gate: tokio::sync::Mutex<Option<Running>>,
    now: Mutex<Now>,
    /// Tests put their own here.
    fake: Mutex<Option<Fake>>,
}

#[derive(Default, Clone)]
struct Fake {
    addresses: Vec<Address>,
    network: Option<String>,
}

struct Running {
    ip: IpAddr,
    way: Way,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

#[derive(Default)]
struct Now {
    url: Option<String>,
    trouble: Option<String>,
    code: Option<Code>,
    /// Wrong codes by address, since the first of them.
    wrong: HashMap<IpAddr, (u32, Instant)>,
    /// Where paired phones are, and when they were last heard of.
    known: HashMap<IpAddr, i64>,
    /// What each phone's next page says once.
    said: HashMap<Id, Said>,
}

struct Code {
    code: String,
    until: Instant,
    tries: u32,
}

/// Something for the next page: what went wrong, and text to give back.
#[derive(Debug, Default, Clone)]
struct Said {
    chat: Option<Id>,
    error: Option<String>,
    draft: String,
}

fn now(d: &Daemon) -> MutexGuard<'_, Now> {
    d.inner.phone.now.lock().unwrap_or_else(|p| p.into_inner())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash(parts: &[&str]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
    }
    h.finalize().into()
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0; N];
    getrandom::fill(&mut b).map_err(|e| Error::Invalid(format!("no random numbers: {e}")))?;
    Ok(b)
}

/// In a time that says nothing about where they differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

// ---- on and off ----

fn fake(d: &Daemon) -> MutexGuard<'_, Option<Fake>> {
    d.inner.phone.fake.lock().unwrap_or_else(|p| p.into_inner())
}

fn addresses(d: &Daemon) -> Vec<Address> {
    if let Some(f) = &*fake(d) {
        return f.addresses.clone();
    }
    if std::env::var_os(HERE_ENV).is_some() {
        return vec![Address {
            ip: std::net::Ipv4Addr::LOCALHOST,
            way: Way::Here,
            name: "loopback".into(),
        }];
    }
    let all: Vec<_> = mellifer_sys::net::adapters()
        .into_iter()
        .map(|a| (a.name, a.ip, a.local))
        .collect();
    rules::choices(&all)
}

/// The addresses, and what tells the network of the one that `pick` chooses
/// from others. That is empty where it doesn't matter, and `None` when it
/// can't be read. It may take seconds, so it holds up nothing else.
async fn surroundings(
    d: &Daemon,
    pick: impl Fn(&[Address]) -> Option<Address> + Send + 'static,
) -> Result<(Option<Address>, Option<String>)> {
    let d = d.clone();
    let look = move || {
        let a = pick(&addresses(&d));
        let network = match &a {
            Some(a) if a.way == Way::Lan => match &*fake(&d) {
                Some(f) => f.network.clone(),
                None => mellifer_sys::net::network_id(a.ip),
            },
            _ => Some(String::new()),
        };
        (a, network)
    };
    tokio::task::spawn_blocking(look)
        .await
        .map_err(|e| Error::Invalid(e.to_string()))
}

/// For tests: the addresses this computer has.
pub fn set_addresses(d: &Daemon, a: Vec<Address>) {
    fake(d).get_or_insert_default().addresses = a;
}

/// For tests: what tells this network from others, if that can be read.
pub fn set_network(d: &Daemon, id: Option<&str>) {
    fake(d).get_or_insert_default().network = id.map(str::to_string);
}

/// Where phones find it, while they can.
pub(crate) fn url(d: &Daemon) -> Option<String> {
    now(d).url.clone()
}

pub fn view(d: &Daemon) -> Result<PhoneView> {
    let (access, phones) = d.db(|s| Ok((s.phone_access()?, s.phones()?)))?;
    let mut n = now(d);
    if n.code.as_ref().is_some_and(|c| c.until <= Instant::now()) {
        n.code = None;
    }
    let code = n
        .code
        .as_ref()
        .zip(n.url.as_ref())
        .map(|(c, url)| PairCode {
            code: format!("{}-{}", &c.code[..4], &c.code[4..]),
            url: format!("{url}/pair?c={}", c.code),
            left: (c.until - Instant::now()).as_secs() as i64,
        });
    Ok(PhoneView {
        on: access.way,
        url: n.url.clone(),
        trouble: n.trouble.clone(),
        code,
        choices: addresses(d),
        phones: phones
            .into_iter()
            .map(|p| PhoneInfo {
                id: p.id,
                name: p.name,
                added_at: p.added_at,
                last_seen: p.last_seen,
            })
            .collect(),
    })
}

/// Listen on `ip`, which has to be one of the addresses on offer.
pub async fn turn_on(d: &Daemon, ip: &str) -> Result<PhoneView> {
    let wanted = ip.to_string();
    let find = move |all: &[Address]| all.iter().find(|a| a.ip.to_string() == wanted).cloned();
    let (a, network) = surroundings(d, find).await?;
    let a = a.ok_or_else(|| Error::Invalid(format!("{ip} is not an address phones can use")))?;
    let network = network.ok_or_else(|| {
        Error::Invalid(
            "This network's router doesn't answer, so there is no telling it from others. \
             Phones can't be let in here."
                .into(),
        )
    })?;
    let mut gate = d.inner.phone.gate.lock().await;
    stop(d, &mut gate).await;
    let port = start(d, &mut gate, &a, true).await?;
    d.db(|s| {
        s.set_phone_access(&PhoneAccess {
            way: Some(a.way),
            ip: a.ip.to_string(),
            port: Some(port),
            network,
        })?;
        s.add_audit(&format!("Phone access switched on at {}:{port}", a.ip))
    })?;
    drop(gate);
    view(d)
}

/// Every connection has ended when this returns.
pub async fn turn_off(d: &Daemon) -> Result<PhoneView> {
    let mut gate = d.inner.phone.gate.lock().await;
    // First, so that nothing brings it back if the rest fails.
    let off = d.db(|s| {
        let a = s.phone_access()?;
        s.set_phone_access(&PhoneAccess { way: None, ..a })?;
        s.add_audit("Phone access switched off")
    });
    stop(d, &mut gate).await;
    now(d).trouble = None;
    off?;
    drop(gate);
    view(d)
}

/// The service ends. It is on again when the service is back.
pub async fn hang_up(d: &Daemon) {
    let mut gate = d.inner.phone.gate.lock().await;
    stop(d, &mut gate).await;
}

async fn stop(d: &Daemon, gate: &mut Option<Running>) {
    {
        let mut n = now(d);
        n.url = None;
        n.code = None;
        n.said.clear();
    }
    if let Some(r) = gate.take() {
        let _ = r.stop.send(());
        let _ = r.task.await;
    }
}

/// Listen where phones look for it. Only when the user switches it on may it
/// `search` for another port: phones know the last one, and send their cookie
/// to whatever answers there.
async fn start(d: &Daemon, gate: &mut Option<Running>, a: &Address, search: bool) -> Result<u16> {
    let ip = IpAddr::V4(a.ip);
    if ip.is_unspecified() {
        return Err(Error::Invalid("not on every address".into()));
    }
    let (before, phones) = d.db(|s| Ok((s.phone_access()?.port, s.phones()?)))?;
    let since = mellifer_store::now() - KNOWN_SECS;
    now(d).known = phones
        .iter()
        .filter(|p| p.way == Some(a.way) && p.last_seen > since)
        .filter_map(|p| Some((p.addr.parse().ok()?, p.last_seen)))
        .collect();
    let others = (search || before.is_none()).then_some(PORT..=PORT + PORT_SEARCH);
    let mut last = io::Error::from(io::ErrorKind::AddrInUse);
    for port in before.into_iter().chain(others.into_iter().flatten()) {
        let mut l = TcpListener::bind((ip, port)).await;
        // A program that is being started can have our last listener for a
        // moment.
        for _ in 0..5 {
            if before != Some(port) || !matches!(&l, Err(e) if in_use(e)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            l = TcpListener::bind((ip, port)).await;
        }
        let l = match l {
            Ok(l) => l,
            Err(e) => {
                last = e;
                continue;
            }
        };
        let site = Site {
            host: format!("{ip}:{port}"),
            way: a.way,
        };
        let mut n = now(d);
        n.url = Some(site.origin());
        n.trouble = None;
        drop(n);
        let (tx, rx) = oneshot::channel();
        *gate = Some(Running {
            ip,
            way: a.way,
            stop: tx,
            task: tokio::spawn(serve(d.clone(), l, Arc::new(site), rx)),
        });
        return Ok(port);
    }
    Err(Error::Invalid(match before {
        Some(port) if !search => {
            format!("Phones can't connect: port {port} is taken by another program ({last}).")
        }
        _ => format!("could not listen on {ip}: {last}"),
    }))
}

/// Keep it on while the user wants it, as addresses come and go.
pub async fn watch(d: Daemon) {
    loop {
        if let Err(e) = look(&d).await {
            now(&d).trouble = Some(e.to_string());
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// One look at whether the chosen address and network are still there.
///
/// A computer that is on another local network now may be among strangers, so
/// there it goes off, and stays off. Many networks give out the same address,
/// so it is the router that tells them apart. While that can't be read nobody
/// is let in. Tailscale's network is the same everywhere: it comes back by
/// itself.
pub async fn look(d: &Daemon) -> Result<()> {
    let access = d.db(|s| s.phone_access())?;
    let Some(way) = access.way else {
        return Ok(());
    };
    let ip = access.ip.clone();
    let find = move |all: &[Address]| {
        let mut of_way = all.iter().filter(|a| a.way == way);
        let same = of_way.clone().find(|a| a.ip.to_string() == ip);
        // The user chose Tailscale, not a number.
        same.or_else(|| of_way.next().filter(|_| way == Way::Tailscale))
            .cloned()
    };
    let (found, network) = surroundings(d, find).await?;
    let mut gate = d.inner.phone.gate.lock().await;
    // It may have been switched meanwhile.
    if d.db(|s| s.phone_access())? != access {
        return Ok(());
    }
    let a = match (found, network) {
        (Some(_), None) => {
            stop(d, &mut gate).await;
            let why = "This network's router doesn't answer. Phones can connect again when it \
                       is the network you switched this on for.";
            now(d).trouble = Some(why.into());
            return Ok(());
        }
        (Some(a), Some(n)) if way != Way::Lan || n == access.network => a,
        (None, _) if way == Way::Tailscale => {
            stop(d, &mut gate).await;
            now(d).trouble = Some("Tailscale is not connected on this computer.".into());
            return Ok(());
        }
        _ => {
            stop(d, &mut gate).await;
            d.db(|s| {
                s.set_phone_access(&PhoneAccess {
                    way: None,
                    ..access
                })?;
                s.add_audit("Phone access went off: the network changed")
            })?;
            now(d).trouble =
                Some("This computer's network changed, so phone access was switched off.".into());
            return Ok(());
        }
    };
    let going = gate
        .as_ref()
        .is_some_and(|r| r.way == way && r.ip == IpAddr::V4(a.ip) && !r.task.is_finished());
    if !going {
        stop(d, &mut gate).await;
        match start(d, &mut gate, &a, false).await {
            Ok(port) => d.db(|s| {
                s.set_phone_access(&PhoneAccess {
                    ip: a.ip.to_string(),
                    port: Some(port),
                    ..access
                })
            })?,
            Err(e) => now(d).trouble = Some(e.to_string()),
        }
    }
    Ok(())
}

// ---- pairing ----

/// A new code, in place of the last one.
pub fn pair(d: &Daemon) -> Result<PhoneView> {
    if d.db(|s| s.phones())?.len() >= MAX_PHONES {
        return Err(Error::Invalid(format!(
            "{MAX_PHONES} phones are paired already; remove one first"
        )));
    }
    let code = random::<CODE_LEN>()?
        .iter()
        .map(|b| CODE_ABC[usize::from(b % 32)] as char)
        .collect();
    let mut n = now(d);
    if n.url.is_none() {
        return Err(Error::Invalid("switch phone access on first".into()));
    }
    n.code = Some(Code {
        code,
        until: Instant::now() + CODE_LIVES,
        tries: 0,
    });
    drop(n);
    view(d)
}

/// Lock a phone out. A chat it has open ends too.
pub fn remove(d: &Daemon, id: Id) -> Result<PhoneView> {
    d.db(|s| {
        s.remove_phone(id)?;
        s.add_audit(&format!("Phone {id} removed"))
    })?;
    let mut n = now(d);
    n.said.remove(&id);
    // The others say where they are with their next request.
    n.known.clear();
    drop(n);
    view(d)
}

/// Exchange a code for a token. The same words for every wrong code: whether
/// there is one at all is nobody's business.
fn redeem(
    d: &Daemon,
    way: Way,
    from: IpAddr,
    typed: &str,
    agent: &str,
) -> std::result::Result<String, &'static str> {
    {
        let mut n = now(d);
        n.wrong.retain(|_, (_, since)| since.elapsed() < WRONG_WAIT);
        if n.wrong.get(&from).is_some_and(|w| w.0 >= WRONG_TRIES) {
            return Err("Too many wrong codes. Wait ten minutes.");
        }
        if n.code.as_ref().is_some_and(|c| c.until <= Instant::now()) {
            n.code = None;
        }
        let typed = rules::read_code(typed).unwrap_or_default();
        let right = n
            .code
            .as_ref()
            .is_some_and(|c| same(c.code.as_bytes(), typed.as_bytes()));
        if !right {
            if n.wrong.len() >= MAX_WRONG {
                let oldest = n.wrong.iter().min_by_key(|(_, w)| w.1).map(|(ip, _)| *ip);
                oldest.map(|ip| n.wrong.remove(&ip));
            }
            n.wrong.entry(from).or_insert((0, Instant::now())).0 += 1;
            if let Some(c) = &mut n.code {
                c.tries += 1;
                if c.tries >= CODE_TRIES {
                    n.code = None;
                }
            }
            return Err("That code doesn't work. Make a new one on your computer.");
        }
        // Under the lock, so that it works once.
        n.code = None;
        n.wrong.remove(&from);
    }
    let added = random::<32>().and_then(|t| {
        let token = hex(&t);
        let name = rules::device_name(agent);
        d.db(|s| {
            let id = s.add_phone(name, &hash(&[&token]), way, &from.to_string())?;
            s.add_audit(&format!("Phone {id} paired: {name}, from {from}"))
        })?;
        Ok(token)
    });
    added.map_err(|e| {
        eprintln!("melliferd: phone: {e}");
        "Something went wrong on the computer. Try again."
    })
}

/// A phone that is let in.
struct Who {
    id: Id,
    /// Goes with every form, and can't be told from outside.
    csrf: String,
    /// It may say yes to a command: nobody else on the network can read, and
    /// then use, what it sends.
    may_allow: bool,
}

/// Whether a phone's token is good for a request like this one. An address on
/// Tailscale is one device's own, so a cookie that was copied is worth nothing
/// elsewhere. On a local network addresses change hands all the time.
fn fits(p: &mellifer_store::Phone, way: Way, from: IpAddr) -> bool {
    p.way == Some(way) && (way == Way::Lan || p.addr == from.to_string())
}

/// The phone whose token is in the request's cookie.
fn who(d: &Daemon, site: &Site, from: IpAddr, r: &Request) -> Result<Option<Who>> {
    let Ok(Some(cookies)) = header(r, "cookie") else {
        return Ok(None);
    };
    let prefix = format!("{COOKIE}=");
    let tokens: Vec<(&str, [u8; 32])> = cookies
        .split(';')
        .filter_map(|c| c.trim().strip_prefix(prefix.as_str()))
        .take(MAX_COOKIES)
        .map(|t| (t, hash(&[t])))
        .collect();
    if tokens.is_empty() {
        return Ok(None);
    }
    let mut found = None;
    for p in d.db(|s| s.phones())? {
        for (token, mine) in &tokens {
            if same(&p.token_hash, mine) && fits(&p, site.way, from) {
                found = Some((p.clone(), *token));
            }
        }
    }
    let Some((p, token)) = found else {
        return Ok(None);
    };
    let (at, addr) = (mellifer_store::now(), from.to_string());
    if at - p.last_seen >= 30 || p.addr != addr {
        d.db(|s| s.phone_seen(p.id, &addr))?;
    }
    let mut n = now(d);
    if n.known.len() >= MAX_KNOWN {
        let oldest = n.known.iter().min_by_key(|(_, at)| **at).map(|(ip, _)| *ip);
        oldest.map(|ip| n.known.remove(&ip));
    }
    n.known.insert(from, at);
    Ok(Some(Who {
        id: p.id,
        csrf: hex(&hash(&["mellifer form ", token])),
        may_allow: site.way != Way::Lan,
    }))
}

/// A paired phone was at this address not long ago.
fn known(d: &Daemon, from: IpAddr) -> bool {
    let since = mellifer_store::now() - KNOWN_SECS;
    now(d).known.get(&from).is_some_and(|at| *at > since)
}

// ---- connections ----

/// Where this is served, as the browser has to name it.
struct Site {
    host: String,
    way: Way,
}

impl Site {
    fn origin(&self) -> String {
        format!("http://{}", self.host)
    }
}

#[derive(Default)]
struct Slots {
    by: HashMap<IpAddr, usize>,
    strangers: usize,
}

/// Counts a connection for as long as it is open.
struct Slot {
    all: Arc<Mutex<Slots>>,
    from: IpAddr,
    stranger: bool,
}

impl Slot {
    fn take(all: &Arc<Mutex<Slots>>, from: IpAddr, known: bool) -> Option<Slot> {
        let mut m = all.lock().unwrap_or_else(|p| p.into_inner());
        let one = m.by.get(&from).copied().unwrap_or(0);
        let most = if known {
            MAX_FROM_ONE
        } else {
            MAX_FROM_STRANGER
        };
        if one >= most
            || m.by.values().sum::<usize>() >= MAX_CONNECTIONS
            || (!known && m.strangers >= MAX_STRANGERS)
        {
            return None;
        }
        m.by.insert(from, one + 1);
        m.strangers += usize::from(!known);
        Some(Slot {
            all: all.clone(),
            from,
            stranger: !known,
        })
    }

    /// It turned out to be a paired phone's.
    fn is_known(&mut self) {
        if std::mem::take(&mut self.stranger) {
            self.all.lock().unwrap_or_else(|p| p.into_inner()).strangers -= 1;
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.is_known();
        let mut m = self.all.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(n) = m.by.get_mut(&self.from) {
            *n -= 1;
            if *n == 0 {
                m.by.remove(&self.from);
            }
        }
    }
}

fn in_use(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::AddrInUse
}

/// Serve until told to stop. Every connection has ended when this does.
async fn serve(d: Daemon, l: TcpListener, site: Arc<Site>, mut stop: oneshot::Receiver<()>) {
    let slots = Arc::default();
    let mut open = JoinSet::new();
    loop {
        let (tcp, from) = tokio::select! {
            _ = &mut stop => break,
            Some(_) = open.join_next() => continue,
            c = l.accept() => match c {
                Ok(c) => c,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
        };
        // Strangers and more than enough: not a word.
        if !site.way.takes(from.ip()) {
            continue;
        }
        let Some(slot) = Slot::take(&slots, from.ip(), known(&d, from.ip())) else {
            continue;
        };
        let (d, site) = (d.clone(), site.clone());
        open.spawn(async move {
            let _ = connection(&d, site, tcp, from.ip(), slot).await;
        });
    }
    drop(l);
    open.shutdown().await;
}

/// What a request is answered with.
struct Reply {
    status: &'static str,
    kind: &'static str,
    /// Whole lines, without their breaks.
    more: Vec<String>,
    body: Vec<u8>,
    /// Goes on with this chat, for this phone. The nonce lets it hide things.
    chat: Option<(Id, Who, String)>,
}

const OK: &str = "200 OK";
const FORBIDDEN: &str = "403 Forbidden";

fn page(status: &'static str, p: pages::Page) -> Reply {
    Reply {
        status,
        kind: "text/html; charset=utf-8",
        more: vec![
            "Cache-Control: no-store".into(),
            format!("Content-Security-Policy: {}", p.policy()),
        ],
        body: p.html.into_bytes(),
        chat: None,
    }
}

fn plain(status: &'static str, why: &str) -> Reply {
    Reply {
        status,
        kind: "text/plain; charset=utf-8",
        more: vec![
            "Cache-Control: no-store".into(),
            "Content-Security-Policy: default-src 'none'; frame-ancestors 'none'".into(),
        ],
        body: format!("{why}\n").into_bytes(),
        chat: None,
    }
}

fn go_to(path: &str) -> Reply {
    let mut r = plain("303 See Other", "");
    r.more.push(format!("Location: {path}"));
    r
}

/// The one value of a header. `Err` when it is there twice or isn't text.
fn header<'a>(r: &Request<'a>, name: &str) -> std::result::Result<Option<&'a str>, ()> {
    let mut all = r
        .headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case(name.as_bytes()))
        .map(|(_, v)| *v);
    match (all.next(), all.next()) {
        (None, _) => Ok(None),
        (Some(v), None) => std::str::from_utf8(v).map(Some).map_err(|_| ()),
        _ => Err(()),
    }
}

async fn connection(
    d: &Daemon,
    site: Arc<Site>,
    tcp: TcpStream,
    from: IpAddr,
    mut slot: Slot,
) -> io::Result<()> {
    tcp.set_nodelay(true)?;
    let (mut input, output) = tcp.into_split();
    let mut out = Out(output);
    let Ok(asked) = timeout(PATIENCE, read(&mut input)).await else {
        return Ok(());
    };
    let mut reply = match asked {
        Err(NoRequest::Gone) => return Ok(()),
        Err(NoRequest::Bad(status, why)) => plain(status, why),
        Ok((head, body)) if head.starts_with(b"GET ") => {
            // Pages can be long. They are made where they hold up neither the
            // app nor switching this off.
            let d = d.clone();
            tokio::task::spawn_blocking(move || respond(&d, &site, from, &head, &body)).await?
        }
        // Here instead: what a phone asks for is done, or not even begun, when
        // this is switched off.
        Ok((head, body)) => respond(d, &site, from, &head, &body),
    };
    if known(d, from) {
        slot.is_known();
    }
    let chat = reply.chat.take();
    let mut head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nX-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\nReferrer-Policy: same-origin\r\n\
         Cross-Origin-Resource-Policy: same-origin\r\nConnection: close\r\n",
        reply.status, reply.kind
    );
    for l in &reply.more {
        head.push_str(l);
        head.push_str("\r\n");
    }
    match chat {
        None => {
            head.push_str(&format!("Content-Length: {}\r\n\r\n", reply.body.len()));
            out.all(&[head.as_bytes(), &reply.body], REPLY_LIVES)
                .await?;
        }
        Some((id, who, nonce)) => {
            use self::chat;
            head.push_str("Transfer-Encoding: chunked\r\n\r\n");
            out.send(head.as_bytes()).await?;
            out.chunk(&String::from_utf8_lossy(&reply.body)).await?;
            let made = chat(d, id).ok().flatten().map_or(0, |s| s.created_at);
            let keys = pages::keys(&who.csrf, made);
            let feed = pages::Feed::new(&nonce).asks(keys, who.may_allow);
            let whole = stream(d, id, &who, feed, &mut out, &mut input);
            timeout(STREAM_LIVES + PATIENCE, whole).await??;
            out.send(b"0\r\n\r\n").await?;
        }
    }
    out.0.shutdown().await?;
    // Closing with unread input would take the page away from the browser.
    let mut sink = [0u8; 4096];
    let drain = async { while matches!(input.read(&mut sink).await, Ok(1..)) {} };
    let _ = timeout(Duration::from_millis(500), drain).await;
    Ok(())
}

fn respond(d: &Daemon, site: &Site, from: IpAddr, head: &[u8], body: &str) -> Reply {
    let Ok(r) = proxy::parse(head) else {
        return plain("400 Bad Request", "This is not a request.");
    };
    answer(d, site, from, &r, body).unwrap_or_else(|e| {
        eprintln!("melliferd: phone: {e}");
        plain(
            "500 Internal Server Error",
            "Something went wrong on the computer.",
        )
    })
}

struct Out(OwnedWriteHalf);

impl Out {
    /// All of it within `limit`, however steadily the other end takes it.
    async fn all(&mut self, parts: &[&[u8]], limit: Duration) -> io::Result<()> {
        timeout(limit, async {
            for p in parts {
                self.send(p).await?;
            }
            Ok(())
        })
        .await?
    }

    async fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        // A few hundred KB of font may take a while on a bad connection.
        for part in bytes.chunks(32 * 1024) {
            timeout(PATIENCE, self.0.write_all(part))
                .await
                .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
        }
        Ok(())
    }

    async fn chunk(&mut self, html: &str) -> io::Result<()> {
        if html.is_empty() {
            return Ok(());
        }
        self.send(format!("{:x}\r\n{html}\r\n", html.len()).as_bytes())
            .await
    }
}

enum NoRequest {
    Gone,
    Bad(&'static str, &'static str),
}

/// A request's head, with its empty line, and its body.
async fn read(from: &mut OwnedReadHalf) -> std::result::Result<(Vec<u8>, String), NoRequest> {
    let mut buf = Vec::with_capacity(2048);
    let end = loop {
        let end = buf.windows(4).position(|w| w == b"\r\n\r\n");
        if end.unwrap_or(buf.len()) > MAX_HEAD {
            return Err(NoRequest::Bad(
                "431 Request Header Fields Too Large",
                "The request is too large.",
            ));
        }
        if let Some(i) = end {
            break i + 4;
        }
        if !matches!(from.read_buf(&mut buf).await, Ok(1..)) {
            return Err(NoRequest::Gone);
        }
    };
    let mut body = buf.split_off(end);
    let length = match proxy::parse(&buf).map(|r| r.body) {
        Ok(Body::Length(n)) => usize::try_from(n).unwrap_or(usize::MAX),
        Ok(Body::None) => 0,
        _ => return Err(NoRequest::Bad("400 Bad Request", "This is not a request.")),
    };
    if length > MAX_BODY {
        return Err(NoRequest::Bad(
            "413 Content Too Large",
            "The message is too long.",
        ));
    }
    if body.len() > length {
        return Err(NoRequest::Bad("400 Bad Request", "One request at a time."));
    }
    while body.len() < length {
        if !matches!(from.read_buf(&mut body).await, Ok(1..)) {
            return Err(NoRequest::Gone);
        }
        if body.len() > length {
            return Err(NoRequest::Bad("400 Bad Request", "One request at a time."));
        }
    }
    match String::from_utf8(body) {
        Ok(b) => Ok((buf, b)),
        Err(_) => Err(NoRequest::Bad("400 Bad Request", "This is not a form.")),
    }
}

// ---- requests ----

fn answer(d: &Daemon, site: &Site, from: IpAddr, r: &Request, body: &str) -> Result<Reply> {
    // A site whose name was pointed at this address, and forms on others.
    if r.host != site.host {
        return Ok(plain(FORBIDDEN, "Open the address your computer shows."));
    }
    let origin = header(r, "origin");
    let ours = matches!(origin, Ok(Some(o)) if o == site.origin());
    if !ours && origin != Ok(None) {
        return Ok(plain(FORBIDDEN, "This came from another site."));
    }
    let first = String::from_utf8_lossy(r.first_line);
    let mut words = first.split(' ');
    let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    match method {
        "GET" if body.is_empty() => {
            if let Some((kind, bytes)) = pages::asset(path) {
                return Ok(Reply {
                    status: OK,
                    kind,
                    more: vec![
                        "Cache-Control: private, max-age=604800".into(),
                        "Content-Security-Policy: default-src 'none'".into(),
                    ],
                    body: bytes,
                    chat: None,
                });
            }
            let Some(who) = who(d, site, from, r)? else {
                let code = rules::field(query, "c").unwrap_or_default();
                let status = if path == "/pair" {
                    OK
                } else {
                    "401 Unauthorized"
                };
                return Ok(page(status, pages::pair(d, &code, None)?));
            };
            show(d, who, path)
        }
        "POST" => {
            let form = matches!(header(r, "content-type"), Ok(Some(t))
                if t.split(';').next().is_some_and(|t| t.trim().eq_ignore_ascii_case("application/x-www-form-urlencoded")));
            if !ours || !form {
                return Ok(plain(FORBIDDEN, "This came from another site."));
            }
            let who = who(d, site, from, r)?;
            if path == "/pair" {
                return let_in(d, site.way, from, r, body, who);
            }
            let Some(who) = who else {
                return Ok(page("401 Unauthorized", pages::pair(d, "", None)?));
            };
            let csrf = rules::field(body, "k").unwrap_or_default();
            if !same(csrf.as_bytes(), who.csrf.as_bytes()) {
                return Ok(plain(FORBIDDEN, "This page is too old. Load it again."));
            }
            act(d, &who, path, body)
        }
        _ => Ok(plain("405 Method Not Allowed", "Not here.")),
    }
}

fn let_in(
    d: &Daemon,
    way: Way,
    from: IpAddr,
    r: &Request,
    body: &str,
    old: Option<Who>,
) -> Result<Reply> {
    let typed = rules::field(body, "c").unwrap_or_default();
    let agent = header(r, "user-agent").ok().flatten().unwrap_or("");
    match redeem(d, way, from, &typed, agent) {
        Ok(token) => {
            // The same browser once more: one line in the list is enough.
            if let Some(w) = old {
                remove(d, w.id)?;
            }
            let mut r = go_to("/");
            r.more.push(format!(
                "Set-Cookie: {COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age=31536000"
            ));
            Ok(r)
        }
        Err(why) => Ok(page(FORBIDDEN, pages::pair(d, "", Some(why))?)),
    }
}

/// `7` of `/chat/7/stop`, with what comes after it.
fn chat_path(path: &str) -> Option<(Id, &str)> {
    let rest = path.strip_prefix("/chat/")?;
    let (id, what) = rest.split_once('/').unwrap_or((rest, ""));
    let digits = !id.is_empty() && id.len() <= 18 && id.bytes().all(|b| b.is_ascii_digit());
    Some((id.parse().ok().filter(|_| digits)?, what))
}

fn chat(d: &Daemon, id: Id) -> Result<Option<Session>> {
    let all = d.db(|s| s.sessions())?;
    Ok(all.into_iter().find(|s| s.id == id && s.kind.is_chat()))
}

fn take_said(d: &Daemon, who: &Who, chat: Option<Id>) -> Said {
    let mut n = now(d);
    match n.said.get(&who.id) {
        Some(s) if s.chat == chat => n.said.remove(&who.id).unwrap_or_default(),
        _ => Said::default(),
    }
}

fn show(d: &Daemon, who: Who, path: &str) -> Result<Reply> {
    if let Some((id, "")) = chat_path(path) {
        let Some(s) = chat(d, id)? else {
            return Ok(page("404 Not Found", pages::missing(d)?));
        };
        let said = take_said(d, &who, Some(id));
        let p = pages::chat(d, &who.csrf, &s, &said)?;
        let nonce = p.nonce.clone();
        let mut r = page(OK, p);
        r.chat = Some((id, who, nonce));
        return Ok(r);
    }
    Ok(match path {
        "/" => page(OK, pages::home(d)?),
        "/pair" => go_to("/"),
        "/new" => {
            let said = take_said(d, &who, None);
            page(OK, pages::new_chat(d, &who.csrf, &said)?)
        }
        _ => page("404 Not Found", pages::missing(d)?),
    })
}

/// Whether a page's answer is one that its question takes from a phone. `saw`
/// is the mark of what the page showed.
fn choice(
    q: &mellifer_core::asks::Question,
    say: &str,
    saw: &str,
    may_allow: bool,
) -> Option<String> {
    let o = mellifer_core::reach::offer(q);
    match say {
        "once" => {
            let shown = o.seen().as_deref().map(mark)?;
            o.once
                .filter(|_| may_allow && same(shown.as_bytes(), saw.as_bytes()))
        }
        "no" => o.no,
        _ => None,
    }
}

/// What a page sends back to say what it showed.
fn mark(whole: &str) -> String {
    hex(&hash(&["mellifer saw ", whole]))
}

/// The four things a phone can do.
fn act(d: &Daemon, who: &Who, path: &str, body: &str) -> Result<Reply> {
    let text = rules::field(body, "text").unwrap_or_default();
    let too_long = text.chars().count() > MAX_MESSAGE;
    let say = |chat, error: Option<String>, draft| {
        let said = Said { chat, error, draft };
        now(d).said.insert(who.id, said);
    };
    if path == "/new" {
        let project = rules::field(body, "project").and_then(|p| p.parse::<Id>().ok());
        let kind = match rules::field(body, "agent").as_deref() {
            Some("codex") => SessionKind::Codex,
            _ => SessionKind::Claude,
        };
        let error = match project {
            None => "Choose a project.".to_string(),
            Some(_) if text.trim().is_empty() => "Write a message first.".into(),
            Some(_) if too_long => "The message is too long.".into(),
            Some(p) => match begin(d, p, kind, &text) {
                Ok(s) => return Ok(go_to(&format!("/chat/{}", s.id))),
                Err(e) => e.to_string(),
            },
        };
        say(None, Some(error), text);
        return Ok(go_to("/new"));
    }
    let Some((id, what)) = chat_path(path) else {
        return Ok(page("404 Not Found", pages::missing(d)?));
    };
    // An id is used again after its chat was deleted.
    let at = rules::field(body, "at").and_then(|a| a.parse::<i64>().ok());
    if chat(d, id)?.is_none_or(|s| Some(s.created_at) != at) {
        return Ok(page("404 Not Found", pages::missing(d)?));
    }
    match what {
        "send" if text.trim().is_empty() => {}
        "send" if too_long => say(Some(id), Some("The message is too long.".into()), text),
        "send" => {
            if let Err(e) = chats::send(d, id, text.as_str(), false) {
                say(Some(id), Some(e.to_string()), text);
            }
        }
        "answer" => {
            let f = |name| rules::field(body, name).unwrap_or_default();
            let asked = f("q");
            let all = crate::acp::questions(d);
            let q = all.iter().find(|q| q.session == id && q.id == asked);
            let error = match q {
                None => Some("It doesn't wait for this answer any more.".into()),
                Some(q) => match choice(q, &f("say"), &f("saw"), who.may_allow) {
                    None => Some("This can only be answered on your computer.".into()),
                    Some(c) => crate::acp::answer(d, id, &asked, &c)
                        .and_then(|_| {
                            d.db(|s| {
                                s.add_audit(&format!(
                                    "Answered from phone {}, in chat {id}",
                                    who.id
                                ))
                            })
                        })
                        .err()
                        .map(|e| e.to_string()),
                },
            };
            if error.is_some() {
                say(Some(id), error, String::new());
            }
        }
        "stop" => {
            let back: Vec<_> = chats::stop(d, id)
                .into_iter()
                .map(|w| w.message.text)
                .collect();
            if !back.is_empty() {
                say(Some(id), None, back.join("\n\n"));
            }
        }
        _ => return Ok(page("404 Not Found", pages::missing(d)?)),
    }
    Ok(go_to(&format!("/chat/{id}")))
}

/// A new chat as the project has it, in the mode every new chat has. Nothing
/// about it comes from the phone but the agent and the words.
fn begin(d: &Daemon, project: Id, kind: SessionKind, text: &str) -> Result<Session> {
    let set = d.db(|s| s.project_settings(project))?;
    let options = ChatOptions {
        model: set.model.filter(|_| set.agent == Some(kind)),
        mode: pages::new_mode(d),
        ..Default::default()
    };
    chats::create(d, project, kind, options, ChatMessage::from(text))
}

/// The conversation, and what is added to it while the agent answers.
async fn stream(
    d: &Daemon,
    id: Id,
    who: &Who,
    mut feed: pages::Feed,
    out: &mut Out,
    from: &mut OwnedReadHalf,
) -> io::Result<()> {
    let bad = |e: Error| io::Error::other(e.to_string());
    let began = Instant::now();
    let mut quiet = Instant::now();
    let last = d.db(|s| s.last_session_seq(id)).map_err(bad)?;
    let mut after = (last - SHOWN_EVENTS).max(0);
    if after > 0 {
        out.chunk(&feed.note("Earlier messages are on your computer."))
            .await?;
    }
    loop {
        // Agents write what they like. Reading it as Markdown holds up nobody,
        // and nobody waits for it when this is switched off.
        let (d2, phone) = (d.clone(), who.id);
        let next = move || next_part(&d2, phone, id, after, feed);
        let Some(part) = tokio::task::spawn_blocking(next).await?.map_err(bad)? else {
            return Ok(());
        };
        let Part {
            html, more, done, ..
        } = part;
        (feed, after) = (part.feed, part.after);
        if done {
            out.chunk(&html).await?;
            return d.db(|s| s.see_chat(id, s.last_end(id)?)).map_err(bad);
        }
        let mut html = html;
        if !html.is_empty() || quiet.elapsed() > STREAM_PING {
            quiet = Instant::now();
            html.push_str("<!-- -->");
            out.chunk(&html).await?;
        }
        if more {
            continue;
        }
        if began.elapsed() > STREAM_LIVES {
            return out.chunk(&feed.go_on(id)).await;
        }
        let mut b = [0u8; 1];
        tokio::select! {
            // The phone has nothing more to say: it left.
            _ = from.read(&mut b) => return Err(io::ErrorKind::ConnectionAborted.into()),
            _ = tokio::time::sleep(STREAM_EVERY) => {}
        }
    }
}

/// Some more of a conversation.
struct Part {
    feed: pages::Feed,
    after: i64,
    html: String,
    /// There is more in the store.
    more: bool,
    /// The agent is done, and so is the page.
    done: bool,
}

/// `None` when the phone may not see it any more.
fn next_part(
    d: &Daemon,
    phone: Id,
    id: Id,
    after: i64,
    mut feed: pages::Feed,
) -> Result<Option<Part>> {
    if !d.db(|s| s.phones())?.iter().any(|p| p.id == phone) {
        return Ok(None);
    }
    let now = chats::feed(d, id, after, 200)?;
    let more = now.events.len() == 200;
    let after = now.events.last().map_or(after, |e| e.seq);
    let mut html = feed.events(&now.events);
    if !more {
        // The answer goes on last: what is written after it would be in it.
        let mut asks = crate::acp::questions(d);
        asks.retain(|q| q.session == id);
        html.push_str(&feed.state(&now, &asks));
        html.push_str(&feed.writing(&now.partial));
    }
    let done = !more && !now.working;
    if done {
        let failed = chat(d, id)?.filter(|s| s.state == SessionState::Failed);
        html.push_str(&feed.end(failed.and_then(|s| s.error), now.resumes_at, &now.left));
    }
    Ok(Some(Part {
        feed,
        after,
        html,
        more,
        done,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_paths_hold_a_number_and_nothing_else() {
        assert_eq!(chat_path("/chat/7"), Some((7, "")));
        assert_eq!(chat_path("/chat/7/stop"), Some((7, "stop")));
        for bad in [
            "/chat/",
            "/chat/+7",
            "/chat/-7",
            "/chat/7a",
            "/chat/%37",
            "/chat/99999999999999999999",
            "/chats/7",
        ] {
            assert_eq!(chat_path(bad), None, "{bad}");
        }
        assert_eq!(chat_path("/chat/7/../../x"), Some((7, "../../x")));
    }

    #[test]
    fn strangers_cannot_take_every_connection() {
        let all = Arc::default();
        let ip = |n| IpAddr::from([10, 0, 0, n]);
        let mut held = Vec::new();
        for n in 1..=9 {
            held.extend((0..20).filter_map(|_| Slot::take(&all, ip(n), false)));
        }
        assert_eq!(held.len(), MAX_STRANGERS);
        // A phone that was here before still gets all of its places.
        let phone: Vec<_> = (0..20)
            .filter_map(|_| Slot::take(&all, ip(99), true))
            .collect();
        assert_eq!(phone.len(), MAX_FROM_ONE);
        // One that has just paired gives a stranger's place back.
        assert!(Slot::take(&all, ip(50), false).is_none());
        held[0].is_known();
        held[0].is_known();
        assert!(Slot::take(&all, ip(50), false).is_some());
        drop((held, phone));
        let m = all.lock().unwrap();
        assert_eq!((m.by.len(), m.strangers), (0, 0));
    }

    #[test]
    fn a_token_is_good_only_where_it_was_paired() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let phone = |way, addr: &str| mellifer_store::Phone {
            id: 1,
            name: "iPhone".into(),
            token_hash: vec![1],
            added_at: 0,
            last_seen: 0,
            way,
            addr: addr.into(),
        };
        let ts = phone(Some(Way::Tailscale), "100.64.0.7");
        assert!(fits(&ts, Way::Tailscale, ip("100.64.0.7")));
        assert!(!fits(&ts, Way::Tailscale, ip("100.64.0.8")), "stolen");
        assert!(!fits(&ts, Way::Lan, ip("100.64.0.7")));
        // Read on the local network, it doesn't open Tailscale's side.
        let lan = phone(Some(Way::Lan), "192.168.1.7");
        assert!(fits(&lan, Way::Lan, ip("192.168.1.8")));
        assert!(!fits(&lan, Way::Tailscale, ip("192.168.1.7")));
        assert!(!fits(&phone(None, ""), Way::Lan, ip("192.168.1.7")));
    }

    #[tokio::test]
    async fn a_reply_ends_however_slowly_it_is_taken() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut slow = TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
        let (_keep, output) = l.accept().await.unwrap().0.into_split();
        let taking = tokio::spawn(async move {
            let mut b = vec![0; 64 * 1024];
            while matches!(slow.read(&mut b).await, Ok(1..)) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let began = Instant::now();
        let body = vec![0; 64 * 1024 * 1024];
        let end = Out(output).all(&[&body], Duration::from_millis(300)).await;
        assert_eq!(end.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(began.elapsed() < Duration::from_secs(2));
        taking.abort();
    }

    #[test]
    fn tokens_are_long_and_never_the_same() {
        let (a, b) = (random::<32>().unwrap(), random::<32>().unwrap());
        assert_ne!(a, b);
        assert_eq!(hex(&a).len(), 64);
        assert!(same(b"abc", b"abc") && !same(b"abc", b"abd") && !same(b"abc", b"ab"));
    }
}
