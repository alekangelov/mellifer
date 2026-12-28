//! One ssh to the service on a box, for all calls to it: `melliferd pipe`
//! there takes requests as lines and gives the answers back as they come.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use mellifer_core::BoxHost;
use mellifer_core::remote::{REMOTE_PATH, printable, sh_c};
use mellifer_protocol::{APP_ERROR, Request, Response, RpcError};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, watch};

use super::there::{Hello, SAYS};
use crate::{Daemon, boxes};

/// The longest line either side takes.
pub const MOST: u64 = 64 << 20;
/// A service that has to be started first takes a while.
const FIRST_WORD: Duration = Duration::from_secs(60);
/// The app gives up after 60 s.
pub const LONGEST: Duration = Duration::from_secs(55);
/// What a login shell may say before we do.
const GREETING: u64 = 256 << 10;

pub enum Trouble {
    /// No connection to the box.
    Away(String),
    /// The box answers, but there is no service to talk to.
    Down(String),
}

type Waiting = Mutex<HashMap<u64, oneshot::Sender<Response>>>;

pub struct Wire {
    pub hello: Hello,
    to: mpsc::Sender<Vec<u8>>,
    waiting: Arc<Waiting>,
    next: AtomicU64,
    /// True once it broke.
    over: watch::Receiver<bool>,
    /// Ends with this.
    _ssh: Child,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

pub async fn dial(d: &Daemon, host: &BoxHost) -> Result<Wire, Trouble> {
    let away = |e: String| Trouble::Away(e);
    boxes::checked(host).map_err(|e| away(e.to_string()))?;
    let script = format!(
        "{REMOTE_PATH}; H=\"$HOME/{}\"; [ -x \"$H/bin/melliferd\" ] || \
         {{ echo \"Mellifer isn't set up there\" >&2; exit 97; }}; \
         MELLIFER_HOME=\"$H\" exec \"$H/bin/melliferd\" pipe",
        super::FOLDER
    );
    let mut c = Command::new(&d.inner.cfg.ssh_bin);
    // Not over a shared connection, which may be dead already.
    c.args(["-T", "-o", "ControlPath=none"])
        .args(["-o", "ServerAliveInterval=10"])
        .args(["-o", "ServerAliveCountMax=3"])
        .args(boxes::opts(d))
        .arg(&host.destination)
        .arg("--")
        .arg(sh_c(&script))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    mellifer_sys::isolate(c.as_std_mut());
    let mut ssh = c
        .spawn()
        .map_err(|e| away(format!("ssh doesn't start: {e}")))?;
    if let Some(pid) = ssh.id() {
        let _ = mellifer_sys::die_with_us(pid);
    }
    let (Some(mut stdin), Some(stdout), Some(stderr)) =
        (ssh.stdin.take(), ssh.stdout.take(), ssh.stderr.take())
    else {
        return Err(away("ssh has no pipes".into()));
    };
    let said = Arc::new(Mutex::new(String::new()));
    let words = said.clone();
    tokio::spawn(async move {
        let mut r = BufReader::new(stderr);
        let mut l = Vec::new();
        while matches!((&mut r).take(4096).read_until(b'\n', &mut l).await, Ok(1..)) {
            let t = String::from_utf8_lossy(&l);
            if !t.trim().is_empty() {
                *lock(&words) = printable(t.trim(), 300);
            }
            l.clear();
        }
    });
    let mut from = BufReader::new(stdout);
    let first = tokio::time::timeout(FIRST_WORD, async {
        let mut head = (&mut from).take(GREETING);
        let mut l = Vec::new();
        loop {
            l.clear();
            if !matches!(head.read_until(b'\n', &mut l).await, Ok(1..)) {
                return None;
            }
            let t = String::from_utf8_lossy(&l);
            if let Some(h) = t.trim().strip_prefix(SAYS) {
                return serde_json::from_str::<Hello>(h).ok();
            }
        }
    })
    .await;
    let hello = match first {
        Ok(Some(h)) => h,
        first => {
            // Its last words may still be on the way.
            let end = tokio::time::timeout(Duration::from_secs(2), ssh.wait()).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            let why = lock(&said).clone();
            let code = end.ok().and_then(|r| r.ok()).and_then(|s| s.code());
            return Err(match (first, code) {
                (Ok(_), Some(c)) if c != 255 => Trouble::Down(match why.is_empty() {
                    true => format!("Mellifer there ended ({c})"),
                    false => why,
                }),
                (Err(_), _) => Trouble::Away("it doesn't answer".into()),
                _ => Trouble::Away(crate::connect::explained(&why).title),
            });
        }
    };

    let (to, mut lines) = mpsc::channel::<Vec<u8>>(64);
    let waiting: Arc<Waiting> = Arc::default();
    let (broke, over) = watch::channel(false);
    let broke = Arc::new(broke);
    let b = broke.clone();
    tokio::spawn(async move {
        while let Some(l) = lines.recv().await {
            if stdin.write_all(&l).await.is_err() || stdin.flush().await.is_err() {
                break;
            }
        }
        b.send_replace(true);
    });
    let w = waiting.clone();
    tokio::spawn(async move {
        let mut l = Vec::new();
        loop {
            l.clear();
            let n = (&mut from).take(MOST).read_until(b'\n', &mut l).await;
            // Cut off in the middle, or longer than anything we ask for.
            if !matches!(n, Ok(1..)) || l.last() != Some(&b'\n') {
                break;
            }
            let Ok(r) = serde_json::from_slice::<Response>(&l) else {
                continue;
            };
            if let Some(tell) = r.id.as_u64().and_then(|id| lock(&w).remove(&id)) {
                let _ = tell.send(r);
            }
        }
        broke.send_replace(true);
        // Nobody answers those any more.
        lock(&w).clear();
    });
    Ok(Wire {
        hello,
        to,
        waiting,
        next: AtomicU64::new(1),
        over,
        _ssh: ssh,
    })
}

impl Wire {
    pub fn is_over(&self) -> bool {
        *self.over.borrow()
    }

    /// Until it breaks.
    pub async fn broken(&self) {
        let mut over = self.over.clone();
        let _ = over.wait_for(|o| *o).await;
    }

    /// Ask the service there. The answer is as the box gave it.
    pub async fn call(
        &self,
        method: &str,
        params: Value,
        most: Duration,
    ) -> Result<Value, RpcError> {
        let lost = || RpcError::new(APP_ERROR, "The connection to the box was lost");
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tell, hear) = oneshot::channel();
        lock(&self.waiting).insert(id, tell);
        if self.is_over() {
            lock(&self.waiting).remove(&id);
            return Err(lost());
        }
        let request = Request {
            jsonrpc: "2.0".into(),
            id: Some(id.into()),
            method: method.into(),
            params,
        };
        let mut line = serde_json::to_vec(&request).unwrap_or_default();
        line.push(b'\n');
        let all = async {
            self.to.send(line).await.map_err(|_| lost())?;
            hear.await.map_err(|_| lost())
        };
        let r = tokio::time::timeout(most, all).await;
        lock(&self.waiting).remove(&id);
        let r = r.map_err(|_| RpcError::new(APP_ERROR, "The box didn't answer in time"))??;
        match r.error {
            Some(e) => Err(e),
            None => Ok(r.result.unwrap_or(Value::Null)),
        }
    }
}
