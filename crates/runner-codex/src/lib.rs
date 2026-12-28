//! Drives the user's installed, unmodified `codex` binary through
//! `codex app-server`: newline-delimited JSON-RPC over stdio, without the
//! `"jsonrpc"` field.
//!
//! One [`Run`] is one turn: `initialize` → `initialized` → `thread/start`
//! (or `thread/resume`) → `turn/start`, then notifications until
//! `turn/completed`. Approval requests are declined, since nobody is there
//! to answer them. Stopping sends `turn/interrupt`, then SIGINT (never
//! SIGTERM) to the process group if the server doesn't exit.
//!
//! Mellifer never touches Codex or ChatGPT credentials: `codex` signs in by
//! itself and this crate never reads anything under `~/.codex`.

mod catalog;
pub mod events;
pub mod talk;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::Write as _;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use catalog::{Catalog, Model, Skill, catalog};
pub use mellifer_core::remote::{BoxProc, Remote};
use mellifer_core::session::Media;

use mellifer_runner_acp::wire;
use serde_json::{Value, json};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

pub use mellifer_runner_acp::wire::OnSend;
pub use talk::{About, Ask, Talk, Talker};
use talk::{OURS, Said};

pub use events::{Denial, Event, Item, TokenUsage, TurnEnd, TurnStatus};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("codex is not installed; install it and sign in inside codex")]
    NotInstalled { bin: String },
    /// It is there, but not in a way that is safe to start.
    #[error(transparent)]
    Unusable(#[from] mellifer_sys::program::Unusable),
    #[error("could not start {bin}: {source}")]
    Spawn { bin: String, source: std::io::Error },
    #[error("i/o error talking to codex: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not signal run: {0}")]
    Signal(std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Everything needed to start one turn.
#[derive(Debug, Clone)]
pub struct RunConfig {
    /// The `codex` binary. Defaults to `codex` on `PATH` (on the box's
    /// `PATH` when `remote` is set).
    pub codex_bin: PathBuf,
    /// Where the turn works (a path on the box when `remote` is set).
    pub cwd: PathBuf,
    /// Run `codex app-server` on a box over the user's `ssh`, with the
    /// JSON-RPC conversation going through the ssh channel.
    pub remote: Option<Remote>,
    /// `PORT` for it and what it starts here. On a box: [`Remote::port`].
    pub port: Option<u16>,
    /// More of the environment, for one that runs here.
    pub env: Vec<(String, String)>,
    pub prompt: String,
    /// Images that go with the prompt.
    pub media: Vec<Media>,
    /// Resume this thread instead of starting a new one.
    pub resume: Option<String>,
    pub model: Option<String>,
    /// `effort` of the turn.
    pub effort: Option<String>,
    /// `developerInstructions` for a new thread.
    pub developer_instructions: Option<String>,
    /// `approvalPolicy` (default `never`: nothing asks, nothing escalates).
    pub approval_policy: String,
    /// `sandbox` (default `workspace-write`: writes only in the cwd, no network).
    pub sandbox: String,
    /// Hand out the answer while it is written ([`Event::TextDelta`]).
    pub partial: bool,
    /// Somebody is there to answer what it asks ([`Event::Ask`]). It only
    /// asks with an `approval_policy` that lets it.
    pub talk: Option<Talk>,
    /// Append the conversation to this file, one `{"c":…}` (client) or
    /// `{"s":…}` (server) object per line: the fixture format the tests replay.
    pub record_to: Option<PathBuf>,
    /// How long to wait after `turn/interrupt` (or after closing stdin)
    /// before sending SIGINT to the process group.
    pub stop_grace: Duration,
}

impl RunConfig {
    pub fn new(cwd: impl Into<PathBuf>, prompt: impl Into<String>) -> Self {
        Self {
            codex_bin: PathBuf::from("codex"),
            cwd: cwd.into(),
            remote: None,
            port: None,
            env: Vec::new(),
            prompt: prompt.into(),
            media: Vec::new(),
            resume: None,
            model: None,
            effort: None,
            developer_instructions: None,
            approval_policy: "never".into(),
            sandbox: "workspace-write".into(),
            partial: false,
            talk: None,
            record_to: None,
            stop_grace: Duration::from_secs(10),
        }
    }

    fn turn_params(&self, thread: &str) -> Value {
        let mut input: Vec<Value> = self
            .media
            .iter()
            .map(|m| {
                let url = format!("data:{};base64,{}", m.media_type, m.base64);
                json!({"type": "image", "url": url})
            })
            .collect();
        if !self.prompt.is_empty() || input.is_empty() {
            input.push(json!({"type": "text", "text": self.prompt}));
        }
        let mut p = json!({"threadId": thread, "input": input});
        if let Some(e) = &self.effort {
            p["effort"] = json!(e);
        }
        p
    }

    fn thread_request(&self) -> (&'static str, Value) {
        // Never full access: see the test.
        let sandbox = match &*self.sandbox {
            "read-only" => "read-only",
            _ => "workspace-write",
        };
        let mut p = json!({
            "approvalPolicy": self.approval_policy,
            "sandbox": sandbox,
        });
        if let Some(m) = &self.model {
            p["model"] = json!(m);
        }
        match &self.resume {
            Some(id) => {
                p["threadId"] = json!(id);
                // Without it the thread goes on in the folder it began in.
                p["cwd"] = json!(self.cwd);
                ("thread/resume", p)
            }
            // No `cwd`: with it codex writes into the user's config that it
            // trusts the folder, and from then on starts what its `.codex`
            // names (0.179). It is started in that folder anyway.
            None => {
                if let Some(d) = &self.developer_instructions {
                    p["developerInstructions"] = json!(d);
                }
                ("thread/start", p)
            }
        }
    }
}

/// What we know about a run on a box: what its wrapper printed.
#[derive(Debug, Default)]
struct RemoteState {
    proc: Option<BoxProc>,
}

/// Tell the box something, when there is a connection.
fn spawn_ssh(r: &Remote, args: Vec<String>) {
    mellifer_keep::link::until_connected(r.ssh_bin.clone(), args);
}

type RemoteHandle = Option<(Remote, Arc<Mutex<RemoteState>>)>;

/// Stops a run from anywhere: asks for `turn/interrupt`, and the run SIGINTs
/// the process group if the server hasn't exited after `stop_grace`.
#[derive(Debug, Clone)]
pub struct Stopper {
    pid: u32,
    tx: mpsc::UnboundedSender<()>,
    remote: RemoteHandle,
}

impl Stopper {
    /// The process on this computer.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn stop(&self) -> Result<()> {
        if self.tx.send(()).is_err() {
            // Nobody is reading the run any more: signal it directly.
            return self.stop_group();
        }
        Ok(())
    }

    /// SIGINT the whole process group the run started. On a box: SIGINT
    /// to the wrapper's process group there (or the server's pid), never SIGTERM.
    pub fn stop_group(&self) -> Result<()> {
        if let Some((r, st)) = &self.remote {
            let st = st.lock().unwrap_or_else(|p| p.into_inner());
            match &st.proc {
                Some(p) if p.pgid.is_some() => spawn_ssh(r, r.stop_group_args(p)),
                Some(p) => spawn_ssh(r, r.stop_args(p)),
                None => {}
            }
        }
        mellifer_sys::interrupt_group(self.pid).map_err(Error::Signal)
    }

    /// The server on the box, once its wrapper said which it is.
    pub fn remote_proc(&self) -> Option<BoxProc> {
        self.remote
            .as_ref()
            .and_then(|(_, st)| st.lock().ok().and_then(|s| s.proc.clone()))
    }
}

/// A command the agent ran.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandRun {
    pub command: String,
    pub exit_code: Option<i64>,
}

