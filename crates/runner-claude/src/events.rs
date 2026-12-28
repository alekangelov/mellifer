//! Typed view of `claude -p --output-format stream-json --verbose` lines.
//!
//! Parsing is tolerant: any line that is valid JSON parses. Types we don't
//! know (and the CLI adds new ones often) become [`Event::Other`].

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// `{"type":"system","subtype":"init",...}`: first line of every run.
    Init(Init),
    /// An assistant message: text and tool calls.
    Assistant(Message),
    /// A user message, usually tool results.
    User(Message),
    /// The final line of a run.
    Result(RunResult),
    /// It wants to do something its mode doesn't allow, and waits.
    Ask(Box<crate::talk::Ask>),
    /// It doesn't wait for this answer any more, by [`crate::talk::Ask::id`].
    Settled(String),
    /// Anything else (`system/status`, `active_goal`, `autocompact_state`, ...).
    Other(Value),
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Init {
    pub session_id: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default, rename = "permissionMode")]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub tools: Vec<String>,
}

/// An assistant or user message. `content` keeps the raw blocks.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub session_id: Option<String>,
    pub content: Vec<Value>,
}

/// A piece of a message worth showing.
#[derive(Debug, Clone, PartialEq)]
pub enum Block<'a> {
    Text(&'a str),
    ToolUse { name: &'a str, input: &'a Value },
    ToolResult { is_error: bool, content: &'a Value },
}

impl Message {
    pub fn blocks(&self) -> impl Iterator<Item = Block<'_>> {
        self.content
            .iter()
            .filter_map(|b| match b.get("type")?.as_str()? {
                "text" => Some(Block::Text(b.get("text")?.as_str()?)),
                "tool_use" => Some(Block::ToolUse {
                    name: b.get("name")?.as_str()?,
                    input: b.get("input").unwrap_or(&Value::Null),
                }),
                "tool_result" => Some(Block::ToolResult {
                    is_error: b.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                    content: b.get("content").unwrap_or(&Value::Null),
                }),
                _ => None,
            })
    }

    /// All text blocks joined with newlines.
    pub fn text(&self) -> String {
        self.blocks()
            .filter_map(|b| match b {
                Block::Text(t) => Some(t),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Denial {
    pub tool_name: String,
    #[serde(default)]
    pub tool_use_id: Option<String>,
    #[serde(default)]
    pub tool_input: Value,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct RunResult {
    #[serde(default)]
    pub subtype: Option<String>,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub result: Option<String>,
    pub session_id: String,
    #[serde(default)]
    pub total_cost_usd: f64,
    #[serde(default)]
    pub num_turns: u32,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub permission_denials: Vec<Denial>,
    #[serde(default)]
    pub terminal_reason: Option<String>,
    #[serde(default)]
    pub structured_output: Option<Value>,
}

fn message(v: &Value) -> Message {
    Message {
        session_id: v
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        content: v
            .pointer("/message/content")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    }
}

/// Parse one stream-json line. Fails only on invalid JSON.
pub fn parse_line(line: &str) -> Result<Event, serde_json::Error> {
    let v: Value = serde_json::from_str(line)?;
    let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
    let sub = v.get("subtype").and_then(Value::as_str).unwrap_or("");
    let ev = match (ty, sub) {
        ("system", "init") => serde_json::from_value(v.clone())
            .map(Event::Init)
            .unwrap_or(Event::Other(v)),
        ("assistant", _) => Event::Assistant(message(&v)),
        ("user", _) => Event::User(message(&v)),
        ("result", _) => serde_json::from_value(v.clone())
            .map(Event::Result)
            .unwrap_or(Event::Other(v)),
        _ => Event::Other(v),
    };
    Ok(ev)
}

impl Event {
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Event::Init(i) => Some(&i.session_id),
            Event::Assistant(m) | Event::User(m) => m.session_id.as_deref(),
            Event::Result(r) => Some(&r.session_id),
            Event::Other(v) => v.get("session_id").and_then(Value::as_str),
            Event::Ask(_) | Event::Settled(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_type_is_other() {
        let ev = parse_line(r#"{"type":"active_goal","x":1}"#).unwrap();
        assert!(matches!(ev, Event::Other(_)));
        let ev = parse_line(r#"{"no_type":true}"#).unwrap();
        assert!(matches!(ev, Event::Other(_)));
        assert!(parse_line("not json").is_err());
    }

    #[test]
    fn init_and_result() {
        let ev = parse_line(
            r#"{"type":"system","subtype":"init","session_id":"s1","cwd":"/x","model":"m","permissionMode":"auto","tools":["Read"],"extra":1}"#,
        )
        .unwrap();
        let Event::Init(i) = ev else { panic!() };
        assert_eq!(i.session_id, "s1");
        assert_eq!(i.permission_mode.as_deref(), Some("auto"));

        let ev = parse_line(
            r#"{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"s1","total_cost_usd":0.5,"num_turns":3,"duration_ms":10,"permission_denials":[{"tool_name":"Bash","tool_use_id":"t","tool_input":{"command":"rm -rf /"}}]}"#,
        )
        .unwrap();
        let Event::Result(r) = ev else { panic!() };
        assert_eq!(r.total_cost_usd, 0.5);
        assert_eq!(r.permission_denials[0].tool_name, "Bash");
    }

    #[test]
    fn assistant_blocks() {
        let ev = parse_line(
            r#"{"type":"assistant","session_id":"s","message":{"content":[{"type":"text","text":"hi"},{"type":"tool_use","id":"1","name":"Read","input":{"file_path":"a"}},{"type":"thinking","thinking":"..."}]}}"#,
        )
        .unwrap();
        let Event::Assistant(m) = ev else { panic!() };
        assert_eq!(m.text(), "hi");
        assert_eq!(m.blocks().count(), 2);
    }
}
