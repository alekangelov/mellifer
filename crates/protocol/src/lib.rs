//! JSON-RPC 2.0 types shared by the app, the daemon and the CLI.
//!
//! One JSON object per line over the Unix socket `~/.mellifer/d.sock`.
//! `MELLIFER_HOME` overrides `~/.mellifer` (tests use it).

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use mellifer_sys::UnixStream;

pub mod files;
pub mod homes;

pub use mellifer_core::activity::{Activity, Doing, Helper};
pub use mellifer_core::connect::{Step, Trouble};
pub use mellifer_core::{
    self as core, Agent, BoxCheck, BoxHost, ChatEnd, CheckIn, Crew, Goal, Id, Project, Run,
    RunMode, Session, SessionKind, SessionState, session::ChatOptions,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod agents;

pub mod library;

pub mod phone;

pub mod copies;
pub mod reach;

pub mod review;

pub mod ship;

pub mod service;
pub mod start;

pub use service::{BEGAN, FOLDER, GO_ON, KeptDb, RESTORED, lock_service, service_holds};

pub const VERSION: &str = mellifer_sys::product::VERSION;

// ---- paths ----

/// `$MELLIFER_HOME`, else `~/.mellifer`.
pub fn home_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("MELLIFER_HOME") {
        return PathBuf::from(h);
    }
    if let Some(h) = test_home() {
        return h.clone();
    }
    mellifer_sys::user_home()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(mellifer_sys::product::data_folder())
}

/// A folder of its own for a test that was given none: tests once overwrote the
/// open tabs of the person at this computer. Cargo runs tests, and nothing
/// else, as `name-0123456789abcdef` from a folder `deps` or `out`.
fn test_home() -> Option<&'static PathBuf> {
    static HOME: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    let find = || {
        let exe = std::env::current_exe().ok()?;
        let of = exe.parent()?.file_name()?;
        let (_, hash) = exe.file_stem()?.to_str()?.rsplit_once('-')?;
        let hash = hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit());
        let test = hash && (of == "deps" || of == "out");
        test.then(|| std::env::temp_dir().join(format!("mellifer-test-{}", std::process::id())))
    };
    HOME.get_or_init(find).as_ref()
}

pub fn socket_path() -> PathBuf {
    home_dir().join("d.sock")
}

pub fn db_path() -> PathBuf {
    home_dir().join("mellifer.db")
}

pub fn log_path() -> PathBuf {
    home_dir().join("melliferd.log")
}

// ---- wire format ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
/// The request was understood but failed (not found, bad state...).
pub const APP_ERROR: i64 = -32000;

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl Response {
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Value, error: RpcError) -> Self {
        Self {
            jsonrpc: "2.0".into(),
            id,
            result: None,
            error: Some(error),
        }
    }
}

/// A [`Response`] read straight into what was asked for, without a tree of
/// all its values in between.
#[derive(Deserialize)]
#[serde(bound(deserialize = "R: DeserializeOwned"))]
struct Answer<R> {
    #[serde(default)]
    result: Option<R>,
    #[serde(default)]
    error: Option<RpcError>,
}

// ---- methods ----

