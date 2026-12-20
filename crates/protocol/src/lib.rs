//! JSON-RPC 2.0 types shared by the app, the daemon and the CLI.
//!
//! One JSON object per line over the Unix socket `~/.mellifer/d.sock`.
//! `MELLIFER_HOME` overrides `~/.mellifer` (tests use it).

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use mellifer_core::{
    self as core, Agent, BoxCheck, BoxHost, CheckIn, Crew, Goal, Id, Run, RunMode,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// ---- paths ----

/// `$MELLIFER_HOME`, else `~/.mellifer`.
pub fn home_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("MELLIFER_HOME") {
        return PathBuf::from(h);
    }
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    home.join(".mellifer")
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
    pub const SHUTDOWN: &str = "daemon.shutdown";
    pub const BOX_ADD: &str = "box.add";
    pub const BOX_LIST: &str = "box.list";
    pub const BOX_REMOVE: &str = "box.remove";
    pub const BOX_CHECK: &str = "box.check";
    pub const BOX_FORWARD: &str = "box.forward";
    pub const BOX_UNFORWARD: &str = "box.unforward";
    pub const BOX_FORWARDS: &str = "box.forwards";
    pub const BOX_PRICES: &str = "box.prices";
    pub const BOX_RENT: &str = "box.rent";
    pub const BOX_RELEASE: &str = "box.release";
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
    /// Reachable, with git and claude: takes new work.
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

    pub fn from_host(b: BoxHost, running: u32, forwards: Vec<ForwardView>) -> Self {
        let health = match &b.check {
            None => BoxHealth::Unknown,
            Some(c) if c.healthy() => BoxHealth::Ok,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ForwardView {
    #[serde(rename = "box")]
    pub box_name: String,
    pub remote_port: u16,
    pub local_port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoxAddParams {
    pub name: String,
    /// What you'd type after `ssh`: an alias, `user@host` or `ssh://user@host:port`.
    pub destination: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoxNameParams {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoxForwardParams {
    pub name: String,
    pub remote_port: u16,
    /// Defaults to `remote_port`.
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
            reader: BufReader::new(s.try_clone()?),
            writer: s,
            next_id: 1,
        })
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
        let resp: Response = serde_json::from_str(&buf)?;
        if let Some(e) = resp.error {
            return Err(ClientError::Rpc {
                code: e.code,
                message: e.message,
            });
        }
        Ok(serde_json::from_value(resp.result.unwrap_or(Value::Null))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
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