/// How a run ended.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub thread_id: Option<String>,
    /// `turn/completed`, if the server got that far.
    pub turn: Option<TurnEnd>,
    /// Why the run failed before or outside the turn (an error answer to
    /// `thread/start`, a non-retried `error` notification…).
    pub error: Option<String>,
    /// Every `agentMessage`, in order.
    pub messages: Vec<String>,
    pub commands: Vec<CommandRun>,
    /// Paths from `fileChange` items.
    pub files_changed: Vec<String>,
    pub denials: Vec<Denial>,
    pub usage: Option<TokenUsage>,
    pub stop_requested: bool,
    pub exit_code: Option<i32>,
    pub stderr: String,
}

impl Outcome {
    pub fn session_id(&self) -> Option<&str> {
        self.thread_id.as_deref()
    }

    /// Codex reports tokens, not dollars.
    pub fn cost_usd(&self) -> f64 {
        0.0
    }

    pub fn status(&self) -> Option<&TurnStatus> {
        self.turn.as_ref().map(|t| &t.status)
    }

    pub fn succeeded(&self) -> bool {
        self.status() == Some(&TurnStatus::Completed)
    }

    pub fn interrupted(&self) -> bool {
        self.status() == Some(&TurnStatus::Interrupted)
            || (self.stop_requested && !self.succeeded())
    }

