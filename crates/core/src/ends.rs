//! How a chat's answers ended, read from what its agent sent. This is what
//! the app marks as unread and lists when the user comes back.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Id;
use crate::attention::clean_line;

/// Most files kept of one answer.
pub const MAX_FILES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum How {
    Asks,
    Failed,
    /// By the user, so it is no news.
    Stopped,
    #[default]
    #[serde(other)]
    Done,
}

impl How {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Asks => "asks",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
            Self::Done => "done",
        }
    }

    pub fn parse(s: &str) -> Self {
        [Self::Asks, Self::Failed, Self::Stopped]
            .into_iter()
            .find(|h| h.as_str() == s)
            .unwrap_or(Self::Done)
    }
}

/// The end of an answer, after which the agent waits for the user.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatEnd {
    /// Goes up with every end, in all chats.
    pub id: Id,
    pub session_id: Id,
    pub at: i64,
    #[serde(default)]
    pub how: How,
    /// One line in the agent's own words: its question, what went wrong, or
    /// how its last message starts.
    #[serde(default)]
    pub text: String,
    /// The files it edited, relative to the project's folder.
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub cost_usd: f64,
    /// The box it worked on.
    #[serde(default, rename = "box", skip_serializing_if = "Option::is_none")]
    pub box_name: Option<String>,
}

/// What the recorded events of one answer say about it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Told {
    /// Its last message.
    pub last: String,
    /// What it asks the user, if it ends with a question.
    pub question: Option<String>,
    pub files: Vec<String>,
}

/// Read `events` (claude's stream-json or codex's app-server lines) of an
/// answer given in the folder `root`.
pub fn told<'a>(events: impl IntoIterator<Item = &'a Value>, root: &str) -> Told {
    let mut out = Told::default();
    let mut asked = None;
    // Edits by the id of their tool call, until their result says they failed.
    let mut edits: Vec<(String, String)> = Vec::new();
    for e in events {
        let blocks = e.pointer("/message/content").and_then(Value::as_array);
        for b in blocks.into_iter().flatten() {
            let s = |k: &str| b[k].as_str().unwrap_or_default();
            match (s("type"), s("name")) {
                // A helper's words are not its own.
                ("text", _) if e["type"] == "assistant" && e["parent_tool_use_id"].is_null() => {
                    if !s("text").trim().is_empty() {
                        out.last = s("text").to_string();
                        asked = None;
                    }
                }
                ("tool_use", "Edit" | "MultiEdit" | "Write" | "NotebookEdit") => {
                    let i = &b["input"];
                    if let Some(p) = i["file_path"].as_str().or(i["notebook_path"].as_str()) {
                        edits.push((s("id").into(), p.into()));
                    }
                }
                ("tool_use", "AskUserQuestion") => {
                    let q = b.pointer("/input/questions/0/question");
                    asked = q.and_then(Value::as_str).map(str::to_string);
                }
                ("tool_result", _) if b["is_error"] == true => {
                    edits.retain(|(id, _)| id != s("tool_use_id"));
                }
                _ => {}
            }
        }
        let item = e.pointer("/params/item").unwrap_or(&Value::Null);
        match item["type"].as_str() {
            Some("agentMessage") => {
                if let Some(t) = item["text"].as_str().filter(|t| !t.trim().is_empty()) {
                    out.last = t.to_string();
                }
            }
            Some("fileChange")
                if !matches!(item["status"].as_str(), Some("failed" | "declined")) =>
            {
                let all = item["changes"].as_array().into_iter().flatten();
                let paths = all.filter_map(|c| c["path"].as_str());
                edits.extend(paths.map(|p| (String::new(), p.to_string())));
            }
            _ => {}
        }
    }
    for (_, p) in edits {
        let p = inside(&p, root);
        if out.files.len() < MAX_FILES && !out.files.contains(&p) {
            out.files.push(p);
        }
    }
    out.question = asked
        .or_else(|| question(&out.last))
        .map(|q| clean_line(&q));
    out
}

/// `path` relative to `root`, with `/`. Agents on Windows write either slash.
pub(crate) fn inside(path: &str, root: &str) -> String {
    let (p, r) = (path.replace('\\', "/"), root.replace('\\', "/"));
    let starts = p.get(..r.len()).is_some_and(|start| {
        // A drive letter can have either case.
        start == r || (r.get(1..2) == Some(":") && start.eq_ignore_ascii_case(&r))
    });
    match p.get(r.len()..).and_then(|rest| rest.strip_prefix('/')) {
        Some(rest) if starts && !rest.is_empty() => rest.to_string(),
        _ => p,
    }
}

