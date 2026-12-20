//! What `codex app-server` tells us, parsed tolerantly: anything we don't
//! know stays as `Other` and never fails a run.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One message from the server. Chatty `…/delta` notifications are not
/// returned (they are still recorded).
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// `thread/start` or `thread/resume` answered: this is the session id.
    ThreadStarted {
        thread_id: String,
    },
    /// `turn/start` answered.
    TurnStarted {
        turn_id: String,
    },
    /// `item/completed`.
    Item(Item),
    /// `thread/tokenUsage/updated` (running total for the thread).
    TokenUsage(TokenUsage),
    /// The server asked for an approval and we declined it.
    Denied(Denial),
    /// `turn/completed`: the run is over.
    TurnCompleted(TurnEnd),
    /// An `error` notification, or an error answer to one of our requests.
    Error {
        message: String,
        will_retry: bool,
    },
    Other(Value),
}

/// A finished thread item.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    AgentMessage {
        text: String,
    },
    CommandExecution {
        command: String,
        status: Option<String>,
        exit_code: Option<i64>,
    },
    FileChange {
        paths: Vec<String>,
        status: Option<String>,
    },
    Other(Value),
}

impl Item {
    pub fn from_value(v: &Value) -> Item {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        match v.get("type").and_then(Value::as_str) {
            Some("agentMessage") => Item::AgentMessage {
                text: s("text").unwrap_or_default(),
            },
            Some("commandExecution") => Item::CommandExecution {
                command: match v.get("command") {
                    Some(Value::String(c)) => c.clone(),
                    Some(Value::Array(a)) => a
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" "),
                    _ => String::new(),
                },
                status: s("status"),
                exit_code: v.get("exitCode").and_then(Value::as_i64),
            },
            Some("fileChange") => Item::FileChange {
                paths: v
                    .get("changes")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|c| c.get("path").and_then(Value::as_str))
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
                status: s("status"),
            },
            _ => Item::Other(v.clone()),
        }
    }
}

/// Token counts. Codex reports no USD cost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_output_tokens: u64,
    pub total_tokens: u64,
}

impl TokenUsage {
    /// From `thread/tokenUsage/updated` params (`tokenUsage.total`).
    pub fn from_params(p: &Value) -> Option<TokenUsage> {
        let t = p.get("tokenUsage")?.get("total")?;
        serde_json::from_value(t.clone()).ok()
    }
}

/// A declined approval request, in the same shape as a claude denial.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Denial {
    /// `commandExecution`, `fileChange`, or the request's method.
    pub tool_name: String,
    pub tool_input: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnStatus {
    Completed,
    Interrupted,
    Failed,
    Other(String),
}

impl TurnStatus {
    pub fn parse(s: &str) -> TurnStatus {
        match s {
            "completed" => Self::Completed,
            "interrupted" => Self::Interrupted,
            "failed" => Self::Failed,
            o => Self::Other(o.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TurnEnd {
    pub turn_id: Option<String>,
    pub status: TurnStatus,
    pub error: Option<String>,
}

impl TurnEnd {
    /// From `turn/completed` params.
    pub fn from_params(p: &Value) -> TurnEnd {
        let turn = p.get("turn").unwrap_or(&Value::Null);
        TurnEnd {
            turn_id: turn.get("id").and_then(Value::as_str).map(str::to_string),
            status: TurnStatus::parse(
                turn.get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown"),
            ),
            error: turn
                .get("error")
                .and_then(error_message)
                .filter(|m| !m.trim().is_empty()),
        }
    }
}

/// `message` of an error object, or the string itself.
pub fn error_message(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.get("message").and_then(Value::as_str).map(str::to_string),
        _ => None,
    }
}

/// True for streaming notifications we don't hand out
/// (`item/agentMessage/delta`, `item/commandExecution/outputDelta`, …).
pub fn is_delta(method: &str) -> bool {
    method.ends_with("/delta") || method.ends_with("Delta")
}

/// What to answer a server→client request with, and whether it is a denial.
pub fn answer_request(method: &str) -> (Result<Value, Value>, bool) {
    if method == "item/permissions/requestApproval" {
        // Answered with the permissions granted, not a decision: grant none.
        (
            Ok(serde_json::json!({"permissions": {}, "scope": "turn"})),
            true,
        )
    } else if method.ends_with("/requestApproval") {
        (Ok(serde_json::json!({"decision": "decline"})), true)
    } else if matches!(method, "execCommandApproval" | "applyPatchApproval") {
        // Older protocol names (ReviewDecision): "abort" is the plain no.
        (Ok(serde_json::json!({"decision": "abort"})), true)
    } else {
        (
            Err(serde_json::json!({
                "code": -32601,
                "message": "mellifer runs unattended and does not support this request"
            })),
            false,
        )
    }
}

/// `commandExecution` for `item/commandExecution/requestApproval`, etc.
pub fn denial_name(method: &str) -> String {
    match method {
        "execCommandApproval" => "commandExecution".into(),
        "applyPatchApproval" => "fileChange".into(),
        m => m
            .strip_prefix("item/")
            .and_then(|r| r.strip_suffix("/requestApproval"))
            .unwrap_or(m)
            .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn items() {
        assert_eq!(
            Item::from_value(&json!({"type":"agentMessage","id":"1","text":"hi"})),
            Item::AgentMessage { text: "hi".into() }
        );
        assert_eq!(
            Item::from_value(
                &json!({"type":"commandExecution","command":["git","status"],"exitCode":0,"status":"completed"})
            ),
            Item::CommandExecution {
                command: "git status".into(),
                status: Some("completed".into()),
                exit_code: Some(0)
            }
        );
        assert_eq!(
            Item::from_value(
                &json!({"type":"fileChange","changes":[{"path":"a.rs","kind":"add"}]})
            ),
            Item::FileChange {
                paths: vec!["a.rs".into()],
                status: None
            }
        );
        assert!(matches!(
            Item::from_value(&json!({"type":"reasoning"})),
            Item::Other(_)
        ));
    }

    #[test]
    fn turn_end_and_usage() {
        let t = TurnEnd::from_params(
            &json!({"threadId":"t","turn":{"id":"u","status":"failed","error":{"message":"boom"}}}),
        );
        assert_eq!(t.status, TurnStatus::Failed);
        assert_eq!(t.error.as_deref(), Some("boom"));
        let u = TokenUsage::from_params(
            &json!({"tokenUsage":{"total":{"inputTokens":10,"outputTokens":3,"totalTokens":13},"last":{}}}),
        )
        .unwrap();
        assert_eq!(
            (u.input_tokens, u.output_tokens, u.total_tokens),
            (10, 3, 13)
        );
    }

    #[test]
    fn approvals_are_declined() {
        let (r, denied) = answer_request("item/commandExecution/requestApproval");
        assert_eq!(r.unwrap()["decision"], "decline");
        assert!(denied);
        assert_eq!(denial_name("item/fileChange/requestApproval"), "fileChange");
        let (r, denied) = answer_request("applyPatchApproval");
        assert_eq!(r.unwrap()["decision"], "abort");
        assert!(denied);
        let (r, denied) = answer_request("item/permissions/requestApproval");
        assert_eq!(r.unwrap()["permissions"], serde_json::json!({}));
        assert!(denied);
        let (r, denied) = answer_request("account/chatgptAuthTokens/refresh");
        assert!(r.is_err() && !denied);
        assert!(is_delta("item/agentMessage/delta"));
        assert!(is_delta("item/commandExecution/outputDelta"));
        assert!(!is_delta("item/completed"));
    }
}
