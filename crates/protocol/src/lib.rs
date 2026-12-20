//! JSON-RPC 2.0 types shared by the app, the daemon and the CLI.
//!
//! One JSON object per line over the Unix socket `~/.mellifer/d.sock`.
//! `MELLIFER_HOME` overrides `~/.mellifer` (tests use it).

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use mellifer_core::{self as core, Agent, CheckIn, Crew, Goal, Id, Run};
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
        };
        let v = serde_json::to_value(&info).unwrap();
        assert_eq!(v["agent"], "codex");
        assert_eq!(v["name"], "web");
        // Old clients read it as a plain crew.
        assert_eq!(serde_json::from_value::<Crew>(v).unwrap(), crew);
        // Old daemons send no agent: that's claude.
        let old: CrewInfo = serde_json::from_value(serde_json::to_value(&crew).unwrap()).unwrap();
        assert_eq!(old.agent, Agent::Claude);
        let p: CrewAddParams = serde_json::from_str(r#"{"name":"x","repo":"/r"}"#).unwrap();
        assert_eq!(p.agent, None);
        let p: CrewAddParams =
            serde_json::from_str(r#"{"name":"x","repo":"/r","agent":"codex"}"#).unwrap();
        assert_eq!(p.agent, Some(Agent::Codex));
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
