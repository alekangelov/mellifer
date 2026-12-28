//! What was said in a chat, read from its stored events: claude's
//! stream-json, codex's app-server messages, and what the user wrote. For
//! search and for exporting.

use serde_json::Value;

/// The `type` of the event that holds what the user wrote in a chat.
pub const USER_MESSAGE: &str = "mellifer_user";
/// The `type` of the event at the start of a chat that goes on from another.
pub const BRANCHED: &str = "mellifer_branched";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    User(String),
    /// Files that went with a message, before its text.
    Files(Vec<String>),
    Agent(String),
    /// A command or a tool with what it worked on.
    Tool {
        name: String,
        target: String,
    },
    /// Mellifer's own remark.
    Note(String),
}

fn trimmed(v: &Value) -> Option<String> {
    let t = v.as_str()?.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// The parts of one event, in order. Empty for everything nobody said.
pub fn parts(e: &Value) -> Vec<Said> {
    let mut out = Vec::new();
    match e["type"].as_str() {
        Some(USER_MESSAGE) => {
            let files: Vec<String> = e["attachments"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| f.as_str().map(str::to_string))
                .collect();
            if !files.is_empty() {
                out.push(Said::Files(files));
            }
            out.extend(trimmed(&e["text"]).map(Said::User));
        }
        Some(
            BRANCHED
            | "mellifer_moved"
            | "mellifer_looked_over"
            | crate::asks::NOTE
            | crate::history::IMPORTED,
        ) => out.extend(trimmed(&e["text"]).map(Said::Note)),
        Some(crate::asks::ASKED) => {
            if let Ok(q) = serde_json::from_value::<crate::asks::Question>(e.clone()) {
                out.push(Said::Note(q.words()));
            }
        }
        Some(crate::asks::ANSWERED) => {
            out.extend(trimmed(&e["name"]).map(|n| Said::Note(format!("Answered: {n}"))));
        }
        // What a subagent says is not part of the conversation.
        Some("assistant") if e["parent_tool_use_id"].is_null() => {
            let blocks = e.pointer("/message/content").and_then(Value::as_array);
            for b in blocks.into_iter().flatten() {
                match b["type"].as_str() {
                    Some("text") => out.extend(trimmed(&b["text"]).map(Said::Agent)),
                    Some("tool_use") => {
                        let i = &b["input"];
                        let target = ["command", "file_path", "pattern", "path"]
                            .iter()
                            .find_map(|k| trimmed(&i[*k]));
                        out.push(Said::Tool {
                            name: b["name"].as_str().unwrap_or("Tool").to_string(),
                            target: target.unwrap_or_default(),
                        });
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    if e["method"] == "item/completed" {
        let i = &e["params"]["item"];
        match i["type"].as_str() {
            Some("agentMessage") => out.extend(trimmed(&i["text"]).map(Said::Agent)),
            Some("commandExecution") => out.push(Said::Tool {
                name: "Command".into(),
                target: trimmed(&i["command"]).unwrap_or_default(),
            }),
            Some("fileChange") => {
                let paths = i["changes"].as_array().into_iter().flatten();
                let paths: Vec<_> = paths.filter_map(|c| c["path"].as_str()).collect();
                out.push(Said::Tool {
                    name: "Edit".into(),
                    target: paths.join(", "),
                });
            }
            _ => {}
        }
    }
    out
}

/// Backticks that `text` doesn't have, for quoting it.
fn fence(text: &str) -> String {
    let (mut longest, mut run) = (0, 0);
    for ch in text.chars() {
        run = if ch == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    "`".repeat(longest + 1)
}

fn code(text: &str) -> String {
    let line = text.lines().next().unwrap_or("");
    let f = fence(line);
    let edge = line.starts_with('`') || line.ends_with('`');
    let pad = if edge { " " } else { "" };
    format!("{f}{pad}{line}{pad}{f}")
}

/// A whole chat as Markdown. `agent` names who answered.
pub fn markdown(title: &str, about: &str, agent: &str, events: &[Value]) -> String {
    let mut out = format!("# {}\n\n{about}\n", title.replace(['\r', '\n'], " "));
    let mut tools = false;
    let mut speaker = "";
    for p in events.iter().flat_map(parts) {
        let who = match &p {
            Said::User(_) | Said::Files(_) => "You",
            Said::Agent(_) | Said::Tool { .. } => agent,
            Said::Note(_) => "",
        };
        if !who.is_empty() && who != speaker {
            out.push_str(&format!("\n## {who}\n"));
            speaker = who;
            tools = false;
        }
        let tool = matches!(p, Said::Tool { .. });
        // Tool lines in a row are one list.
        if !(tool && tools) {
            out.push('\n');
        }
        tools = tool;
        match p {
            Said::User(t) | Said::Agent(t) => out.push_str(&format!("{t}\n")),
            Said::Files(f) => {
                let f: Vec<_> = f.iter().map(|f| code(f)).collect();
                out.push_str(&format!("Attached: {}\n", f.join(", ")));
            }
            Said::Tool { name, target } if target.is_empty() => {
                out.push_str(&format!("- {name}\n"));
            }
            Said::Tool { name, target } => {
                out.push_str(&format!("- {name}: {}\n", code(&target)));
            }
            Said::Note(t) => out.push_str(&format!("*{t}*\n")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn both_agents_are_read() {
        let claude = json!({"type": "assistant", "message": {"content": [
            {"type": "text", "text": " hi "}, {"type": "text", "text": " "},
            {"type": "tool_use", "name": "Bash", "input": {"command": "ls"}}]}});
        let ls = Said::Tool {
            name: "Bash".into(),
            target: "ls".into(),
        };
        assert_eq!(parts(&claude), [Said::Agent("hi".into()), ls]);
        let codex = json!({"method": "item/completed", "params": {"item":
            {"type": "agentMessage", "text": "yo"}}});
        assert_eq!(parts(&codex), [Said::Agent("yo".into())]);
        let sub = json!({"type": "assistant", "parent_tool_use_id": "t",
            "message": {"content": [{"type": "text", "text": "inner"}]}});
        assert!(parts(&sub).is_empty());
        assert!(parts(&json!("text")).is_empty());
    }

    #[test]
    fn markdown_keeps_code_and_groups_tools() {
        let tool = |c: &str| {
            json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "name": "Bash", "input": {"command": c}}]}})
        };
        let ev = [
            json!({"type": USER_MESSAGE, "text": "fix it", "attachments": ["/a.png"]}),
            tool("a `b` c"),
            tool("ls\nrm"),
            json!({"type": "assistant", "message": {"content": [
                {"type": "text", "text": "```rs\nfn x() {}\n```"}]}}),
        ];
        assert_eq!(
            markdown("T", "web", "Claude", &ev),
            "# T\n\nweb\n\n## You\n\nAttached: `/a.png`\n\nfix it\n\n## Claude\n\n\
             - Bash: ``a `b` c``\n- Bash: `ls`\n\n```rs\nfn x() {}\n```\n"
        );
    }
}
