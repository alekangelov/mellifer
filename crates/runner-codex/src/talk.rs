//! What codex asks before it acts, and the answers.

use mellifer_runner_acp::wire::OnSend;
use serde_json::{Value, json};
use tokio::sync::mpsc;

/// How a chat's run is talked to. See [`crate::RunConfig::talk`].
#[derive(Debug, Clone, Default)]
pub struct Talk {
    /// Keep the server after the answer, for [`crate::Run::again`].
    pub stay: bool,
    /// What was sent when this goes on with an answer that a box kept, in
    /// order: the answers to its questions word for word, and [`OURS`] for
    /// each line that this crate writes the same way again.
    pub sent: Vec<String>,
    /// Told what is about to be sent, as in [`Talk::sent`].
    pub on_send: Option<OnSend>,
}

/// In [`Talk::sent`]: the next line of the conversation itself.
pub const OURS: &str = "=";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum About {
    /// `params.command`
    Command,
    /// [`Ask::changes`]
    Files,
    /// Rights for the rest of this answer: `params.permissions`.
    Rights,
    /// A tool of a server the user added to codex.
    Tool,
    /// Something else that happens while a command runs.
    Other,
}

/// What codex wants to do.
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    /// Its own id for the question.
    pub id: Value,
    pub about: About,
    /// As it was sent.
    pub params: Value,
    /// For [`About::Files`]: `[{path, kind, diff}]`.
    pub changes: Value,
}

/// The question in a request, or `None` if it is something else.
pub(crate) fn ask(id: &Value, method: &str, params: &Value) -> Option<Ask> {
    let about = match method {
        "item/commandExecution/requestApproval" => {
            let plain = matches!(params["kind"].as_str(), None | Some("command"));
            match params["command"].is_string() && plain {
                true => About::Command,
                false => About::Other,
            }
        }
        "item/fileChange/requestApproval" => About::Files,
        "item/permissions/requestApproval" => About::Rights,
        "mcpServer/elicitation/request"
            if params["_meta"]["codex_approval_kind"] == "mcp_tool_call" =>
        {
            About::Tool
        }
        _ => return None,
    };
    Some(Ask {
        id: id.clone(),
        about,
        params: params.clone(),
        changes: Value::Null,
    })
}

fn answer(a: &Ask, yes: bool) -> Value {
    let result = match (a.about, yes) {
        (About::Rights, true) => {
            let all = a.params["permissions"].as_object().cloned();
            let some: serde_json::Map<_, _> = all
                .unwrap_or_default()
                .into_iter()
                .filter(|(_, v)| !v.is_null())
                .collect();
            json!({"permissions": some, "scope": "turn"})
        }
        (About::Rights, false) => json!({"permissions": {}, "scope": "turn"}),
        (About::Tool, true) => json!({"action": "accept", "content": {}, "_meta": null}),
        (About::Tool, false) => json!({"action": "decline", "content": null, "_meta": null}),
        (_, true) => json!({"decision": "accept"}),
        (_, false) => json!({"decision": "decline"}),
    };
    json!({"id": a.id, "result": result})
}

/// An answer on its way to the run.
#[derive(Debug)]
pub(crate) struct Said {
    pub id: Value,
    pub line: Value,
    /// Codex takes no reason with a no: it is said to it right after.
    pub why: Option<String>,
}

/// Answers what a run asks. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Talker(pub(crate) mpsc::UnboundedSender<Said>);

impl Talker {
    /// Let it do that, this once.
    pub fn allow(&self, a: &Ask) -> bool {
        self.say(a, true, None)
    }

    /// Don't. `why` is the user's reason, if they gave one.
    pub fn deny(&self, a: &Ask, why: &str) -> bool {
        let why = why.trim();
        self.say(a, false, (!why.is_empty()).then(|| why.to_string()))
    }

    fn say(&self, a: &Ask, yes: bool, why: Option<String>) -> bool {
        self.0
            .send(Said {
                id: a.id.clone(),
                line: answer(a, yes),
                why,
            })
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_for_once() {
        let of = |method: &str, p: Value| ask(&json!(7), method, &p).unwrap();
        let cmd = of(
            "item/commandExecution/requestApproval",
            json!({"command": "git push", "proposedExecpolicyAmendment": ["git"]}),
        );
        assert_eq!(cmd.about, About::Command);
        assert_eq!(
            answer(&cmd, true),
            json!({"id": 7, "result": {"decision": "accept"}})
        );
        assert_eq!(answer(&cmd, false)["result"]["decision"], "decline");
        let stdin = of(
            "item/commandExecution/requestApproval",
            json!({"kind": "stdin", "command": "sh"}),
        );
        assert_eq!(stdin.about, About::Other);
        let more = of(
            "item/permissions/requestApproval",
            json!({"permissions": {"network": {"enabled": true}, "fileSystem": null}}),
        );
        assert_eq!(
            answer(&more, true)["result"],
            json!({"permissions": {"network": {"enabled": true}}, "scope": "turn"})
        );
        assert_eq!(answer(&more, false)["result"]["permissions"], json!({}));
        let tool = of(
            "mcpServer/elicitation/request",
            json!({"_meta": {"codex_approval_kind": "mcp_tool_call"}}),
        );
        assert_eq!(answer(&tool, true)["result"]["action"], "accept");
        // Nothing in it that would make codex remember.
        assert!(answer(&tool, true)["result"]["_meta"].is_null());
        // A form nobody can fill in here.
        assert!(
            ask(
                &json!(1),
                "mcpServer/elicitation/request",
                &json!({"mode": "form"})
            )
            .is_none()
        );
    }
}