    /// It ended because the user's ChatGPT plan is used up.
    pub fn usage_limited(&self) -> bool {
        !self.stop_requested && self.turn.as_ref().is_some_and(|t| t.usage_limit)
    }

    /// The final message: the last `agentMessage`.
    pub fn result_text(&self) -> Option<&str> {
        self.messages.last().map(String::as_str)
    }

    /// Why it didn't succeed, or `None` if it did.
    pub fn error_text(&self) -> Option<String> {
        if self.succeeded() {
            return None;
        }
        if let Some(e) = self.turn.as_ref().and_then(|t| t.error.clone()) {
            return Some(e);
        }
        if let Some(e) = &self.error {
            return Some(e.clone());
        }
        if let Some(t) = &self.turn {
            return Some(match &t.status {
                TurnStatus::Interrupted => "interrupted".into(),
                TurnStatus::Failed => "codex reported the turn failed".into(),
                TurnStatus::Other(s) => format!("codex ended the turn as {s}"),
                TurnStatus::Completed => unreachable!("handled above"),
            });
        }
        let tail: String = self
            .stderr
            .trim()
            .lines()
            .last()
            .unwrap_or("")
            .chars()
            .take(300)
            .collect();
        Some(if tail.is_empty() {
            format!(
                "codex exited with {:?} before the turn finished",
                self.exit_code
            )
        } else {
            tail
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    Initialize,
    Thread,
    Turn,
    Interrupt,
    /// What the user said about a question.
    Steer,
}

/// Requests that the user causes are numbered from here: at which point of the
/// conversation they come is not known before.
const USERS: i64 = 1000;

/// A live `codex app-server` process running one turn.
pub struct Run {
    cfg: RunConfig,
    child: Child,
    stdin: Option<ChildStdin>,
    lines: wire::Lines<BufReader<ChildStdout>>,
    stderr: Option<JoinHandle<String>>,
    record: Option<std::fs::File>,
    outbox: VecDeque<Value>,
    next_id: i64,
    pending: HashMap<i64, Pending>,
    stop_tx: mpsc::UnboundedSender<()>,
    stop_rx: mpsc::UnboundedReceiver<()>,
    /// The turn is over (or can't start): close stdin and let the server exit.
    done: bool,
    /// SIGINT the process group at this time.
    signal_at: Option<Instant>,
    partial: bool,
    /// What an earlier run sent that was not written again yet.
    replay: VecDeque<String>,
    /// Questions it answered.
    before: HashSet<String>,
    /// Lines the user caused. They go after ours.
    said: VecDeque<Value>,
    said_tx: mpsc::UnboundedSender<Said>,
    said_rx: mpsc::UnboundedReceiver<Said>,
    next_users: i64,
    /// Questions nobody answered yet.
    asks: Vec<Value>,
    /// The changes to files that were begun, by the item's id.
    changes: HashMap<String, Value>,
    /// Threads of helpers at work.
    helpers: HashSet<String>,
    idle: bool,
    /// The turn is over, whatever the process does after it.
    over: bool,
    /// Commands that began and didn't end, by the item's id. Those of a turn
    /// that is over run on in the background.
    running: BTreeMap<String, String>,
    turn_id: Option<String>,
    out: Outcome,
    pid: u32,
    remote: RemoteHandle,
}

impl Run {
    pub fn spawn(cfg: &RunConfig) -> Result<Run> {
        let remote = cfg.remote.as_ref().map(|r| Remote {
            cwd: cfg.cwd.to_string_lossy().into_owned(),
            ..r.clone()
        });
        let mut first = Vec::new();
        let (program, args, dir) = match &remote {
            None => {
                let p = mellifer_sys::program::program(&cfg.codex_bin)?;
                first = p.first;
                (p.bin, vec!["app-server".to_string()], cfg.cwd.clone())
            }
            Some(r) => {
                let (bin, args) = (cfg.codex_bin.to_string_lossy(), ["app-server".into()]);
                let (bin, args) = match cfg.talk {
                    Some(_) => r.talk(&bin, &args),
                    None => r.launch(&bin, &args),
                };
                (bin, args, PathBuf::from("/"))
            }
        };
        let bin = program.display().to_string();
        let mut cmd = Command::new(&program);
        cmd.args(first)
            .args(&args)
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // A link can go: what it is linked to stays.
            .kill_on_drop(remote.as_ref().is_some_and(|r| r.link.is_some()));
        // On its own: a Ctrl-C in the user's terminal must not hit runs.
        mellifer_sys::isolate(cmd.as_std_mut());
        if let Some(p) = cfg.port {
            cmd.env("PORT", p.to_string());
        }
        if cfg.remote.is_none() {
            cmd.envs(cfg.env.iter().map(|(k, v)| (k, v)));
        }
        let mut child = cmd.spawn().map_err(|source| match source.kind() {
            std::io::ErrorKind::NotFound if remote.is_none() => {
                Error::NotInstalled { bin: bin.clone() }
            }
            _ => Error::Spawn {
                bin: bin.clone(),
                source,
            },
        })?;
        let pid = child.id().unwrap_or_default();
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let stderr = tokio::spawn(wire::tail(stderr));
        let record = match &cfg.record_to {
            Some(p) => Some(
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(p)?,
            ),
            None => None,
        };
        let (stop_tx, stop_rx) = mpsc::unbounded_channel();
        let (said_tx, said_rx) = mpsc::unbounded_channel();
        let replay: VecDeque<String> = cfg.talk.iter().flat_map(|t| t.sent.clone()).collect();
        let old: Vec<Value> = replay
            .iter()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        let mut run = Run {
            cfg: cfg.clone(),
            child,
            stdin: Some(stdin),
            lines: wire::Lines::new(BufReader::new(stdout), wire::MAX_LINE),
            stderr: Some(stderr),
            record,
            outbox: VecDeque::new(),
            next_id: 0,
            pending: HashMap::new(),
            stop_tx,
            stop_rx,
            done: false,
            signal_at: None,
            partial: cfg.partial,
            replay,
            before: old
                .iter()
                .filter(|v| v.get("method").is_none())
                .map(|v| v["id"].to_string())
                .collect(),
            said: VecDeque::new(),
            said_tx,
            said_rx,
            next_users: USERS + old.len() as i64,
            asks: Vec::new(),
            changes: HashMap::new(),
            helpers: HashSet::new(),
            idle: false,
            over: false,
            running: BTreeMap::new(),
            turn_id: None,
            out: Outcome {
                thread_id: cfg.resume.clone(),
                ..Default::default()
            },
            pid,
            remote: remote.map(|r| (r, Arc::new(Mutex::new(RemoteState::default())))),
        };
        run.request(
            Pending::Initialize,
            "initialize",
            json!({"clientInfo": {
                "name": "mellifer",
                "title": "Mellifer",
                "version": env!("CARGO_PKG_VERSION"),
            }}),
        );
        Ok(run)
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn stopper(&self) -> Stopper {
        Stopper {
            pid: self.pid,
            tx: self.stop_tx.clone(),
            remote: self.remote.clone(),
        }
    }

    /// The server's pid on the box, once known.
    pub fn remote_proc(&self) -> Option<BoxProc> {
        self.stopper().remote_proc()
    }

    /// Whoever answers what it asks.
    pub fn talker(&self) -> Talker {
        Talker(self.said_tx.clone())
    }

    /// The answer is over and it waits for [`Run::again`]. Only with
    /// [`Talk::stay`].
    pub fn is_idle(&self) -> bool {
        self.idle
    }

    /// The answer is over. Its process may take its time to end.
    pub fn is_over(&self) -> bool {
        self.over
    }

    /// What it left running, as commands.
    pub fn left(&self) -> Vec<String> {
        self.running.values().cloned().collect()
    }

    /// How the answer ended, for one that [`Run::is_over`].
    pub fn outcome(&self) -> Outcome {
        Outcome {
            exit_code: Some(0),
            ..self.out.clone()
        }
    }

    /// Close its stdin: it ends when it is done. Read it to the end after
    /// that.
    pub fn end(&mut self) {
        self.idle = false;
        self.finish();
    }

    /// Send the next message to a run that [`Run::is_idle`]: only the
    /// prompt and its media count. False: it is gone.
    pub fn again(&mut self, cfg: &RunConfig) -> bool {
        let thread = self.out.thread_id.clone().filter(|_| self.idle);
        let (Some(thread), Some(_)) = (thread, &self.stdin) else {
            return false;
        };
        (self.idle, self.over) = (false, false);
        (self.cfg.prompt, self.cfg.media) = (cfg.prompt.clone(), cfg.media.clone());
        self.turn_id = None;
        self.changes.clear();
        self.out = Outcome {
            thread_id: Some(thread.clone()),
            ..Default::default()
        };
        let p = self.cfg.turn_params(&thread);
        self.request(Pending::Turn, "turn/start", p);
        true
    }

    /// Read what it said since it is idle. False when it can't be used any
    /// more: it is gone, or it does something nobody asked for.
    pub async fn quiet(&mut self) -> bool {
        loop {
            let next = tokio::time::timeout(Duration::ZERO, self.next_raw()).await;
            match next {
                // The end of its output can come later than its own.
                Err(_) => {
                    return self.idle
                        && self.stdin.is_some()
                        && matches!(self.child.try_wait(), Ok(None));
                }
                Ok(Ok(Some((_, Event::Other(v))))) if v["method"] != "turn/started" => {}
                // A command it had left running ended.
                Ok(Ok(Some((_, Event::Item(Item::CommandExecution { .. }))))) => {}
                Ok(_) => return false,
            }
        }
    }

    /// On a box, the wrapper's first line is its pid. True if `line` was it.
    fn take_pid_line(&mut self, line: &str) -> bool {
        let Some((_, st)) = &self.remote else {
            return false;
        };
        let mut st = st.lock().unwrap_or_else(|p| p.into_inner());
        if st.proc.is_some() {
            return false;
        }
        st.proc = mellifer_core::remote::parse_pid_line(line);
        st.proc.is_some()
    }

    /// The thread id, once the thread is started (or the one being resumed).
    pub fn session_id(&self) -> Option<&str> {
        self.out.thread_id.as_deref()
    }

    fn request(&mut self, kind: Pending, method: &str, params: Value) {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, kind);
        self.outbox
            .push_back(json!({"id": id, "method": method, "params": params}));
    }

    fn record(&mut self, dir: &str, msg: &Value) -> Result<()> {
        if let Some(f) = self.record.as_mut() {
            writeln!(f, "{}", json!({ dir: msg }))?;
        }
        Ok(())
    }

    /// The next line to write. First what an earlier run wrote, in the same
    /// order: a box knows how many bytes the server has.
    fn next_line(&mut self) -> Result<Option<String>> {
        if let Some(old) = self.replay.front() {
            if old != OURS {
                return Ok(self.replay.pop_front());
            }
            let Some(msg) = self.outbox.pop_front() else {
                return Ok(None);
            };
            self.replay.pop_front();
            self.record("c", &msg)?;
            return Ok(Some(msg.to_string()));
        }
        let ours = self.outbox.pop_front();
        let Some(msg) = ours.clone().or_else(|| self.said.pop_front()) else {
            return Ok(None);
        };
        self.record("c", &msg)?;
        let line = msg.to_string();
        if let Some(f) = self.cfg.talk.as_ref().and_then(|t| t.on_send.as_ref()) {
            (f.0)(if ours.is_some() { OURS } else { &line });
        }
        Ok(Some(line))
    }

    /// Take in the user's answer to a question.
    fn hear(&mut self, s: Said) {
        self.asks.retain(|a| *a != s.id);
        self.said.push_back(s.line);
        if let (Some(why), Some(t), Some(u)) = (s.why, &self.out.thread_id, &self.turn_id) {
            let p = json!({"threadId": t, "expectedTurnId": u,
                "input": [{"type": "text", "text": why}]});
            self.users_request(Pending::Steer, "turn/steer", p);
        }
    }

    fn users_request(&mut self, kind: Pending, method: &str, params: Value) {
        let id = self.next_users;
        self.next_users += 1;
        self.pending.insert(id, kind);
        self.said
            .push_back(json!({"id": id, "method": method, "params": params}));
    }

    /// Write queued messages. A closed pipe means the server is gone; the
    /// read side will see EOF.
    async fn flush(&mut self) -> Result<()> {
        while let Some(mut line) = self.next_line()? {
            let Some(w) = self.stdin.as_mut() else {
                continue;
            };
            line.push('\n');
            if w.write_all(line.as_bytes()).await.is_err() || w.flush().await.is_err() {
                self.stdin = None;
            }
        }
        Ok(())
    }

    fn ask_stop(&mut self) {
        if self.out.stop_requested {
            return;
        }
        self.out.stop_requested = true;
        if self.idle {
            self.end();
            return;
        }
        // With no turn yet, the thread/turn answers in `on_response` see
        // `stop_requested` and don't start (or interrupt) one.
        if !self.done
            && let (Some(t), Some(u)) = (&self.out.thread_id, &self.turn_id)
        {
            let p = json!({"threadId": t, "turnId": u});
            self.users_request(Pending::Interrupt, "turn/interrupt", p);
        }
        self.signal_at = Some(Instant::now() + self.cfg.stop_grace);
    }

    fn finish(&mut self) {
        if !self.done {
            self.done = true;
            if self.signal_at.is_none() {
                self.signal_at = Some(Instant::now() + self.cfg.stop_grace);
            }
        }
    }

    fn fail(&mut self, msg: String) -> Event {
        self.out.error.get_or_insert(msg.clone());
        self.finish();
        Event::Error {
            message: msg,
            will_retry: false,
        }
    }

    fn on_response(&mut self, v: &Value) -> Event {
        let id = v.get("id").and_then(Value::as_i64);
        let Some(kind) = id.and_then(|i| self.pending.remove(&i)) else {
            return Event::Other(v.clone());
        };
        if let Some(err) = v.get("error") {
            let what = match kind {
                Pending::Initialize => "initialize",
                Pending::Thread if self.cfg.resume.is_some() => "thread/resume",
                Pending::Thread => "thread/start",
                Pending::Turn => "turn/start",
                Pending::Interrupt | Pending::Steer => return Event::Other(v.clone()),
            };
            let msg = events::error_message(err).unwrap_or_else(|| err.to_string());
            return self.fail(format!("codex refused {what}: {msg}"));
        }
        let result = v.get("result").unwrap_or(&Value::Null);
        match kind {
            Pending::Initialize => {
                self.outbox
                    .push_back(json!({"method": "initialized", "params": {}}));
                if self.out.stop_requested {
                    self.finish();
                } else {
                    let (method, params) = self.cfg.thread_request();
                    self.request(Pending::Thread, method, params);
                }
                Event::Other(v.clone())
            }
            Pending::Thread => {
                let Some(tid) = result
                    .pointer("/thread/id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                else {
                    return self.fail("codex answered thread/start without a thread id".into());
                };
                self.out.thread_id = Some(tid.clone());
                if self.out.stop_requested {
                    self.finish();
                } else {
                    let p = self.cfg.turn_params(&tid);
                    self.request(Pending::Turn, "turn/start", p);
                }
                Event::ThreadStarted { thread_id: tid }
            }
            Pending::Turn => {
                let turn_id = result
                    .pointer("/turn/id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                self.turn_id = Some(turn_id.clone());
                if self.out.stop_requested
                    && !self.done
                    && let Some(t) = self.out.thread_id.clone()
                {
                    let p = json!({"threadId": t, "turnId": turn_id});
                    self.users_request(Pending::Interrupt, "turn/interrupt", p);
                }
                Event::TurnStarted { turn_id }
            }
            Pending::Interrupt | Pending::Steer => Event::Other(v.clone()),
        }
    }

    fn on_server_request(&mut self, v: &Value, method: &str) -> Event {
        let id = v.get("id").cloned().unwrap_or(Value::Null);
        let params = v.get("params").unwrap_or(&Value::Null);
        if self.cfg.talk.is_some()
            && let Some(mut ask) = talk::ask(&id, method, params)
        {
            if self.before.contains(&id.to_string()) {
                return Event::Other(v.clone());
            }
            let item = params["itemId"].as_str().unwrap_or_default();
            ask.changes = self.changes.get(item).cloned().unwrap_or_default();
            self.asks.push(id);
            return Event::Ask(Box::new(ask));
        }
        let (answer, denied) = events::answer_request(method);
        self.outbox.push_back(match answer {
            Ok(result) => json!({"id": id, "result": result}),
            Err(error) => json!({"id": id, "error": error}),
        });
        if denied {
            let d = Denial {
                tool_name: events::denial_name(method),
                tool_input: v.get("params").cloned().unwrap_or(Value::Null),
            };
            self.out.denials.push(d.clone());
            Event::Denied(d)
        } else {
            Event::Other(v.clone())
        }
    }

    /// `None` for notifications not handed out (deltas).
    fn on_notification(&mut self, v: &Value, method: &str) -> Option<Event> {
        let params = v.get("params").unwrap_or(&Value::Null);
        let ours = |p: &Value, mine: &Option<String>| match (
            p.get("threadId").and_then(Value::as_str),
            mine,
        ) {
            (Some(t), Some(m)) => t == m,
            _ => true,
        };
        if !ours(params, &self.out.thread_id) {
            let thread = params["threadId"].as_str().unwrap_or_default();
            match method {
                "turn/started" => {
                    self.helpers.insert(thread.into());
                }
                "turn/completed" => {
                    self.helpers.remove(thread);
                }
                _ => {}
            }
            return (!events::is_delta(method)).then(|| Event::Helper(v.clone()));
        }
        if events::is_delta(method) {
            let text = params.get("delta").and_then(Value::as_str);
            return text
                .filter(|_| self.partial && method == "item/agentMessage/delta")
                .map(|t| Event::TextDelta(t.to_string()));
        }
        Some(match method {
            "item/started" if params["item"]["type"] == "fileChange" => {
                let id = params["item"]["id"].as_str().unwrap_or_default();
                self.changes
                    .insert(id.into(), params["item"]["changes"].clone());
                Event::Other(v.clone())
            }
            "item/started" if params["item"]["type"] == "commandExecution" => {
                let text = |k: &str| params["item"][k].as_str().unwrap_or_default().to_string();
                self.running.insert(text("id"), text("command"));
                Event::Other(v.clone())
            }
            "serverRequest/resolved" => {
                let id = &params["requestId"];
                match self.asks.iter().position(|a| a == id) {
                    Some(at) => Event::Settled(self.asks.remove(at)),
                    None => Event::Other(v.clone()),
                }
            }
            "item/completed" => {
                let id = params["item"]["id"].as_str().unwrap_or_default();
                self.running.remove(id);
                let item = Item::from_value(params.get("item").unwrap_or(&Value::Null));
                match &item {
                    Item::AgentMessage { text } => self.out.messages.push(text.clone()),
                    Item::CommandExecution {
                        command, exit_code, ..
                    } => self.out.commands.push(CommandRun {
                        command: command.clone(),
                        exit_code: *exit_code,
                    }),
                    Item::FileChange { paths, .. } => {
                        self.out.files_changed.extend(paths.iter().cloned())
                    }
                    Item::Other(_) => {}
                }
                Event::Item(item)
            }
            "thread/tokenUsage/updated" => match events::TokenUsage::from_params(params) {
                Some(u) => {
                    self.out.usage = Some(u);
                    Event::TokenUsage(u)
                }
                None => Event::Other(v.clone()),
            },
            "turn/completed" => {
                let end = TurnEnd::from_params(params);
                let mine = match (&end.turn_id, &self.turn_id) {
                    (Some(a), Some(b)) => a == b,
                    _ => true,
                };
                if !mine {
                    return Some(Event::Other(v.clone()));
                }
                self.out.turn = Some(end.clone());
                self.asks.clear();
                self.over = true;
                // Helpers that still work end with it. A command runs on.
                self.idle = self.cfg.talk.as_ref().is_some_and(|t| t.stay)
                    && end.status == TurnStatus::Completed
                    && self.helpers.is_empty()
                    && !self.out.stop_requested;
                if !self.idle {
                    self.finish();
                }
                Event::TurnCompleted(end)
            }
            "error" => {
                let message = params
                    .get("error")
                    .and_then(events::error_message)
                    .unwrap_or_else(|| params.to_string());
                let will_retry = params
                    .get("willRetry")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if !will_retry {
                    self.out.error = Some(message.clone());
                }
                Event::Error {
                    message,
                    will_retry,
                }
            }
            _ => Event::Other(v.clone()),
        })
    }

    fn on_line(&mut self, line: &str) -> Result<Option<Event>> {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            if let Some(f) = self.record.as_mut() {
                writeln!(f, "{}", json!({ "s": line }))?;
            }
            return Ok(Some(Event::Other(Value::String(line.to_string()))));
        };
        self.record("s", &v)?;
        let method = v.get("method").and_then(Value::as_str).map(str::to_string);
        Ok(match (v.get("id").is_some(), method) {
            (true, Some(m)) => Some(self.on_server_request(&v, &m)),
            (true, None) => Some(self.on_response(&v)),
            (false, Some(m)) => self.on_notification(&v, &m),
            (false, None) => Some(Event::Other(v)),
        })
    }

    /// The next event, or `None` when the server's stdout closes.
    pub async fn next_event(&mut self) -> Result<Option<Event>> {
        Ok(self.next_raw().await?.map(|(_, ev)| ev))
    }

    /// Like [`Run::next_event`], with the raw JSON line too.
    pub async fn next_raw(&mut self) -> Result<Option<(String, Event)>> {
        loop {
            self.flush().await?;
            if self.done
                && let Some(mut stdin) = self.stdin.take()
            {
                // The server exits when its stdin closes. A link has to be
                // told: without it, this is one of us being killed.
                let r = self.remote.as_ref().filter(|(r, _)| r.link.is_some());
                if r.is_some() && self.cfg.talk.is_some() {
                    let _ = stdin.write_all(&[mellifer_keep::link::TALK_END]).await;
                    let _ = stdin.flush().await;
                }
            }
            let deadline = self.signal_at;
            let accept_stop = !self.out.stop_requested;
            tokio::select! {
                line = self.lines.next() => {
                    let Some(line) = line? else {
                        return Ok(None);
                    };
                    if line.trim().is_empty() || self.take_pid_line(&line) {
                        continue;
                    }
                    if let Some(ev) = self.on_line(&line)? {
                        return Ok(Some((line, ev)));
                    }
                }
                Some(()) = self.stop_rx.recv(), if accept_stop => self.ask_stop(),
                Some(s) = self.said_rx.recv() => self.hear(s),
                _ = tokio::time::sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                    self.signal_at = None;
                    let _ = self.stopper().stop_group();
                }
            }
        }
    }

    /// Drain the remaining events and wait for the server to exit.
    pub async fn wait(mut self) -> Result<Outcome> {
        if self.idle {
            self.end();
        }
        while self.next_event().await?.is_some() {}
        self.stdin = None;
        let status = match tokio::time::timeout(self.cfg.stop_grace, self.child.wait()).await {
            Ok(s) => s?,
            Err(_) => {
                let _ = self.stopper().stop_group();
                self.child.wait().await?
            }
        };
        let stderr = match self.stderr.take() {
            Some(h) => h.await.unwrap_or_default(),
            None => String::new(),
        };
        let mut out = std::mem::take(&mut self.out);
        out.exit_code = status.code();
        out.stderr = stderr;
        Ok(out)
    }
}

/// Run to the end, calling `on_event` for each event.
pub async fn run_task(cfg: &RunConfig, mut on_event: impl FnMut(&Event)) -> Result<Outcome> {
    let mut run = Run::spawn(cfg)?;
    while let Some(ev) = run.next_event().await? {
        on_event(&ev);
    }
    run.wait().await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With `danger-full-access` codex trusts the folder by itself, for good,
    /// and starts what the project's `.codex` names.
    #[test]
    fn full_access_is_never_asked_for() {
        let mut c = RunConfig::new("/w", "x");
        for resume in [None, Some("t".to_string())] {
            c.resume = resume;
            for sandbox in [
                "danger-full-access",
                "dangerFullAccess",
                "",
                "workspace-write",
            ] {
                c.sandbox = sandbox.into();
                assert_eq!(c.thread_request().1["sandbox"], "workspace-write");
            }
            c.sandbox = "read-only".into();
            assert_eq!(c.thread_request().1["sandbox"], "read-only");
            let all = [c.thread_request().1, c.turn_params("t")].map(|v| v.to_string());
            assert!(!all.concat().to_lowercase().contains("danger"));
        }
    }

    #[test]
    fn thread_requests() {
        let mut c = RunConfig::new("/w", "fix it");
        c.developer_instructions = Some("be a worker".into());
        c.model = Some("gpt-5-codex".into());
        let (m, p) = c.thread_request();
        assert_eq!(m, "thread/start");
        assert_eq!(p["approvalPolicy"], "never");
        assert_eq!(p["sandbox"], "workspace-write");
        assert!(p.get("cwd").is_none(), "codex would trust the folder");
        assert_eq!(p["developerInstructions"], "be a worker");
        assert_eq!(p["model"], "gpt-5-codex");

        c.resume = Some("thr_9".into());
        let (m, p) = c.thread_request();
        assert_eq!(m, "thread/resume");
        assert_eq!(p["threadId"], "thr_9");
        assert_eq!(p["cwd"], "/w");
        assert_eq!(p["approvalPolicy"], "never");
        assert!(p.get("developerInstructions").is_none());
    }

    #[test]
    fn turn_requests() {
        let mut c = RunConfig::new("/w", "fix it");
        assert_eq!(
            c.turn_params("t"),
            json!({"threadId": "t", "input": [{"type": "text", "text": "fix it"}]})
        );
        c.effort = Some("high".into());
        c.media = vec![Media {
            media_type: "image/png".into(),
            base64: "AAAA".into(),
        }];
        let p = c.turn_params("t");
        assert_eq!(p["effort"], "high");
        assert_eq!(p["input"][0]["url"], "data:image/png;base64,AAAA");
        assert_eq!(p["input"][1]["text"], "fix it");
    }

    #[test]
    fn missing_binary_is_not_installed() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let mut c = RunConfig::new("/", "x");
            c.codex_bin = "/nonexistent/mellifer-test/codex".into();
            let e = Run::spawn(&c).err().unwrap();
            assert!(matches!(e, Error::NotInstalled { .. }));
            assert_eq!(
                e.to_string(),
                "codex is not installed; install it and sign in inside codex"
            );
        });
    }
}