pub mod method {
    pub const PING: &str = "ping";
    pub const CREW_ADD: &str = "crew.add";
    pub const CREW_LIST: &str = "crew.list";
    pub const CREW_UPDATE: &str = "crew.update";
    pub const GOAL_CREATE: &str = "goal.create";
    pub const GOAL_BUDGET: &str = "goal.budget";
    pub const STATUS: &str = "status";
    pub const PAUSE: &str = "pause";
    pub const RESUME: &str = "resume";
    pub const RUN_STOP: &str = "run.stop";
    pub const RUN_EVENTS: &str = "run.events";
    pub const CHAT_LIST: &str = "chat.list";
    pub const CHAT_SEND: &str = "chat.send";
    pub const PROJECT_ADD: &str = "project.add";
    pub const PROJECT_REMOVE: &str = "project.remove";
    pub const SESSION_CREATE: &str = "session.create";
    pub const SESSION_SEND: &str = "session.send";
    pub const SESSION_STOP: &str = "session.stop";
    /// To a box or back, with the folder's work.
    pub const SESSION_MOVE: &str = "session.move";
    /// Take a message back before the agent got to it.
    pub const SESSION_UNQUEUE: &str = "session.unqueue";
    /// Change the agent, model, effort or mode from the next message on.
    pub const SESSION_UPDATE: &str = "session.update";
    /// The models and commands an agent offers in a project.
    pub const AGENT_OPTIONS: &str = "agent.options";
    /// The files in a project, for mentioning them.
    pub const PROJECT_FILES: &str = "project.files";
    /// The files of a project on a box and what changed in them.
    pub const PROJECT_CHANGES: &str = "project.changes";
    /// A file of a project on a box: read, save, what changed in it.
    pub const FILE_READ: &str = "file.read";
    pub const FILE_SAVE: &str = "file.save";
    pub const FILE_DIFF: &str = "file.diff";
    /// Start sending a file to a box, or bringing one here.
    pub const FILE_SEND: &str = "file.send";
    pub const FILE_FETCH: &str = "file.fetch";
    /// How that goes; answers when something changed.
    pub const FILE_TRANSFER: &str = "file.transfer";
    pub const FILE_CANCEL: &str = "file.cancel";
    pub const SESSION_RENAME: &str = "session.rename";
    pub const SESSION_REMOVE: &str = "session.remove";
    pub const SESSION_EVENTS: &str = "session.events";
    /// The user has looked at how the chat's last answer ended.
    pub const SESSION_SEEN: &str = "session.seen";
    /// What ended while the user was away.
    pub const AWAY: &str = "away";
    /// Whether phones can reach this computer, and which ones.
    pub const PHONE: &str = "phone.status";
    pub const PHONE_ON: &str = "phone.on";
    pub const PHONE_OFF: &str = "phone.off";
    /// A new one-time code.
    pub const PHONE_PAIR: &str = "phone.pair";
    pub const PHONE_REMOVE: &str = "phone.remove";
    /// Stop the service. With `go_on`, who is at work goes on when it starts
    /// again: that is for an update.
    pub const SHUTDOWN: &str = "daemon.shutdown";
    /// What a stop of the service would cut off.
    pub const BUSY: &str = "daemon.busy";
    /// Databases that updating and going back put aside, as `KeptDb`s.
    pub const KEPT: &str = "daemon.kept";
    /// Delete one of them, by its name. The others.
    pub const KEPT_DROP: &str = "daemon.kept_drop";
    pub const BOX_ADD: &str = "box.add";
    pub const BOX_LIST: &str = "box.list";
    pub const BOX_REMOVE: &str = "box.remove";
    pub const BOX_CHECK: &str = "box.check";
    /// The hosts in the user's ssh config: names and addresses only.
    pub const BOX_HOSTS: &str = "box.hosts";
    /// Check a box step by step, and add it once ssh works.
    pub const BOX_CONNECT: &str = "box.connect";
    /// How that goes; answers when something changed.
    pub const BOX_CONNECTING: &str = "box.connecting";
    /// Add the host key the user was shown to their known_hosts.
    pub const BOX_TRUST: &str = "box.trust";
    /// Look at a box again: load, memory, disk.
    pub const BOX_FACTS: &str = "box.facts";
    pub const BOX_FORWARD: &str = "box.forward";
    pub const BOX_UNFORWARD: &str = "box.unforward";
    pub const BOX_FORWARDS: &str = "box.forwards";
    pub const BOX_AUTO_PORTS: &str = "box.auto_ports";
    pub const BOX_PRICES: &str = "box.prices";
    pub const BOX_RENT: &str = "box.rent";
    pub const BOX_RELEASE: &str = "box.release";
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ShutdownParams {
    #[serde(default)]
    pub go_on: bool,
}

/// What `daemon.busy` returns. What runs on boxes goes on there and doesn't
/// count.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Busy {
    /// Chats that answer on this computer.
    pub chats: u32,
    /// Tasks of crews at work, wherever they run.
    pub tasks: u32,
    /// Merges, moves, copies to and from boxes, checks, rents.
    pub other: u32,
}

