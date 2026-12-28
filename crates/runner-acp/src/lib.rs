//! Drives any installed, unmodified agent that speaks the Agent Client
//! Protocol (<https://agentclientprotocol.com>): newline-delimited JSON-RPC
//! 2.0 over stdio, version 1 or 2, whichever the agent answers with.
//!
//! One [`Run`] is one answer: `initialize` → `session/new`, `session/resume`
//! or `session/load` → its settings → `session/prompt`, then updates until
//! the agent says that it is done. Its questions come out as [`Event::Ask`]
//! and wait for [`Handle::answer`]; nothing is ever allowed in here.
//! Stopping is the protocol's `session/cancel`, then SIGINT, and an end by
//! force only for one that ignores both for a long time.
//!
//! Mellifer doesn't offer files or terminals of its own to the agent: it
//! works on the files itself, with the user's rights. And it never signs in:
//! that happens in the agent's own program.

pub mod about;
pub mod clean;
mod tools;
pub mod wire;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use about::{About, Pick, Setting};
use mellifer_core::Agent;
pub use mellifer_core::remote::Remote;
use mellifer_core::remote::{BoxProc, LINK_EVENT, parse_pid_line};
use mellifer_core::session::{ChatMode, Media};
use serde_json::{Value, json};
use tokio::io::BufReader;
use tokio::process::{Child, ChildStdout, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;
pub use tools::Ask;
use tools::Tool;
pub use wire::OnSend;

/// Tool calls remembered at once.
const MAX_TOOLS: usize = 5000;
/// Of one answer without a pause.
const MAX_TEXT: usize = 4_000_000;

const NOT_FOUND: i64 = -32601;
const AUTH_REQUIRED: i64 = -32000;
const WRONG_VERSION: i64 = -32022;
const CANCELLED: i64 = -32800;

/// Every message here is for the user, after the agent's name.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{name} isn't installed here: there is no program called {bin}.")]
    NotInstalled { name: String, bin: String },
    /// It is there, but not in a way that is safe to start.
    #[error(transparent)]
    Unusable(#[from] mellifer_sys::program::Unusable),
    #[error("{name} could not be started: {source}")]
    Spawn {
        name: String,
        source: std::io::Error,
    },
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Everything needed for one answer.
#[derive(Debug, Clone)]
pub struct RunConfig {
    pub agent: Agent,
    /// What the user calls it.
    pub name: String,
    /// The program and its arguments.
    pub command: Vec<String>,
    /// Where it works (a path on the box when `remote` is set).
    pub cwd: PathBuf,
    pub remote: Option<Remote>,
    /// `PORT` for it and what it starts here. On a box: [`Remote::port`].
    pub port: Option<u16>,
    /// More of the environment, for one that runs here.
    pub env: Vec<(String, String)>,
    /// `None`: only ask what it can do.
    pub prompt: Option<String>,
    pub media: Vec<Media>,
    /// Go on with this session of the agent's.
    pub resume: Option<String>,
    /// The user's standing instructions, for a new session.
    pub instructions: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: ChatMode,
    /// Goes before the number of every question, so that it is the only one
    /// in its chat.
    pub tag: String,
    /// What was sent before, when this goes on with an answer that a box
    /// kept: exactly these lines are written again, and nothing in them is
    /// asked for twice.
    pub sent: Vec<String>,
    /// Told what is about to be sent, in order. The prompt comes without its
    /// text, to be kept short.
    pub on_send: Option<OnSend>,
    /// How long it may take to answer what isn't a prompt.
    pub patience: Duration,
    /// How long to wait after `session/cancel` before SIGINT.
    pub stop_grace: Duration,
    /// How long an agent that is done may take to end.
    pub end_grace: Duration,
}

impl RunConfig {
    pub fn new(agent: Agent, command: Vec<String>, cwd: impl Into<PathBuf>) -> Self {
        Self {
            agent,
            name: agent.label().into(),
            command,
            cwd: cwd.into(),
            remote: None,
            port: None,
            env: Vec::new(),
            prompt: None,
            media: Vec::new(),
            resume: None,
            instructions: None,
            model: None,
            effort: None,
            mode: ChatMode::Edit,
            tag: "q".into(),
            sent: Vec::new(),
            on_send: None,
            patience: Duration::from_secs(90),
            stop_grace: Duration::from_secs(10),
            end_grace: Duration::from_secs(3),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Event {
    /// The session is there, with everything the agent said about itself.
    /// `new`: it doesn't know the conversation.
    Session { id: String, new: bool },
    /// To be stored, in the shape of claude's events.
    Keep(Value),
    /// Shows what it does right now; not to be stored.
    Doing(Value),
    /// The next piece of the text it writes.
    Text(String),
    /// It waits for [`Handle::answer`].
    Ask(Box<Ask>),
    /// The question with this id needs no answer any more.
    Settled(String),
    /// What the user should know about how it runs.
    Note(String),
    /// The connection to the box went or came back.
    Link(Value),
}

enum Say {
    Stop,
    /// `None`: no answer, which is no.
    Answer(String, Option<String>),
}

/// What is known of the program on a box: what its wrapper printed.
#[derive(Debug, Default)]
struct There {
    proc: Option<BoxProc>,
}

type RemoteHandle = Option<(Remote, Arc<Mutex<There>>)>;

/// Stops a run and answers its questions, from anywhere.
#[derive(Debug, Clone)]
pub struct Handle {
    pid: u32,
    tx: mpsc::UnboundedSender<Say>,
    remote: RemoteHandle,
}

impl Handle {
    /// The process on this computer.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn stop(&self) {
        if self.tx.send(Say::Stop).is_err() {
            // Nobody reads the run any more: signal it directly.
            self.stop_group();
        }
    }

    /// `choice` is one of the ids it was asked with. `None` dismisses the
    /// question, which the agent has to take as a no.
    pub fn answer(&self, ask: &str, choice: Option<&str>) -> bool {
        let say = Say::Answer(ask.into(), choice.map(str::to_string));
        self.tx.send(say).is_ok()
    }

    /// SIGINT to everything the run started. On a box: to the program's
    /// process group there. Never SIGTERM.
    pub fn stop_group(&self) {
        if let Some((r, st)) = &self.remote {
            let st = st.lock().unwrap_or_else(|p| p.into_inner());
            let args = st.proc.as_ref().map(|p| match p.pgid {
                Some(_) => r.stop_group_args(p),
                None => r.stop_args(p),
            });
            if let Some(a) = args {
                mellifer_keep::link::until_connected(r.ssh_bin.clone(), a);
            }
        }
        let _ = mellifer_sys::interrupt_group(self.pid);
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum End {
    /// Never got to an end.
    #[default]
    None,
    Done,
    Stopped,
    Failed(String),
}

/// How it went.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub end: End,
    pub session: Option<String>,
    /// The session to go on with isn't there any more. Nothing was sent.
    pub gone: bool,
    /// It wants the user to sign in, in its own program.
    pub sign_in: bool,
    pub about: About,
}

impl Outcome {
    /// Why it didn't end well, for the user.
    pub fn error(&self) -> Option<&str> {
        match &self.end {
            End::Failed(e) => Some(e),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Waits {
    Hello,
    New,
    /// `session/load` tells the whole history first.
    Load,
    Resume,
    /// A setting: what it is, and the value it is to have.
    Set(&'static str, String),
    Prompt,
}

/// A question the agent waits on.
struct Open {
    id: String,
    rpc: Value,
    choices: Vec<String>,
}

pub struct Run {
    cfg: RunConfig,
    child: Child,
    lines: wire::Lines<BufReader<ChildStdout>>,
    out: Option<mpsc::UnboundedSender<String>>,
    stderr: Option<JoinHandle<String>>,
    tx: mpsc::UnboundedSender<Say>,
    rx: mpsc::UnboundedReceiver<Say>,
    pid: u32,
    remote: RemoteHandle,

    events: VecDeque<Event>,
    next_id: i64,
    waits: HashMap<i64, Waits>,
    /// Requests of an earlier run that were sent and not looked for yet.
    replay: VecDeque<(i64, String)>,
    /// Its requests that have an answer, or are waiting for one.
    asked: HashSet<String>,
    open: Vec<Open>,
    questions: usize,
    /// The settings still to be looked at.
    steps: VecDeque<&'static str>,

    about: About,
    session: Option<String>,
    prompted: bool,
    /// It said that it works, since the prompt (version 2).
    running: bool,
    tools: Vec<(String, Tool)>,
    /// What it is writing, and the message that belongs to.
    text: String,
    message: Option<String>,
    plans: usize,
    last_plan: Value,
    /// Numbers what is stored, so no two events are the same.
    n: usize,
    cost: Option<f64>,
    context: Value,

    stopping: bool,
    /// To be stopped once what a box kept has been read.
    stop_later: bool,
    /// An earlier run sent the cancel.
    cancelled: bool,
    /// The answer is over, or can't begin.
    done: bool,
    /// Another SIGINT at this time.
    signal_at: Option<Instant>,
    signals: u32,
    /// It has to answer something until then.
    due: Option<Instant>,
    away: bool,
    last_words: String,
    outcome: Outcome,
}

impl Run {
    pub fn spawn(cfg: &RunConfig) -> Result<Run> {
        let remote = cfg.remote.as_ref().map(|r| Remote {
            cwd: cfg.cwd.to_string_lossy().into_owned(),
            ..r.clone()
        });
        let (bin, rest) = cfg
            .command
            .split_first()
            .ok_or_else(|| Error::NotInstalled {
                name: cfg.name.clone(),
                bin: String::new(),
            })?;
        let mut first = Vec::new();
        let (program, args, dir) = match &remote {
            None => {
                let p = mellifer_sys::program::program(&mellifer_sys::expand_home(bin))?;
                first = p.first;
                (p.bin, rest.to_vec(), cfg.cwd.clone())
            }
            Some(r) => {
                let (bin, args) = r.talk(bin, rest);
                (bin, args, PathBuf::from("/"))
            }
        };
        let mut cmd = Command::new(&program);
        cmd.args(first)
            .args(&args)
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // A link can go: what it is linked to stays.
            .kill_on_drop(remote.as_ref().is_some_and(|r| r.link.is_some()));
        // On its own: a Ctrl-C in the user's terminal must not hit it.
        mellifer_sys::isolate(cmd.as_std_mut());
        if let Some(p) = cfg.port {
            cmd.env("PORT", p.to_string());
        }
        if cfg.remote.is_none() {
            cmd.envs(cfg.env.iter().map(|(k, v)| (k, v)));
        }
        let mut child = cmd.spawn().map_err(|source| match source.kind() {
            std::io::ErrorKind::NotFound if remote.is_none() && dir.is_dir() => {
                Error::NotInstalled {
                    name: cfg.name.clone(),
                    bin: bin.clone(),
                }
            }
            _ => Error::Spawn {
                name: cfg.name.clone(),
                source,
            },
        })?;
        let pid = child.id().unwrap_or_default();
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let (tx, rx) = mpsc::unbounded_channel();
        let mut run = Run {
            cfg: cfg.clone(),
            child,
            lines: wire::Lines::new(BufReader::new(stdout), wire::MAX_LINE),
            out: Some(wire::writer(stdin)),
            stderr: Some(tokio::spawn(wire::tail(stderr))),
            tx,
            rx,
            pid,
            remote: remote.map(|r| (r, Arc::default())),
            events: VecDeque::new(),
            next_id: 0,
            waits: HashMap::new(),
            replay: VecDeque::new(),
            asked: HashSet::new(),
            open: Vec::new(),
            questions: 0,
            steps: VecDeque::new(),
            about: About::default(),
            session: cfg.resume.clone(),
            prompted: false,
            running: false,
            tools: Vec::new(),
            text: String::new(),
            message: None,
            plans: 0,
            last_plan: Value::Null,
            n: 0,
            cost: None,
            context: Value::Null,
            stopping: false,
            stop_later: false,
            cancelled: false,
            done: false,
            signal_at: None,
            signals: 0,
            due: None,
            away: false,
            last_words: String::new(),
            outcome: Outcome::default(),
        };
        run.send_again();
        run.hello(1);
        Ok(run)
    }

    pub fn handle(&self) -> Handle {
        Handle {
            pid: self.pid,
            tx: self.tx.clone(),
            remote: self.remote.clone(),
        }
    }

    pub fn about(&self) -> &About {
        &self.about
    }

    // ---- to the agent ----

    fn send(&mut self, msg: &Value) {
        if let Some(f) = &self.cfg.on_send {
            (f.0)(&msg.to_string());
        }
        self.write(msg.to_string());
    }

    fn write(&mut self, line: String) {
        if let Some(out) = &self.out {
            let _ = out.send(line);
        }
    }

    /// What an earlier run sent, byte for byte: the box knows how much of it
    /// the agent has.
    fn send_again(&mut self) {
        for line in self.cfg.sent.clone() {
            let v: Value = serde_json::from_str(&line).unwrap_or_default();
            let method = v["method"].as_str();
            match (v["id"].as_i64(), method) {
                (Some(id), Some("session/prompt")) => {
                    self.next_id = self.next_id.max(id + 1);
                    self.replay.push_back((id, "session/prompt".into()));
                    let session = v.pointer("/params/sessionId").and_then(Value::as_str);
                    let told = v["told"] == true;
                    let line = self.prompt(id, session.unwrap_or_default(), told);
                    self.write(line.to_string());
                    continue;
                }
                (Some(id), Some(m)) => {
                    self.next_id = self.next_id.max(id + 1);
                    self.replay.push_back((id, m.into()));
                }
                (_, None) => {
                    self.asked.insert(v["id"].to_string());
                }
                (None, Some("session/cancel")) => self.cancelled = true,
                (None, Some(_)) => {}
            }
            self.write(line);
        }
    }

    fn request(&mut self, waits: Waits, method: &str, params: Value) {
        if !matches!(waits, Waits::Prompt) {
            self.due = Some(Instant::now() + self.cfg.patience);
        }
        if let Some(at) = self.replay.iter().position(|(_, m)| m == method)
            && let Some((id, _)) = self.replay.remove(at)
        {
            self.waits.insert(id, waits);
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.waits.insert(id, waits);
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
    }

    fn respond(&mut self, id: &Value, answer: std::result::Result<Value, Value>) {
        let key = id.to_string();
        if !self.asked.insert(key) {
            return;
        }
        self.send(&match answer {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}),
        });
    }

    fn hello(&mut self, version: u64) {
        let me = json!({"name": "mellifer", "title": "Mellifer",
            "version": env!("CARGO_PKG_VERSION")});
        let p = if version == 1 {
            json!({"protocolVersion": 1, "clientInfo": me, "clientCapabilities":
                {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false}})
        } else {
            json!({"protocolVersion": version, "info": me, "capabilities": {}})
        };
        self.request(Waits::Hello, "initialize", p);
    }

    fn begin(&mut self) {
        let mut p = json!({"cwd": self.cfg.cwd, "mcpServers": []});
        let id = self.cfg.resume.clone().filter(|_| self.about.goes_on());
        if let Some(id) = id {
            p["sessionId"] = json!(id);
            return match self.about.resume {
                true => self.request(Waits::Resume, "session/resume", p),
                false => self.request(Waits::Load, "session/load", p),
            };
        }
        if self.cfg.resume.is_some() {
            // It said before that it could.
            self.outcome.gone = true;
            return self.over(End::Failed("its session can't be continued".into()));
        }
        if let Some(i) = self
            .cfg
            .instructions
            .as_ref()
            .filter(|_| self.about.system_prompt)
        {
            p["systemPrompt"] = json!({"mode": "append", "content": [{"type": "text", "text": i}]});
        }
        self.request(Waits::New, "session/new", p);
    }

    /// `told`: the agent got the user's instructions another way.
    fn prompt(&self, id: i64, session: &str, told: bool) -> Value {
        let mut content: Vec<Value> = self
            .cfg
            .media
            .iter()
            .map(|m| json!({"type": "image", "mimeType": m.media_type, "data": m.base64}))
            .collect();
        let mut text = self.cfg.prompt.clone().unwrap_or_default();
        if let Some(i) = self.cfg.instructions.as_ref().filter(|_| !told) {
            text = format!("<instructions>\n{i}\n</instructions>\n\n{text}");
        }
        if !text.is_empty() || content.is_empty() {
            content.push(json!({"type": "text", "text": text}));
        }
        json!({"jsonrpc": "2.0", "id": id, "method": "session/prompt",
            "params": {"sessionId": session, "prompt": content}})
    }

    /// The next setting that isn't what the user chose, then the prompt.
    fn go_on(&mut self) {
        self.due = None;
        let session = self.session.clone().unwrap_or_default();
        let name = self.cfg.name.clone();
        while let Some(step) = self.steps.pop_front() {
            let about = self.about.clone();
            let (setting, want) = match step {
                "model" => (&about.model, self.cfg.model.clone()),
                "effort" => (&about.effort, self.cfg.effort.clone()),
                _ => match about.mode_for(self.cfg.mode) {
                    Ok(m) => (&about.mode, m.map(str::to_string)),
                    Err(about::NoPlan) => {
                        return self.over(End::Failed(format!(
                            "{name} has no mode that only reads, so \"plan only\" can't be kept. \
                             Nothing was sent."
                        )));
                    }
                },
            };
            let Some(want) = want.filter(|w| *w != setting.now) else {
                continue;
            };
            if !setting.has(&want) {
                return self.over(End::Failed(format!(
                    "{name} has no {step} called {want} here. Pick another one."
                )));
            }
            if let Some((method, p)) = about.change(&session, setting, &want) {
                return self.request(Waits::Set(step, want), method, p);
            }
        }
        if self.cfg.prompt.is_none() {
            // Its commands come right after the session.
            self.due = Some(Instant::now() + Duration::from_millis(1500));
            return;
        }
        if self.cfg.mode != ChatMode::Plan && self.about.is_unasked() {
            self.events.push_back(Event::Note(format!(
                "{name} is set to a mode in which it doesn't ask before it acts, and has no other."
            )));
        }
        if !self.cfg.media.is_empty() && !self.about.images {
            return self.over(End::Failed(format!(
                "{name} takes no pictures. Nothing was sent."
            )));
        }
        let (mode, model) = (&self.about.mode.now, &self.about.model.now);
        let init = json!({"type": "system", "subtype": "init", "session_id": session,
            "agent": self.cfg.agent, "version": self.about.version, "model": model,
            "permissionMode": mode});
        self.keep(init);
        self.prompted = true;
        if self.replay.iter().any(|(_, m)| m == "session/prompt") {
            self.request(Waits::Prompt, "session/prompt", Value::Null);
            if self.cancelled {
                self.stopping = true;
                self.signal_at = Some(Instant::now() + self.cfg.stop_grace);
            } else if self.stop_later {
                self.ask_stop();
            }
            return;
        }
        let told = self.cfg.resume.is_some() || self.about.system_prompt;
        let id = self.next_id;
        self.next_id += 1;
        self.waits.insert(id, Waits::Prompt);
        let line = self.prompt(id, &session, told);
        if let Some(f) = &self.cfg.on_send {
            let short = json!({"id": id, "method": "session/prompt", "told": told,
                "params": {"sessionId": session}});
            (f.0)(&short.to_string());
        }
        self.write(line.to_string());
    }

    fn ask_stop(&mut self) {
        // What it did on the box before is still to be read.
        if !self.prompted && self.replay.iter().any(|(_, m)| m == "session/prompt") {
            self.stop_later = true;
            return;
        }
        if std::mem::replace(&mut self.stopping, true) {
            return;
        }
        self.signal_at = Some(Instant::now() + self.cfg.stop_grace);
        self.settle_all();
        match &self.session {
            Some(s) if self.prompted && !self.done => {
                let p = json!({"sessionId": s});
                self.send(&json!({"jsonrpc": "2.0", "method": "session/cancel", "params": p}));
            }
            _ => self.over(End::Stopped),
        }
    }

    /// Every question that is open is answered with "cancelled".
    fn settle_all(&mut self) {
        for o in std::mem::take(&mut self.open) {
            self.dismiss(&o.rpc);
            self.events.push_back(Event::Settled(o.id));
        }
    }

    fn dismiss(&mut self, rpc: &Value) {
        // It was marked when the question came.
        self.asked.remove(&rpc.to_string());
        self.respond(rpc, Ok(json!({"outcome": {"outcome": "cancelled"}})));
    }

    fn answer(&mut self, id: &str, choice: Option<String>) {
        let Some(at) = self.open.iter().position(|o| o.id == id) else {
            return;
        };
        let o = self.open.remove(at);
        // Only what the agent offered.
        match choice.filter(|c| o.choices.contains(c)) {
            Some(c) => {
                self.asked.remove(&o.rpc.to_string());
                let r = json!({"outcome": {"outcome": "selected", "optionId": c}});
                self.respond(&o.rpc, Ok(r));
            }
            None => self.dismiss(&o.rpc),
        }
    }

    // ---- from the agent ----

    fn keep(&mut self, mut e: Value) {
        self.n += 1;
        e["n"] = json!(self.n);
        self.events.push_back(Event::Keep(e));
    }

    /// The text so far is a message of its own.
    fn flush(&mut self) {
        let text = clean::prose(&std::mem::take(&mut self.text));
        if !text.trim().is_empty() {
            self.keep(
                json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
                {"type": "text", "text": text}]}}),
            );
        }
    }

    fn say(&mut self, u: &Value) {
        // What a helper says isn't part of the conversation.
        let helper = u["_meta"].as_object().into_iter().flatten();
        if helper.into_iter().any(|(k, _)| k.contains("child-session")) {
            return;
        }
        let id = u["messageId"].as_str().map(str::to_string);
        if id.is_some() && id != self.message {
            self.flush();
            self.message = id;
        }
        let Some(t) = u.pointer("/content/text").and_then(Value::as_str) else {
            return;
        };
        if self.text.is_empty() {
            self.doing(json!({"type": "text"}));
        }
        if self.text.len() < MAX_TEXT {
            self.text.push_str(t);
            self.events.push_back(Event::Text(clean::prose(t)));
        }
    }

    fn doing(&mut self, block: Value) {
        self.events
            .push_back(Event::Doing(json!({"type": "stream_event",
            "parent_tool_use_id": null,
            "event": {"type": "content_block_start", "content_block": block}})));
    }

    /// The tool call `v` is about, with what `v` says taken in.
    fn tool(&mut self, session: &str, v: &Value) -> Option<usize> {
        let id = v["toolCallId"].as_str().filter(|i| i.len() <= 1000)?;
        // Ids are only good within their session.
        let key = format!("{session}\n{id}");
        let begins = v["sessionUpdate"] == "tool_call";
        let at = match self.tools.iter().rposition(|(k, _)| *k == key) {
            // A new call with an old id: some count from one in every turn.
            Some(at) if begins && self.tools[at].1.ended && self.tools[at].1.begun => None,
            at => at,
        };
        let at = at.unwrap_or_else(|| {
            if self.tools.len() >= MAX_TOOLS {
                self.tools.remove(0);
            }
            self.n += 1;
            let mut tool = Tool::default();
            tool.id = format!("{}-{}", self.cfg.tag, self.n);
            self.tools.push((key, tool));
            self.tools.len() - 1
        });
        self.tools[at].1.begun |= begins;
        self.tools[at].1.see(v);
        Some(at)
    }

    /// Hand out what is new about a tool call.
    fn show(&mut self, at: usize, now: bool) {
        if let Some(e) = self.tools[at].1.show(now) {
            self.flush();
            self.keep(e);
        }
        if let Some(e) = self.tools[at].1.end() {
            self.keep(e);
        }
    }

    fn update(&mut self, session: &str, u: &Value) {
        let ours = self.session.as_deref() == Some(session);
        let kind = u["sessionUpdate"].as_str().unwrap_or_default();
        match kind {
            "available_commands_update" if ours => {
                self.about.commands(&u["availableCommands"]);
                return;
            }
            "current_mode_update" if ours => {
                if let Some(m) = u["currentModeId"].as_str() {
                    self.about.mode.now = m.into();
                }
                return;
            }
            "config_option_update" if ours => {
                self.about.options(&u["configOptions"]);
                return;
            }
            "usage_update" if ours => {
                self.about.tokens |= u["used"].is_number();
                if u["cost"]["currency"] == "USD"
                    && let Some(c) = u["cost"]["amount"].as_f64()
                    && c.is_finite()
                    && c >= 0.0
                {
                    self.about.cost = true;
                    self.cost = Some(c);
                }
                if u["used"].is_u64() {
                    self.context = json!({"used": u["used"], "size": u["size"].as_u64()});
                }
                return;
            }
            _ => {}
        }
        // Before the prompt it can only be the past, told again.
        if !self.prompted || self.done {
            return;
        }
        match kind {
            "agent_message_chunk" if ours => self.say(u),
            "agent_message" if ours => {
                // The whole message: it replaces what came of it in parts.
                let same = u["messageId"].is_string()
                    && u["messageId"].as_str() == self.message.as_deref();
                if same {
                    self.text.clear();
                } else {
                    self.flush();
                }
                self.message = u["messageId"].as_str().map(str::to_string);
                let all = u["content"].as_array().into_iter().flatten();
                let all: String = all.filter_map(|c| c["text"].as_str()).collect();
                self.text = all;
                self.flush();
            }
            "agent_thought_chunk" | "agent_thought" if ours => {
                self.doing(json!({"type": "thinking"}));
            }
            "tool_call" | "tool_call_update" => {
                if let Some(at) = self.tool(session, u) {
                    let t = &self.tools[at].1;
                    let name = t.name();
                    let new = kind == "tool_call" && !t.is_over();
                    self.show(at, false);
                    if new && self.tools[at].1.name() == name {
                        self.doing(json!({"type": "tool_use", "name": name}));
                    }
                }
            }
            "tool_call_content_chunk" => {
                if let Some(at) = self.tool(session, &json!({"toolCallId": u["toolCallId"]})) {
                    self.tools[at].1.chunk(&u["content"]);
                }
            }
            "plan" if ours => self.plan(&u["entries"]),
            "plan_update" if ours => self.plan(&u["plan"]["entries"]),
            "state_update" if ours => self.state(u),
            _ => {}
        }
    }

    fn plan(&mut self, entries: &Value) {
        if *entries == self.last_plan {
            return;
        }
        self.last_plan = entries.clone();
        self.plans += 1;
        // Ids are for a whole chat.
        self.n += 1;
        if let Some(both) = tools::plan(entries, &format!("{}-{}", self.cfg.tag, self.n)) {
            self.flush();
            both.into_iter().for_each(|e| self.keep(e));
        }
    }

    /// Version 2: what the session as a whole does.
    fn state(&mut self, u: &Value) {
        match u["state"].as_str() {
            Some("running" | "requires_action") => self.running = true,
            Some("idle") => {
                let why = u["stopReason"].as_str();
                let accepted = !self.waits.values().any(|w| *w == Waits::Prompt);
                if why.is_none() && !self.running && !accepted {
                    // How it was before our message.
                    return;
                }
                let e = &u["error"];
                match why {
                    Some("error") => {
                        let end = self.refused(e);
                        self.over(end);
                    }
                    w => self.stop_reason(w),
                }
            }
            _ => {}
        }
    }

    fn stop_reason(&mut self, why: Option<&str>) {
        let name = &self.cfg.name;
        let end = match why {
            Some("cancelled") => End::Stopped,
            Some("max_tokens") => {
                End::Failed(format!("{name} reached its limit of text for one answer."))
            }
            Some("max_turn_requests") => {
                End::Failed(format!("{name} reached its limit of steps for one answer."))
            }
            Some("refusal") => End::Failed(format!("{name} declined to answer this.")),
            _ => End::Done,
        };
        self.over(end);
    }

    /// What an error of the agent's means for the answer.
    fn refused(&mut self, e: &Value) -> End {
        let code = e["code"].as_i64().unwrap_or_default();
        if self.stopping || code == CANCELLED {
            return End::Stopped;
        }
        let name = &self.cfg.name;
        if code == AUTH_REQUIRED {
            self.outcome.sign_in = true;
            return End::Failed(format!(
                "{name} isn't signed in. Open it in a terminal and sign in there."
            ));
        }
        let said = clean::line(e["message"].as_str().unwrap_or_default(), 600);
        let more = match &e["data"] {
            Value::String(s) => clean::line(s, 600),
            d => ["details", "message", "error"]
                .iter()
                .find_map(|k| d[*k].as_str())
                .map(|s| clean::line(s, 600))
                .unwrap_or_default(),
        };
        End::Failed(match (said.as_str(), more.as_str()) {
            ("", "") => format!("{name} reported an error without saying which."),
            (a, "") => format!("{name}: {a}"),
            ("", b) => format!("{name}: {b}"),
            (a, b) if a.contains(b) => format!("{name}: {a}"),
            (a, b) => format!("{name}: {a} ({b})"),
        })
    }

    /// The answer has ended, whatever still comes.
    fn over(&mut self, end: End) {
        if self.done {
            return;
        }
        let end = match end {
            End::Failed(_) if self.stopping => End::Stopped,
            e => e,
        };
        if self.prompted {
            for at in 0..self.tools.len() {
                self.show(at, true);
            }
            self.flush();
        }
        self.settle_all();
        self.done = true;
        self.due = None;
        if self.prompted {
            let (bad, why, said) = match &end {
                End::Done | End::None => (false, Value::Null, ""),
                End::Stopped => (true, json!("aborted_streaming"), ""),
                End::Failed(e) => (true, json!("error"), e.as_str()),
            };
            let mut e = json!({"type": "result", "is_error": bad, "terminal_reason": why,
                "subtype": if bad { "error_during_execution" } else { "success" },
                "result": said, "session_id": self.session, "num_turns": 1});
            if let Some(c) = self.cost {
                e["total_cost_usd"] = json!(c);
            }
            if !self.context.is_null() {
                e["context"] = self.context.clone();
            }
            self.keep(e);
        }
        self.outcome.end = end;
        self.signal_at = Some(Instant::now() + self.cfg.end_grace);
        // It ends when its stdin closes. A link has to be told: without it,
        // this is one of us being killed, and the agent goes on.
        if self.cfg.remote.as_ref().is_some_and(|r| r.link.is_some()) {
            self.write(char::from(mellifer_keep::link::TALK_END).to_string());
        }
        self.out = None;
    }

    fn on_answer(&mut self, v: &Value) {
        let Some(waits) = v["id"].as_i64().and_then(|i| self.waits.remove(&i)) else {
            return;
        };
        if self.done {
            return;
        }
        self.due = None;
        let (r, e) = (&v["result"], &v["error"]);
        if !e.is_null() {
            return self.on_refusal(waits, e);
        }
        match waits {
            Waits::Hello => {
                self.about.hello(r);
                match self.about.protocol {
                    _ if self.stopping => self.over(End::Stopped),
                    1 | 2 => self.begin(),
                    other => self.over(End::Failed(format!(
                        "{} speaks version {other} of its protocol, which Mellifer doesn't know yet.",
                        self.cfg.name
                    ))),
                }
            }
            Waits::New | Waits::Load | Waits::Resume => {
                let new = waits == Waits::New;
                if new {
                    let id = r["sessionId"].as_str();
                    let id = id.filter(|i| !i.is_empty() && i.len() <= 1000);
                    let Some(id) = id else {
                        return self.over(End::Failed(format!(
                            "{} started no session.",
                            self.cfg.name
                        )));
                    };
                    self.session = Some(id.into());
                }
                self.about.session(r);
                if self.stopping {
                    return self.over(End::Stopped);
                }
                let id = self.session.clone().unwrap_or_default();
                self.events.push_back(Event::Session { id, new });
                self.steps = ["model", "effort", "mode"].into();
                self.go_on();
            }
            Waits::Set(what, to) => {
                self.about.options(&r["configOptions"]);
                let s = match what {
                    "model" => &mut self.about.model,
                    "effort" => &mut self.about.effort,
                    _ => &mut self.about.mode,
                };
                if !r["configOptions"].is_array() {
                    s.now = to.clone();
                }
                let is = s.now == to;
                if self.stopping {
                    return self.over(End::Stopped);
                }
                // It said yes and did something else.
                if what == "mode" && !is && self.cfg.mode == ChatMode::Plan {
                    return self.over(End::Failed(format!(
                        "{} didn't change to the mode that only reads. Nothing was sent.",
                        self.cfg.name
                    )));
                }
                self.go_on();
            }
            Waits::Prompt if self.about.protocol >= 2 => {
                // Only that it has the message.
                self.running = true;
            }
            Waits::Prompt => self.stop_reason(r["stopReason"].as_str()),
        }
    }

    fn on_refusal(&mut self, waits: Waits, e: &Value) {
        let code = e["code"].as_i64().unwrap_or_default();
        if waits == Waits::Hello && code == WRONG_VERSION {
            let all = e.pointer("/data/supported").and_then(Value::as_array);
            if all.is_some_and(|a| a.iter().any(|v| *v == 2)) {
                return self.hello(2);
            }
        }
        if matches!(waits, Waits::Load | Waits::Resume) && code != AUTH_REQUIRED && !self.stopping {
            self.outcome.gone = true;
        }
        let end = self.refused(e);
        if let Waits::Set(what, to) = waits
            && self.cfg.mode != ChatMode::Plan
            && what == "mode"
        {
            // It stays in the one the user gave it.
            self.about.mode.now = String::new();
            let name = &self.cfg.name;
            self.events.push_back(Event::Note(format!(
                "{name} didn't change to its mode {to}. It runs as it is set, and may not ask \
                 before it acts."
            )));
            return self.go_on();
        }
        self.over(end);
    }

    fn on_request(&mut self, id: &Value, method: &str, p: &Value) {
        if method != "session/request_permission" {
            let e = json!({"code": NOT_FOUND, "message": format!("{method} is not offered")});
            return self.respond(id, Err(e));
        }
        let known = !self.asked.insert(id.to_string());
        let session = p["sessionId"].as_str().unwrap_or_default().to_string();
        let subject = &p["subject"];
        let call = if p["toolCall"].is_object() {
            &p["toolCall"]
        } else {
            &subject["toolCall"]
        };
        let at = self.tool(&session, call);
        // The same when it was answered in an earlier run.
        if let Some(at) = at.filter(|_| self.prompted && !self.done) {
            self.show(at, true);
        }
        self.questions += 1;
        let n = format!("{}-{}", self.cfg.tag, self.questions);
        // Asked twice under one id, it has one answer.
        if known {
            return;
        }
        if self.stopping || self.done || !self.prompted {
            return self.dismiss(id);
        }
        self.flush();
        let empty = Tool::default();
        let tool = at.map_or(&empty, |at| &self.tools[at].1);
        let ask = tools::ask(n.clone(), self.cfg.agent, tool, p);
        self.open.push(Open {
            id: n,
            rpc: id.clone(),
            choices: ask.question.choices.iter().map(|c| c.id.clone()).collect(),
        });
        self.events.push_back(Event::Ask(Box::new(ask)));
    }

    fn on_line(&mut self, line: String) {
        if let Some((r, st)) = &self.remote {
            let mut st = st.lock().unwrap_or_else(|p| p.into_inner());
            if st.proc.is_none()
                && let Some(p) = parse_pid_line(&line)
            {
                st.proc = Some(p);
                return;
            }
            if r.link.is_some()
                && line.contains(LINK_EVENT)
                && let Ok(v) = serde_json::from_str::<Value>(&line)
                && v["type"] == LINK_EVENT
            {
                self.away = v["state"] == "lost";
                if self.due.is_some() {
                    self.due = Some(Instant::now() + self.cfg.patience);
                }
                self.events.push_back(Event::Link(v));
                return;
            }
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            self.last_words = clean::line(&line, 300);
            return;
        };
        let id = &v["id"];
        match v["method"].as_str() {
            Some(m) if id.is_string() || id.is_number() => {
                self.on_request(&id.clone(), m, &v["params"]);
            }
            Some("session/update") => {
                let p = &v["params"];
                let session = p["sessionId"].as_str().unwrap_or_default().to_string();
                self.update(&session, &p["update"]);
            }
            Some("$/cancel_request") => {
                let rpc = &v["params"]["id"];
                let rpc = if rpc.is_null() {
                    &v["params"]["requestId"]
                } else {
                    rpc
                };
                if let Some(at) = self.open.iter().position(|o| o.rpc == *rpc) {
                    let o = self.open.remove(at);
                    self.dismiss(&o.rpc);
                    self.events.push_back(Event::Settled(o.id));
                }
            }
            Some(_) => {}
            None => self.on_answer(&v),
        }
    }

    /// The next event, or `None` when the agent has ended.
    pub async fn next(&mut self) -> Result<Option<Event>> {
        loop {
            if let Some(e) = self.events.pop_front() {
                return Ok(Some(e));
            }
            let (signal, due) = (self.signal_at, self.due.filter(|_| !self.away));
            tokio::select! {
                line = self.lines.next() => match line? {
                    Some(l) => self.on_line(l),
                    None => {
                        if !self.done {
                            self.closed().await;
                            continue;
                        }
                        return Ok(None);
                    }
                },
                Some(say) = self.rx.recv() => match say {
                    Say::Stop => self.ask_stop(),
                    Say::Answer(id, choice) => self.answer(&id, choice),
                },
                () = until(signal), if signal.is_some() => self.signal(),
                () = until(due), if due.is_some() => {
                    self.due = None;
                    let name = &self.cfg.name;
                    let end = match self.waits.is_empty() {
                        // It was only asked what it can do.
                        true => End::Done,
                        false => End::Failed(match self.last_words.as_str() {
                            "" => format!("{name} doesn't answer. Is this the right command for it?"),
                            w => format!(
                                "{name} doesn't answer the way it should. It said: {w}"),
                        }),
                    };
                    self.over(end);
                }
            }
        }
    }

    /// It is still there though it should have ended.
    fn signal(&mut self) {
        self.signals += 1;
        self.handle().stop_group();
        self.signal_at = Some(Instant::now() + self.cfg.stop_grace);
        if self.signals > 3 {
            // It was asked, and interrupted three times.
            let _ = self.child.start_kill();
            self.signal_at = None;
        }
    }

    /// Its output ended in the middle of the answer.
    async fn closed(&mut self) {
        let said = match self.stderr.take() {
            Some(h) => {
                let wait = tokio::time::timeout(Duration::from_secs(2), h).await;
                wait.ok()
                    .and_then(std::result::Result::ok)
                    .unwrap_or_default()
            }
            None => String::new(),
        };
        let said = clean::prose(&said);
        let last = said.lines().map(str::trim).rfind(|l| !l.is_empty());
        let last = last.map(|l| clean::exact(l, 400));
        let last = last.or(Some(self.last_words.clone()).filter(|w| !w.is_empty()));
        let name = &self.cfg.name;
        let missing = last.as_deref().is_some_and(|l| {
            l.contains("not found") && self.remote.is_some() && self.about.protocol == 0
        });
        self.over(End::Failed(match last {
            _ if missing => format!("{name} isn't installed on this box."),
            Some(l) => format!("{name} stopped in the middle: {l}"),
            None => format!("{name} stopped in the middle, without a word."),
        }));
    }

    /// Take in the rest and wait for the agent to end.
    pub async fn wait(mut self) -> Result<Outcome> {
        while self.next().await?.is_some() {}
        let grace = self.cfg.end_grace;
        while tokio::time::timeout(grace, self.child.wait())
            .await
            .is_err()
        {
            self.signal();
            if self.signals > 4 {
                break;
            }
        }
        self.outcome.session = self.session.take();
        self.outcome.about = std::mem::take(&mut self.about);
        Ok(self.outcome)
    }
}

async fn until(at: Option<Instant>) {
    tokio::time::sleep_until(at.unwrap_or_else(Instant::now)).await;
}