/// The question a message ends with, also when its choices are listed below.
fn question(text: &str) -> Option<String> {
    let choice = |l: &&str| {
        let l = l.trim_start_matches(|c: char| c.is_ascii_digit());
        ["- ", "* ", "• ", ". ", ") "]
            .iter()
            .any(|b| l.starts_with(b))
    };
    let mut lines = text.lines().rev().map(str::trim).filter(|l| !l.is_empty());
    let mut last = lines.next()?;
    let plain = |l: &str| words(l).trim_end_matches(['"', '\'', ')']).to_string();
    if !plain(last).ends_with('?') && choice(&last) {
        last = lines.find(|l| !choice(l))?;
    }
    let l = plain(last);
    let body = l.strip_suffix('?')?;
    // Only the question of "All done. Shall I commit it?"
    let from = [". ", "! ", "? "]
        .iter()
        .filter_map(|e| body.rfind(e))
        .max();
    Some(l[from.map_or(0, |i| i + 2)..].to_string())
}

/// How `text` starts, as one line without markdown marks.
pub fn first_line(text: &str) -> String {
    let l = text.lines().map(words).find(|l| !l.is_empty());
    clean_line(&l.unwrap_or_default())
}

fn words(l: &str) -> String {
    let l = l.trim().trim_start_matches(['#', '>', ' ']);
    l.replace("**", "").replace('`', "").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn says(t: &str) -> Value {
        json!({"type": "assistant", "message": {"content": [{"type": "text", "text": t}]}})
    }

    fn edit(id: &str, path: &str) -> Value {
        json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": id, "name": "Edit", "input": {"file_path": path}}]}})
    }

    fn result(id: &str, bad: bool) -> Value {
        json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "is_error": bad}]}})
    }

    #[test]
    fn an_answer_of_claude() {
        let mut helper = says("from a helper");
        helper["parent_tool_use_id"] = json!("t9");
        let ev = [
            says("Looking."),
            edit("a", r"c:\src\web\src\main.rs"),
            result("a", false),
            edit("b", r"C:\src\web/README.md"),
            result("b", true),
            edit("c", "C:/src/web/src/main.rs"),
            edit("d", r"C:\src\website\x"),
            says("## Fixed the **loop** in `main`\n\nAll tests pass."),
            helper,
            json!({"type": "result", "result": "x"}),
        ];
        let t = told(&ev, r"C:\src\web");
        assert_eq!(t.files, ["src/main.rs", "C:/src/website/x"]);
        assert_eq!(first_line(&t.last), "Fixed the loop in main");
        assert_eq!(t.question, None);
    }

    #[test]
    fn an_answer_of_codex() {
        let item = |v: Value| json!({"method": "item/completed", "params": {"item": v}});
        let ev = [
            item(json!({"type": "fileChange", "status": "completed",
                "changes": [{"path": "/r/a.rs"}, {"path": "b.rs"}]})),
            item(json!({"type": "fileChange", "status": "declined",
                "changes": [{"path": "/r/c"}]})),
            item(json!({"type": "agentMessage", "text": "Done. Shall I commit it?"})),
        ];
        let t = told(&ev, "/r");
        assert_eq!(t.files, ["a.rs", "b.rs"]);
        assert_eq!(t.question.as_deref(), Some("Shall I commit it?"));
    }

    #[test]
    fn questions() {
        for (text, q) in [
            ("Which one?", Some("Which one?")),
            (
                "Two ways.\n\n**Which do you want?**\n1. fast\n2. safe\n",
                Some("Which do you want?"),
            ),
            ("Which?\n\n- a\n- b", Some("Which?")),
            ("Why did it fail? The cookie had expired.", None),
            ("Done:\n- a\n- b", None),
            ("- a\n- b", None),
            ("", None),
        ] {
            assert_eq!(question(text).as_deref(), q, "{text:?}");
        }
        let ask = json!({"type": "assistant", "message": {"content": [{"type": "tool_use",
            "name": "AskUserQuestion", "input": {"questions": [{"question": "Red or blue?"}]}}]}});
        let t = told([&says("Hm."), &ask], "/r");
        assert_eq!(t.question.as_deref(), Some("Red or blue?"));
        // It went on by itself after that.
        assert_eq!(told([&ask, &says("Took red.")], "/r").question, None);
    }

    #[test]
    fn unknown_ends_are_ends() {
        for h in [How::Asks, How::Failed, How::Stopped, How::Done] {
            assert_eq!(How::parse(h.as_str()), h);
            assert_eq!(serde_json::to_value(h).unwrap(), h.as_str());
        }
        assert_eq!(serde_json::from_str::<How>("\"new\"").unwrap(), How::Done);
    }
}