impl Busy {
    pub fn quiet(&self) -> bool {
        *self == Busy::default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PingResult {
    pub version: String,
    pub pid: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CrewAddParams {
    pub name: String,
    pub repo: PathBuf,
    #[serde(default)]
    pub test_cmd: Option<String>,
    #[serde(default)]
    pub checkin_minutes: Option<u32>,
    #[serde(default)]
    pub max_parallel: Option<u32>,
    #[serde(default)]
    pub default_budget_usd: Option<f64>,
    #[serde(default)]
    pub model: Option<String>,
    /// Agent for the crew's workers; `None` means claude.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<Agent>,
    /// Boxes the crew may place workers on (names from `box.list`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boxes: Option<Vec<String>>,
    /// `local` (default), `box` or `overflow`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_mode: Option<RunMode>,
}

/// Change a crew. `None` keeps a field; `Some("")` clears `test_cmd`/`model`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CrewUpdateParams {
    pub name: String,
    #[serde(default)]
    pub test_cmd: Option<String>,
    #[serde(default)]
    pub checkin_minutes: Option<u32>,
    #[serde(default)]
    pub max_parallel: Option<u32>,
    #[serde(default)]
    pub default_budget_usd: Option<f64>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<Agent>,
    /// Replace the crew's boxes (`Some(vec![])` clears them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boxes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_mode: Option<RunMode>,
}

/// What `crew.add`, `crew.list` and `crew.update` return: the crew's fields
/// plus `agent` on the same object, so a client that reads it as a plain
/// [`Crew`] still works.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CrewInfo {
    #[serde(flatten)]
    pub crew: Crew,
    /// Agent for the crew's worker runs. Missing means claude.
    #[serde(default)]
    pub agent: Agent,
    /// Boxes the crew may place workers on. Missing means none.
    #[serde(default)]
    pub boxes: Vec<String>,
    /// Where workers run. Missing means `local` (this Mac).
    #[serde(default)]
    pub run_mode: RunMode,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct GoalCreateParams {
    /// Crew name.
    pub crew: String,
    pub text: String,
    #[serde(default)]
    pub done_when: Option<String>,
    #[serde(default)]
    pub budget_usd: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GoalBudgetParams {
    pub goal_id: Id,
    pub usd: f64,
}

/// Which goals `pause`/`resume` act on: one goal, one crew's open goals, or all.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TargetParams {
    #[serde(default)]
    pub goal_id: Option<Id>,
    #[serde(default)]
    pub crew: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunParams {
    pub run_id: Id,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunEventsParams {
    pub run_id: Id,
    #[serde(default)]
    pub after_seq: i64,
    #[serde(default = "default_limit")]
    pub limit: u32,
}

fn default_limit() -> u32 {
    500
}

/// Add a folder as a project.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ProjectAddParams {
    /// On a box, `~` is the box user's home.
    pub path: String,
    /// The box the folder is on; `None` for this computer.
    #[serde(default, rename = "box", skip_serializing_if = "Option::is_none")]
    pub box_name: Option<String>,
}

/// `project.remove`, `session.stop` and `session.remove`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IdParams {
    pub id: Id,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionCreateParams {
    pub project_id: Id,
    pub kind: SessionKind,
    /// The first message of a chat, sent right away.
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub attachments: Vec<String>,
    #[serde(default)]
    pub options: ChatOptions,
    /// The chat gets its own copy of the project to work in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<copies::NewCopy>,
    /// A terminal opens where this chat works, which can be its own copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beside: Option<Id>,
}

/// What the user sends: text, and files on this computer that go with it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ChatMessage {
    pub text: String,
    /// Absolute paths. Images and PDFs are shown to the agent, text files
    /// are quoted in the message. A file that was sent to the project's box
    /// ([`files::on_box`]) is named there.
    #[serde(default)]
    pub attachments: Vec<String>,
}

impl From<&str> for ChatMessage {
    fn from(text: &str) -> Self {
        Self {
            text: text.into(),
            attachments: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionSendParams {
    pub id: Id,
    #[serde(flatten)]
    pub message: ChatMessage,
    /// Stop the answer being written and take this message first.
    #[serde(default)]
    pub now: bool,
}

/// A message waiting for the answer before it. `session.stop` returns the
/// ones it dropped.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Waiting {
    pub n: u64,
    #[serde(flatten)]
    pub message: ChatMessage,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionUnqueueParams {
    pub id: Id,
    /// [`Waiting::n`]
    pub n: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionUpdateParams {
    pub id: Id,
    /// Another agent takes the chat over and is given the conversation.
    pub kind: SessionKind,
    #[serde(default)]
    pub options: ChatOptions,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentOptionsParams {
    pub project_id: Id,
    pub kind: SessionKind,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AgentOptions {
    pub models: Vec<ModelInfo>,
    pub commands: Vec<CommandInfo>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ModelInfo {
    /// What goes in [`ChatOptions::model`]; empty for the agent's default.
    pub id: String,
    pub name: String,
    pub about: String,
    /// Lowest first.
    pub efforts: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CommandInfo {
    /// As typed: `/review` for claude, `$review` for codex.
    pub name: String,
    pub about: String,
}

/// `session.rename`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionTextParams {
    pub id: Id,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionEventsParams {
    pub id: Id,
    #[serde(default)]
    pub after_seq: i64,
    #[serde(default = "default_limit")]
    pub limit: u32,
}

/// What `session.events` returns: the stored events, and the answer being
/// written after them, from one moment.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SessionFeed {
    pub events: Vec<EventView>,
    /// The part of the answer that has arrived so far.
    #[serde(default)]
    pub partial: String,
    /// The agent is answering.
    #[serde(default)]
    pub working: bool,
    /// Sent, and waiting for this answer to end.
    #[serde(default)]
    pub waiting: Vec<Waiting>,
    /// The connection to the box is gone; the agent works on there.
    #[serde(default)]
    pub away: bool,
    /// Still here: the box hasn't been reached with this message yet. It goes
    /// out by itself.
    #[serde(default)]
    pub unsent: bool,
    /// On its way to this box, or to "this computer".
    #[serde(default)]
    pub moving: Option<String>,
    /// The plan's usage limit is used up; the chat goes on by itself then.
    #[serde(default)]
    pub resumes_at: Option<i64>,
    /// What the agent does while it answers.
    #[serde(default)]
    pub activity: Activity,
    /// What the agent left running after an answer, as commands. It goes on
    /// until `session.stop`.
    #[serde(default)]
    pub left: Vec<String>,
}

/// What a chat or run is doing, in [`StatusInfo`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Now {
    #[serde(default)]
    pub activity: Activity,
    /// The connection to its box is gone; it works on there.
    #[serde(default)]
    pub away: bool,
    /// See [`SessionFeed::unsent`].
    #[serde(default)]
    pub unsent: bool,
    /// On its way to this box, or to "this computer".
    #[serde(default)]
    pub moving: Option<String>,
    /// Waiting for the usage limit until then.
    #[serde(default)]
    pub resumes_at: Option<i64>,
}

/// `session.seen`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionSeenParams {
    pub id: Id,
    /// The end that was on screen; a later one stays unread.
    pub end: Id,
}

/// `away`: from `since` up to `until`, in Unix seconds.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AwayParams {
    pub since: i64,
    #[serde(default)]
    pub until: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AwayView {
    /// Every answer that ended, oldest first.
    #[serde(default)]
    pub chats: Vec<ChatEnd>,
    #[serde(default)]
    pub goals: Vec<GoalNews>,
}

/// A goal that finished, failed or paused by itself.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GoalNews {
    pub crew: String,
    pub goal: Goal,
    /// What its runs that ended in that time cost.
    #[serde(default)]
    pub cost_usd: f64,
    /// The boxes those ran on.
    #[serde(default)]
    pub boxes: Vec<String>,
}

/// The `type` of the event that tells of a move, with its `text`.
pub const MOVED: &str = "mellifer_moved";

/// `session.move`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionMoveParams {
    pub id: Id,
    /// `None`: to this computer.
    #[serde(default, rename = "box")]
    pub box_name: Option<String>,
}

/// The `type` of the event that holds what the user wrote in a chat.
pub use mellifer_core::said::USER_MESSAGE;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectView {
    #[serde(flatten)]
    pub project: Project,
    /// Oldest first.
    pub sessions: Vec<Session>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EventView {
    pub seq: i64,
    pub at: i64,
    pub event: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChatListParams {
    pub crew: String,
    #[serde(default)]
    pub after_id: Id,
    #[serde(default = "default_limit")]
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChatSendParams {
    pub crew: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GoalView {
    pub goal: Goal,
    pub runs: Vec<Run>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CrewView {
    pub crew: Crew,
    /// Open goals and goals finished in the last day, newest first.
    pub goals: Vec<GoalView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusResult {
    pub version: String,
    pub pid: u32,
    pub hostname: String,
    pub crews: Vec<CrewView>,
    pub running: u32,
    pub queued: u32,
    /// Stopped or failed runs of open goals, and paused goals.
    pub needs_you: u32,
    pub today_usd: f64,
    /// True while a keep-awake assertion is held.
    pub keeping_awake: bool,
}

/// Health of a box as the app shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoxHealth {
    /// Never checked.
    Unknown,
    /// Reachable, with git and an agent: takes new work.
    Ok,
    /// Unreachable or missing tools: takes no new work.
    Failing,
}

/// A box with its latest check, its live runs and its port forwards.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoxView {
    pub name: String,
    pub destination: String,
    pub added_at: i64,
    pub health: BoxHealth,
    /// Round trip of the last check.
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub check: Option<BoxCheck>,
    /// Runs on this box right now.
    #[serde(default)]
    pub running: u32,
    #[serde(default)]
    pub forwards: Vec<ForwardView>,
    /// Whether ports that open on the box are forwarded here by themselves.
    #[serde(default)]
    pub auto_ports: bool,
    /// The Hetzner server id, for a box Mellifer rented.
    #[serde(default)]
    pub hetzner_id: Option<i64>,
    /// A rented box's setup: `renting`, `installing`, `ready` or `failed`.
    /// `None` for boxes added with `box.add`.
    #[serde(default)]
    pub provision: Option<String>,
}

impl BoxView {
    /// Set the rental fields.
    pub fn with_rental(mut self, hetzner_id: Option<i64>, provision: Option<String>) -> Self {
        self.hetzner_id = hetzner_id;
        self.provision = provision;
        self
    }

    pub fn with_auto_ports(mut self, on: bool) -> Self {
        self.auto_ports = on;
        self
    }

    pub fn from_host(b: BoxHost, running: u32, forwards: Vec<ForwardView>) -> Self {
        let health = match &b.check {
            None => BoxHealth::Unknown,
            // Crews ask for their own agent (`healthy_for`).
            Some(c) if c.healthy() || c.healthy_for(Agent::Codex) => BoxHealth::Ok,
            Some(_) => BoxHealth::Failing,
        };
        Self {
            latency_ms: b.check.as_ref().and_then(|c| c.latency_ms),
            name: b.name,
            destination: b.destination,
            added_at: b.added_at,
            health,
            check: b.check,
            running,
            forwards,
            auto_ports: false,
            hetzner_id: None,
            provision: None,
        }
    }
}

/// One server type in one location that `box.rent` can rent, with its price.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoxOffer {
    pub server_type: String,
    pub description: String,
    pub cores: f64,
    pub memory_gb: f64,
    pub disk_gb: f64,
    pub location: String,
    /// Hetzner's monthly list price without VAT, in euros.
    pub hetzner_net_eur: f64,
    /// What Hetzner bills the user's own account per month, VAT included.
    /// `box.rent` must be sent this exact figure as `confirm_price_eur`.
    pub price_eur: f64,
}

/// `box.rent`: rent a server on the user's own Hetzner account.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoxRentParams {
    pub name: String,
    pub server_type: String,
    pub location: String,
    /// The user's public key file (`*.pub`); only that file is read.
    pub pubkey_path: PathBuf,
    /// The `price_eur` the user was shown. Refused unless it equals the
    /// current quote, so a client can't rent without showing the price.
    pub confirm_price_eur: f64,
}

/// `box.release`: delete a rented box's Hetzner server. `confirm` must be true.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoxReleaseParams {
    pub name: String,
    #[serde(default)]
    pub confirm: bool,
}

/// A port on a box reachable at `127.0.0.1:<local_port>` on this Mac.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Forward {
    pub remote_port: u16,
    pub local_port: u16,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ForwardView {
    #[serde(rename = "box")]
    pub box_name: String,
    pub remote_port: u16,
    pub local_port: u16,
    /// Mellifer opened it because something started listening on the box, and
    /// closes it when that stops. Absent for forwards the user asked for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
    /// What listens on it, short: `vite`, `python -m http.server`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// That process on the box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// The project (or crew) on the box whose folder it runs in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Its address by name, `http://shop.localhost:1355/`. Absent when it has
    /// none (no project, or a database): then it is `localhost:<local_port>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl ForwardView {
    /// Where a browser finds it.
    pub fn address(&self) -> String {
        match &self.url {
            Some(u) => u.clone(),
            None => format!("http://localhost:{}/", self.local_port),
        }
    }

    /// The address as people write it: `shop.localhost:1355`.
    pub fn short_address(&self) -> String {
        let a = self.address();
        let a = a.strip_prefix("http://").unwrap_or(&a);
        a.trim_end_matches('/').to_string()
    }

    /// Whose it is and what it runs: `shop · vite`, else `port 3000 on hz1`.
    pub fn label(&self) -> String {
        match (&self.project, &self.command) {
            (Some(p), Some(c)) => format!("{p} · {c}"),
            (Some(p), None) => format!("{p} · port {}", self.remote_port),
            (None, Some(c)) => format!("{c} on {}", self.box_name),
            (None, None) => format!("port {} on {}", self.remote_port, self.box_name),
        }
    }
}

/// `box.auto_ports`: forward ports that open on a box by themselves, or not.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoxAutoPortsParams {
    pub name: String,
    pub on: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoxAddParams {
    pub name: String,
    /// What you'd type after `ssh`: an alias, `user@host` or `ssh://user@host:port`.
    pub destination: String,
}

/// `box.connect`: a check the app can follow. Adds the box when ssh works.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BoxConnectParams {
    /// Made from the destination when missing.
    #[serde(default)]
    pub name: Option<String>,
    pub destination: String,
}

/// `box.connecting`: waits until `rev` isn't `seen` any more.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BoxConnectingParams {
    pub name: String,
    #[serde(default)]
    pub seen: u64,
}

/// `box.trust`: the fingerprint has to be the one the last try showed.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BoxTrustParams {
    pub name: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Running,
    Ok,
    /// Works, but something is missing: not installed, not signed in.
    Todo,
    Failed,
    #[default]
    #[serde(other)]
    Waiting,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StepView {
    pub step: Step,
    #[serde(default)]
    pub state: StepState,
    /// How long it took.
    #[serde(default)]
    pub ms: Option<u64>,
    /// A version, or what is missing.
    #[serde(default)]
    pub note: Option<String>,
}

/// A connection check as it goes, or how it ended.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ConnectView {
    pub name: String,
    pub destination: String,
    /// Goes up with every change.
    #[serde(default)]
    pub rev: u64,
    #[serde(default)]
    pub steps: Vec<StepView>,
    #[serde(default)]
    pub done: bool,
    /// Why it stopped, if ssh didn't work.
    #[serde(default)]
    pub trouble: Option<Trouble>,
    /// What the box said, once it is done.
    #[serde(default)]
    pub check: Option<BoxCheck>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoxNameParams {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoxForwardParams {
    pub name: String,
    pub remote_port: u16,
    /// Defaults to `remote_port`. 0: where it already is, else a free one.
    #[serde(default)]
    pub local_port: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoxUnforwardParams {
    pub name: String,
    pub local_port: u16,
}

/// A crew's box settings, as in [`StatusInfo::crew_boxes`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct CrewBoxes {
    pub boxes: Vec<String>,
    pub run_mode: RunMode,
}

/// What `status` returns: [`StatusResult`] plus boxes, on the same object,
/// so a client that reads a plain `StatusResult` still works.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatusInfo {
    #[serde(flatten)]
    pub status: StatusResult,
    #[serde(default)]
    pub boxes: Vec<BoxView>,
    /// Run id → the box it runs (or ran) on. Runs not listed ran on this Mac.
    #[serde(default)]
    pub run_boxes: std::collections::BTreeMap<Id, String>,
    /// Crew id → its boxes and run mode.
    #[serde(default)]
    pub crew_boxes: std::collections::BTreeMap<Id, CrewBoxes>,
    /// Folders on this computer and on boxes, with their chats and terminals.
    #[serde(default)]
    pub projects: Vec<ProjectView>,
    /// How chats ended that nobody has looked at since.
    #[serde(default)]
    pub unread: Vec<ChatEnd>,
    /// Prompts, project settings, pairs of chats, schedules.
    #[serde(default)]
    pub library: library::Library,
    /// Chats from outside Mellifer that are being brought in.
    #[serde(default)]
    pub history: start::History,
    /// Chats at work or waiting for a limit, and what they do.
    #[serde(default)]
    pub chats_now: std::collections::BTreeMap<Id, Now>,
    /// The same for a crew's runs.
    #[serde(default)]
    pub runs_now: std::collections::BTreeMap<Id, Now>,
    /// What agents ask before they act, oldest first. They wait.
    #[serde(default)]
    pub questions: Vec<agents::Question>,
    /// Boxes on which Mellifer goes on by itself.
    #[serde(default)]
    pub homes: Vec<homes::HomeView>,
}

impl StatusInfo {
    /// The box `run_id` is on, `None` for this Mac.
    pub fn run_box(&self, run_id: Id) -> Option<&str> {
        self.run_boxes.get(&run_id).map(String::as_str)
    }
}

// ---- client ----

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("can't reach melliferd at {path}: {source}")]
    Connect {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("i/o error talking to melliferd: {0}")]
    Io(#[from] std::io::Error),
    #[error("{message}")]
    Rpc { code: i64, message: String },
    #[error("bad reply from melliferd: {0}")]
    Decode(#[from] serde_json::Error),
    #[error("melliferd closed the connection")]
    Closed,
}

impl ClientError {
    /// It took the call and didn't answer in time.
    pub fn timed_out(&self) -> bool {
        use std::io::ErrorKind::{TimedOut, WouldBlock};
        matches!(self, ClientError::Io(e) if matches!(e.kind(), TimedOut | WouldBlock))
    }

    /// For the app's window.
    pub fn plain(&self) -> String {
        match self {
            ClientError::Connect { .. } => "Mellifer’s background service isn’t running".into(),
            ClientError::Closed => "Mellifer’s background service stopped".into(),
            ClientError::Io(_) => "Mellifer’s background service isn’t answering".into(),
            ClientError::Rpc { message, .. } => message.clone(),
            ClientError::Decode(e) => {
                format!("The background service answered something unexpected: {e}")
            }
        }
    }
}

/// A blocking client: one request at a time on one connection.
pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next_id: u64,
}

impl Client {
    pub fn connect(path: &Path) -> Result<Client, ClientError> {
        let s = UnixStream::connect(path).map_err(|source| ClientError::Connect {
            path: path.to_path_buf(),
            source,
        })?;
        s.set_read_timeout(Some(Duration::from_secs(60)))?;
        Ok(Client {
            // A long chat comes in answers of some hundred KB.
            reader: BufReader::with_capacity(64 << 10, s.try_clone()?),
            writer: s,
            next_id: 1,
        })
    }

    /// Give up on an answer after `d` (60 s at first). The connection is no
    /// use after that.
    pub fn wait_at_most(&self, d: Duration) -> Result<(), ClientError> {
        // On Windows the copy has a setting of its own.
        Ok(self.reader.get_ref().set_read_timeout(Some(d))?)
    }

    pub fn connect_default() -> Result<Client, ClientError> {
        Self::connect(&socket_path())
    }

    pub fn call<P: Serialize, R: DeserializeOwned>(
        &mut self,
        method: &str,
        params: P,
    ) -> Result<R, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        let req = Request {
            jsonrpc: "2.0".into(),
            id: Some(Value::from(id)),
            method: method.into(),
            params: serde_json::to_value(params)?,
        };
        let mut line = serde_json::to_string(&req)?;
        line.push('\n');
        self.writer.write_all(line.as_bytes())?;
        let mut buf = String::new();
        if self.reader.read_line(&mut buf)? == 0 {
            return Err(ClientError::Closed);
        }
        let resp: Answer<R> = serde_json::from_str(&buf)?;
        if let Some(e) = resp.error {
            return Err(ClientError::Rpc {
                code: e.code,
                message: e.message,
            });
        }
        match resp.result {
            Some(r) => Ok(r),
            // `null` is an answer too, for some.
            None => Ok(serde_json::from_value(Value::Null)?),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_never_gets_the_real_home() {
        let real = mellifer_sys::user_home().unwrap();
        let real = real.join(mellifer_sys::product::data_folder());
        assert_ne!(home_dir(), real);
        assert!(!socket_path().starts_with(real));
    }

    #[test]
    fn wire_shapes() {
        let r: Request =
            serde_json::from_str(r#"{"jsonrpc":"2.0","id":1,"method":"status"}"#).unwrap();
        assert_eq!(r.method, "status");
        assert!(r.params.is_null());
        let ok = serde_json::to_string(&Response::ok(Value::from(1), Value::from(true))).unwrap();
        assert_eq!(ok, r#"{"jsonrpc":"2.0","id":1,"result":true}"#);
        let e = serde_json::to_string(&Response::err(
            Value::from(2),
            RpcError::new(METHOD_NOT_FOUND, "nope"),
        ))
        .unwrap();
        assert_eq!(
            e,
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"nope"}}"#
        );
        let p: RunEventsParams = serde_json::from_str(r#"{"run_id":3}"#).unwrap();
        assert_eq!((p.after_seq, p.limit), (0, 500));
    }

    #[test]
    fn crew_info_is_a_crew_with_an_agent() {
        let crew = Crew {
            id: 1,
            name: "web".into(),
            repo: "/r".into(),
            test_cmd: None,
            checkin_minutes: 240,
            max_parallel: 3,
            default_budget_usd: 10.0,
            model: None,
            created_at: 0,
        };
        let info = CrewInfo {
            crew: crew.clone(),
            agent: Agent::Codex,
            boxes: vec!["hz1".into()],
            run_mode: RunMode::Overflow,
        };
        let v = serde_json::to_value(&info).unwrap();
        assert_eq!(v["agent"], "codex");
        assert_eq!(v["name"], "web");
        // Old clients read it as a plain crew.
        assert_eq!(serde_json::from_value::<Crew>(v.clone()).unwrap(), crew);
        // Old daemons send no agent: that's claude.
        let old: CrewInfo = serde_json::from_value(serde_json::to_value(&crew).unwrap()).unwrap();
        assert_eq!(old.agent, Agent::Claude);
        assert_eq!(old.run_mode, RunMode::Local);
        assert!(old.boxes.is_empty());
        assert_eq!(v["run_mode"], "overflow");
        assert_eq!(v["boxes"][0], "hz1");
        let p: CrewAddParams = serde_json::from_str(r#"{"name":"x","repo":"/r"}"#).unwrap();
        assert_eq!(p.agent, None);
        let p: CrewAddParams =
            serde_json::from_str(r#"{"name":"x","repo":"/r","agent":"codex"}"#).unwrap();
        assert_eq!(p.agent, Some(Agent::Codex));
    }

    #[test]
    fn a_service_that_never_answers_is_noticed() {
        let path = std::env::temp_dir().join(format!("mellifer-mute-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let _mute = mellifer_sys::UnixListener::bind(&path).unwrap();
        let mut c = Client::connect(&path).unwrap();
        c.wait_at_most(Duration::from_millis(200)).unwrap();
        // Its own thread, so that a wait without end fails the test.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(c.call::<_, Value>("status", ()).unwrap_err()));
        let e = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(e.timed_out(), "{e:?}");
        assert!(e.plain().contains("isn’t answering"));
        drop(_mute);
        let gone = Client::connect(&path).err().unwrap();
        assert!(gone.plain().contains("isn’t running") && !gone.timed_out());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn status_info_is_a_status_result_with_boxes() {
        let st = StatusResult {
            version: "x".into(),
            pid: 1,
            hostname: "mac".into(),
            crews: vec![],
            running: 0,
            queued: 0,
            needs_you: 0,
            today_usd: 0.0,
            keeping_awake: false,
        };
        let host = BoxHost {
            name: "hz1".into(),
            destination: "root@h".into(),
            added_at: 0,
            check: Some(BoxCheck {
                reachable: true,
                latency_ms: Some(31),
                git: Some("2".into()),
                claude: Some("2.1".into()),
                ..Default::default()
            }),
        };
        let info = StatusInfo {
            status: st.clone(),
            boxes: vec![BoxView::from_host(host, 1, vec![])],
            run_boxes: [(7, "hz1".to_string())].into(),
            crew_boxes: Default::default(),
            projects: Vec::new(),
            unread: Vec::new(),
            library: Default::default(),
            history: Default::default(),
            chats_now: Default::default(),
            runs_now: Default::default(),
            questions: vec![],
            homes: Vec::new(),
        };
        let v = serde_json::to_value(&info).unwrap();
        assert_eq!(v["hostname"], "mac");
        assert_eq!(v["boxes"][0]["health"], "ok");
        assert_eq!(v["boxes"][0]["latency_ms"], 31);
        assert_eq!(v["run_boxes"]["7"], "hz1");
        assert_eq!(
            serde_json::from_value::<StatusResult>(v.clone()).unwrap(),
            st
        );
        let back: StatusInfo = serde_json::from_value(v).unwrap();
        assert_eq!(back.run_box(7), Some("hz1"));
        assert_eq!(back.run_box(8), None);
        // An old daemon's status has no boxes.
        let old: StatusInfo = serde_json::from_value(serde_json::to_value(&st).unwrap()).unwrap();
        assert!(old.boxes.is_empty());
    }

    #[test]
    fn client_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.sock");
        let listener = mellifer_sys::UnixListener::bind(&path).unwrap();
        let t = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut w = s;
            for _ in 0..2 {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let req: Request = serde_json::from_str(&line).unwrap();
                let resp = if req.method == "ping" {
                    Response::ok(
                        req.id.unwrap(),
                        serde_json::to_value(PingResult {
                            version: "x".into(),
                            pid: 1,
                        })
                        .unwrap(),
                    )
                } else {
                    Response::err(
                        req.id.unwrap(),
                        RpcError::new(APP_ERROR, "goal #9 not found"),
                    )
                };
                writeln!(w, "{}", serde_json::to_string(&resp).unwrap()).unwrap();
            }
        });
        let mut c = Client::connect(&path).unwrap();
        let p: PingResult = c.call(method::PING, ()).unwrap();
        assert_eq!(p.version, "x");
        let e = c.call::<_, Value>(method::STATUS, ()).unwrap_err();
        assert_eq!(e.to_string(), "goal #9 not found");
        t.join().unwrap();
    }
}
