//! Tool calls, plans and questions of an agent, in the shape claude's have:
//! everything that reads chats (the feed, search, reviews, exports, the
//! phone) knows that one already.
//!
//! Only what the agent sent goes in, so the same lines read again give the
//! same events, byte for byte.

use mellifer_core::asks::{AskKind, Choice, FileEdit, Means, Question};
use mellifer_core::{Agent, SessionKind};
use serde_json::{Map, Value, json};

use crate::clean;

const MAX_TITLE: usize = 500;
const MAX_COMMAND: usize = 20_000;
const MAX_PATH: usize = 4000;
/// Of a file, or of what a tool said.
const MAX_TEXT: usize = 400_000;
/// Of a file, in a question: those are asked for every second.
const MAX_ASKED: usize = 40_000;
/// Files in a question.
const MAX_FILES: usize = 20;
const MAX_PATHS: usize = 100;

/// One tool call as far as it is known.
#[derive(Debug, Clone, Default)]
pub struct Tool {
    pub id: String,
    /// The fields of its messages, the last ones on top.
    v: Map<String, Value>,
    /// Text that came in parts (version 2).
    chunks: String,
    /// Its events are out: how many tool calls they were made into.
    shown: usize,
    pub ended: bool,
    /// Its `tool_call` was there, not only updates of it.
    pub begun: bool,
}

/// A change to one file.
struct Edit {
    path: String,
    /// `None`: a new file, or its old text isn't known.
    old: Option<String>,
    new: String,
}

fn cut(s: &str, max: usize) -> String {
    clean::prose(s).chars().take(max).collect()
}

impl Tool {
    /// Take in a `tool_call`, a `tool_call_update` or the `toolCall` of a
    /// question. What is left out or null stays as it was.
    pub fn see(&mut self, v: &Value) {
        for (k, x) in v.as_object().into_iter().flatten() {
            if !x.is_null() {
                self.v.insert(k.clone(), x.clone());
            }
        }
    }

    pub fn chunk(&mut self, content: &Value) {
        let text = content.pointer("/content/text").and_then(Value::as_str);
        if let Some(t) = text.filter(|_| self.chunks.len() < MAX_TEXT) {
            self.chunks.push_str(t);
        }
    }

    fn get(&self, k: &str) -> &Value {
        self.v.get(k).unwrap_or(&Value::Null)
    }

    pub fn kind(&self) -> &str {
        self.get("kind").as_str().unwrap_or("other")
    }

    pub fn is_over(&self) -> bool {
        matches!(
            self.get("status").as_str(),
            Some("completed" | "failed" | "cancelled")
        )
    }

    fn input(&self, keys: &[&str]) -> Option<&str> {
        let i = self.get("rawInput");
        let s = keys.iter().find_map(|k| i[*k].as_str());
        s.filter(|s| !s.trim().is_empty())
    }

    fn title(&self) -> String {
        clean::line(self.get("title").as_str().unwrap_or_default(), MAX_TITLE)
    }

    /// The command it runs, exactly as the agent gave it.
    fn command(&self) -> Option<String> {
        let i = self.get("rawInput");
        let one = |v: &Value| -> Option<String> {
            match v {
                Value::String(s) => Some(s.clone()),
                // Each part by itself: `rm "a b"` is not `rm a b`.
                Value::Array(a) => {
                    let parts: Option<Vec<_>> = a.iter().map(Value::as_str).collect();
                    let quote = |p: &str| match p {
                        "" => "''".to_string(),
                        p if p
                            .chars()
                            .all(|c| c.is_alphanumeric() || "-_./=:@%+,".contains(c)) =>
                        {
                            p.into()
                        }
                        p => mellifer_core::remote::shell_quote(p),
                    };
                    Some(parts?.into_iter().map(quote).collect::<Vec<_>>().join(" "))
                }
                _ => None,
            }
        };
        let mut c = ["command", "cmd", "script"]
            .iter()
            .find_map(|k| one(&i[*k]))?;
        if let Some(args) = one(&i["args"]).filter(|a| i["args"].is_array() && !a.is_empty()) {
            c = format!("{c} {args}");
        }
        // What an editing tool is to do is called a command too.
        let word = matches!(
            c.trim(),
            "create" | "str_replace" | "insert" | "append" | "write" | "view" | "undo_edit"
        );
        if word && matches!(self.kind(), "edit" | "read") {
            return None;
        }
        (!c.trim().is_empty()).then(|| clean::exact(&c, MAX_COMMAND))
    }

    /// Every path it names, as the agent wrote them.
    fn paths(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut add = |p: Option<&str>| {
            if let Some(p) = p.filter(|p| !p.is_empty())
                && !out.iter().any(|o| o == p)
            {
                out.push(p.into());
            }
        };
        for e in self.edits() {
            add(Some(&e.path));
        }
        for c in self.content() {
            for ch in c["changes"].as_array().into_iter().flatten() {
                add(ch["path"].as_str());
                add(ch["oldPath"].as_str());
            }
        }
        for l in self.get("locations").as_array().into_iter().flatten() {
            add(l["path"].as_str());
        }
        for (k, v) in self.get("rawInput").as_object().into_iter().flatten() {
            let key: String = k.chars().filter(|c| c.is_alphanumeric()).collect();
            let key = key.to_lowercase();
            if !(key.contains("path") || key.contains("file") || key.contains("dir")) {
                continue;
            }
            match v {
                Value::Array(a) => a.iter().for_each(|v| add(v.as_str())),
                v => add(v.as_str().filter(|s| !s.contains('\n'))),
            }
        }
        out
    }

    fn content(&self) -> impl Iterator<Item = &Value> {
        self.get("content").as_array().into_iter().flatten()
    }

    fn edits(&self) -> Vec<Edit> {
        let mut out = Vec::new();
        for c in self.content().filter(|c| c["type"] == "diff") {
            if let (Some(path), Some(new)) = (c["path"].as_str(), c["newText"].as_str()) {
                let old = c["oldText"].as_str();
                let (old, new) = match old {
                    Some(o) => {
                        let (o, n) = changed(o, new);
                        (Some(o), n)
                    }
                    None => (None, new),
                };
                out.push(Edit {
                    path: path.into(),
                    old: old.map(|o| cut(o, MAX_TEXT)),
                    new: cut(new, MAX_TEXT),
                });
            }
            let Some(changes) = c["changes"].as_array() else {
                continue;
            };
            let patch = &c["patch"];
            let text = patch["text"]
                .as_str()
                .filter(|_| patch["format"] == "git_patch");
            let mut hunks = text.map(patches).unwrap_or_default();
            // The list of changes is what counts, not the text.
            hunks.retain(|e| changes.iter().any(|c| c["path"] == e.path.as_str()));
            for ch in changes {
                let path = ch["path"].as_str().unwrap_or_default();
                if !path.is_empty() && !hunks.iter().any(|h| h.path == path) {
                    hunks.push(Edit {
                        path: path.into(),
                        old: Some(String::new()),
                        new: String::new(),
                    });
                }
            }
            out.extend(hunks);
        }
        out.truncate(MAX_PATHS);
        out
    }

    /// What it says it does, as claude's tools and their input. More than
    /// one when it changes more than one place.
    fn calls(&self) -> Vec<(&'static str, Value)> {
        if let Some(c) = self.command() {
            return vec![("Bash", json!({"command": c, "description": self.title()}))];
        }
        let edits = self.edits();
        if !edits.is_empty() {
            let one = |e: Edit| {
                let path = clean::exact(&e.path, MAX_PATH);
                match e.old {
                    Some(old) => (
                        "Edit",
                        json!({"file_path": path, "old_string": old, "new_string": e.new}),
                    ),
                    None => ("Write", json!({"file_path": path, "content": e.new})),
                }
            };
            return edits.into_iter().map(one).collect();
        }
        let paths = self.paths();
        let path = paths.first().map(|p| clean::exact(p, MAX_PATH));
        let title = self.title();
        let at = |name: &'static str| match &path {
            Some(p) => (name, json!({"file_path": p})),
            None => (name, json!({"description": title})),
        };
        vec![match self.kind() {
            "read" => at("Read"),
            "edit" => at("Edit"),
            "delete" => at("Delete"),
            "move" => at("Move"),
            "execute" => {
                let c = title.trim_matches('`');
                ("Bash", json!({"command": c, "description": title}))
            }
            "search" => {
                let what = self.input(&["pattern", "query", "regex", "glob"]);
                let what = what.map_or(title, |w| clean::exact(w, MAX_TITLE));
                match path {
                    Some(p) => ("Grep", json!({"pattern": what, "path": p})),
                    None => ("Grep", json!({"pattern": what})),
                }
            }
            "fetch" => {
                let url = self.input(&["url", "uri"]);
                let url = url.map_or(title, |u| clean::exact(u, MAX_PATH));
                ("WebFetch", json!({"url": url, "path": url}))
            }
            _ => ("Tool", json!({"description": title})),
        }]
    }

    /// Enough is known to show it. A change of a file waits for what it
    /// changes, or for the end.
    fn is_clear(&self) -> bool {
        match self.kind() {
            "edit" => !self.edits().is_empty(),
            "execute" => self.command().is_some() || self.get("status") == "in_progress",
            _ => {
                self.get("status") == "in_progress"
                    || self
                        .get("rawInput")
                        .as_object()
                        .is_some_and(|o| !o.is_empty())
                    || !self.paths().is_empty()
            }
        }
    }

    fn id_of(&self, n: usize) -> String {
        match n {
            0 => self.id.clone(),
            n => format!("{}/{n}", self.id),
        }
    }

    /// Its events, unless they are out or it isn't clear yet. `now` doesn't
    /// wait for more.
    pub fn show(&mut self, now: bool) -> Option<Value> {
        if self.shown > 0 || !(now || self.is_over() || self.is_clear()) {
            return None;
        }
        let calls = self.calls();
        self.shown = calls.len();
        let blocks: Vec<Value> = calls
            .into_iter()
            .enumerate()
            .map(|(n, (name, input))| {
                json!({"type": "tool_use", "id": self.id_of(n), "name": name, "input": input})
            })
            .collect();
        Some(json!({"type": "assistant", "parent_tool_use_id": null,
            "message": {"content": blocks}}))
    }

    /// The name claude has for such a tool, for what the agent does now.
    pub fn name(&self) -> &'static str {
        match self.kind() {
            _ if self.command().is_some() => "Bash",
            "read" => "Read",
            "edit" => "Edit",
            "execute" => "Bash",
            "search" => "Grep",
            "fetch" => "WebFetch",
            _ => "Tool",
        }
    }

    /// What came of it, once it is over.
    pub fn end(&mut self) -> Option<Value> {
        if self.ended || !self.is_over() || self.shown == 0 {
            return None;
        }
        self.ended = true;
        let raw = self.get("rawOutput");
        let code = ["exitCode", "exit_code", "exitStatus"]
            .iter()
            .find_map(|k| raw[*k].as_i64());
        let failed = self.get("status") != "completed" || code.is_some_and(|c| c != 0);
        let mut text: String = self
            .content()
            .filter_map(|c| c.pointer("/content/text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n");
        if text.is_empty() {
            text = std::mem::take(&mut self.chunks);
        }
        if text.is_empty() {
            let raw = self.get("rawOutput");
            let keys = ["output", "stdout", "text", "content", "error", "message"];
            text = raw
                .as_str()
                .or_else(|| keys.iter().find_map(|k| raw[*k].as_str()))
                .unwrap_or_default()
                .into();
        }
        text = cut(&text, MAX_TEXT);
        if let Some(c) = code.filter(|c| *c != 0) {
            text = format!("Exit code {c}\n{text}");
        }
        let blocks: Vec<Value> = (0..self.shown)
            .map(|n| {
                json!({"type": "tool_result", "tool_use_id": self.id_of(n), "is_error": failed,
                    "content": if n == 0 { text.as_str() } else { "" }})
            })
            .collect();
        Some(json!({"type": "user", "parent_tool_use_id": null, "message": {"content": blocks}}))
    }

    /// The agent asks before it does this.
    fn ask(&self) -> (AskKind, bool) {
        let kind = match self.kind() {
            _ if self.command().is_some() => AskKind::Command,
            "execute" => AskKind::Command,
            "edit" | "delete" | "move" => AskKind::Edit,
            "read" | "search" => AskKind::Read,
            _ if !self.edits().is_empty() => AskKind::Edit,
            _ => AskKind::Other,
        };
        // To delete or move something is asked for even in the project.
        let only_deletes = self.content().any(|c| {
            let all = c["changes"].as_array().into_iter().flatten();
            all.filter_map(|c| c["operation"].as_str())
                .any(|o| !matches!(o, "modify" | "add" | "create"))
        });
        let plain = kind != AskKind::Command
            && matches!(self.kind(), "edit" | "read" | "search")
            && !only_deletes;
        (kind, plain)
    }
}

/// The lines that differ, with up to three around them: agents send whole
/// files.
fn changed<'a>(old: &'a str, new: &'a str) -> (&'a str, &'a str) {
    const AROUND: usize = 3;
    let (a, b): (Vec<&str>, Vec<&str>) = (
        old.split_inclusive('\n').collect(),
        new.split_inclusive('\n').collect(),
    );
    let same = |x: &mut dyn Iterator<Item = (&&str, &&str)>| x.take_while(|(p, q)| p == q).count();
    let start = same(&mut a.iter().zip(&b));
    let end = same(&mut a[start..].iter().rev().zip(b[start..].iter().rev()));
    let (start, end) = (start.saturating_sub(AROUND), end.saturating_sub(AROUND));
    let part = |s: &'a str, v: &[&str]| {
        let from: usize = v[..start].iter().map(|l| l.len()).sum();
        let after: usize = v[v.len() - end..].iter().map(|l| l.len()).sum();
        &s[from..s.len() - after]
    };
    (part(old, &a), part(new, &b))
}

/// The hunks of a git patch.
fn patches(text: &str) -> Vec<Edit> {
    let mut out: Vec<Edit> = Vec::new();
    let (mut from, mut to) = (String::new(), String::new());
    // Lines of the hunk still to come, on either side.
    let (mut a, mut b) = (0usize, 0usize);
    let name = |l: &str| {
        l.split('\t')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"')
            .to_string()
    };
    for l in text.split_inclusive('\n') {
        if a + b > 0
            && let Some(e) = out.last_mut()
        {
            let rest = l.get(1..).unwrap_or("");
            match l.as_bytes().first() {
                Some(b'-') => {
                    a = a.saturating_sub(1);
                    e.old.get_or_insert_default().push_str(rest);
                }
                Some(b'+') => {
                    b = b.saturating_sub(1);
                    e.new.push_str(rest);
                }
                Some(b'\\') => {}
                _ => {
                    (a, b) = (a.saturating_sub(1), b.saturating_sub(1));
                    e.old.get_or_insert_default().push_str(rest);
                    e.new.push_str(rest);
                }
            }
        } else if let Some(p) = l.strip_prefix("--- ") {
            from = name(p);
        } else if let Some(p) = l.strip_prefix("+++ ") {
            to = name(p);
        } else if let Some(h) = l.strip_prefix("@@ -") {
            let count = |s: Option<&str>| -> usize {
                let n = s.and_then(|s| s.split_once(',')).map(|(_, n)| n);
                n.map_or(1, |n| n.parse().unwrap_or(0))
            };
            let mut sides = h.split(' ');
            a = count(sides.next());
            b = count(sides.next());
            let path = if to == "/dev/null" { &from } else { &to };
            out.push(Edit {
                path: path.clone(),
                old: (from != "/dev/null").then(String::new),
                new: String::new(),
            });
        }
    }
    for e in &mut out {
        e.old = e.old.as_deref().map(|o| cut(o, MAX_TEXT));
        e.new = cut(&e.new, MAX_TEXT);
    }
    out
}

/// A question as the user sees it.
#[derive(Debug, Clone)]
pub struct Ask {
    /// `session` and `chat` are for the caller to fill in, and `outside`
    /// after a look at the disk.
    pub question: Question,
    /// The paths as the agent wrote them.
    pub paths: Vec<String>,
    /// It is only about reading or changing the files it names.
    pub plain: bool,
}

/// `p`: what `session/request_permission` came with, in either version.
pub fn ask(id: String, agent: Agent, tool: &Tool, p: &Value) -> Ask {
    let subject = &p["subject"];
    let mut command = tool.command();
    let (mut kind, mut plain) = tool.ask();
    if subject["type"] == "command" {
        let c = subject["command"].as_str().unwrap_or_default();
        command = Some(clean::exact(c, MAX_COMMAND));
        (kind, plain) = (AskKind::Command, false);
    }
    let title = match p["title"].as_str() {
        Some(t) => clean::line(t, MAX_TITLE),
        None => tool.title(),
    };
    let edits: Vec<Edit> = tool.edits();
    let many = edits.len() > MAX_FILES;
    let edits = edits.into_iter().take(MAX_FILES).map(|e| {
        let short = |s: &str| s.chars().take(MAX_ASKED).collect::<String>();
        let long = |s: &str| s.len() > MAX_ASKED;
        FileEdit {
            path: clean::exact(&e.path, MAX_PATH),
            cut: long(&e.new) || e.old.as_deref().is_some_and(long),
            old: e.old.as_deref().map(short),
            new: short(&e.new),
            everywhere: false,
        }
    });
    let edits: Vec<FileEdit> = edits.collect();
    let paths = tool.paths();
    let mut choices: Vec<Choice> = Vec::new();
    for o in p["options"].as_array().into_iter().flatten().take(20) {
        let Some(id) = o["optionId"].as_str().filter(|i| i.len() <= 1000) else {
            continue;
        };
        // Two with one id: nobody could say which is meant.
        if choices.iter().any(|c| c.id == id) {
            continue;
        }
        choices.push(Choice {
            id: id.into(),
            name: clean::line(o["name"].as_str().unwrap_or(id), 200),
            means: match o["kind"].as_str() {
                Some("allow_once") => Means::Once,
                Some("allow_always") => Means::Always,
                Some("reject_once") => Means::No,
                Some("reject_always") => Means::Never,
                _ => Means::Unclear,
            },
        });
    }
    let said = p["description"].as_str().map(str::to_string);
    let said = said.unwrap_or_else(|| {
        let text = tool.content().filter_map(|c| c.pointer("/content/text"));
        text.filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n")
    });
    let mut cut = command
        .as_ref()
        .is_some_and(|c| c.chars().count() > MAX_COMMAND);
    cut |= many || paths.len() > MAX_PATHS || edits.iter().any(|e| e.cut);
    let mut detail = clean::exact(&clean::prose(&said), 4000);
    if let Some(dir) = subject["cwd"].as_str() {
        detail = format!("In {}\n{detail}", clean::exact(dir, MAX_PATH));
    }
    // Nothing says what it is about: then all there is.
    if command.is_none() && paths.is_empty() && detail.is_empty() {
        let raw = tool.get("rawInput");
        if !raw.is_null() {
            let raw = raw.to_string();
            cut |= raw.chars().count() > 4000;
            detail = clean::exact(&raw, 4000);
        }
    }
    Ask {
        question: Question {
            goal: None,
            id,
            session: 0,
            chat: String::new(),
            agent: SessionKind::from(agent),
            title,
            detail,
            kind,
            command,
            paths: paths
                .iter()
                .take(MAX_PATHS)
                .map(|p| clean::exact(p, MAX_PATH))
                .collect(),
            edits,
            outside: true,
            choices,
            at: 0,
            shell: String::new(),
            folder: String::new(),
            machine: String::new(),
            cut,
            careful: false,
            reasons: false,
        },
        plain,
        paths,
    }
}

/// The agent's plan as claude's list of things to do. `n` numbers it.
pub fn plan(entries: &Value, n: &str) -> Option<[Value; 2]> {
    let all = entries.as_array()?.iter().take(200);
    let todos: Vec<Value> = all
        .map(|e| {
            let content = clean::line(e["content"].as_str().unwrap_or_default(), MAX_TITLE);
            json!({"content": content, "status": e["status"].as_str().unwrap_or("pending")})
        })
        .collect();
    if todos.is_empty() {
        return None;
    }
    let done = todos.iter().filter(|t| t["status"] == "completed").count();
    let id = format!("plan-{n}");
    let about = format!("{done} of {} done", todos.len());
    Some([
        json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
            {"type": "tool_use", "id": id, "name": "TodoWrite",
             "input": {"todos": todos, "description": about}}]}}),
        json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "is_error": false, "content": ""}]}}),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(v: Value) -> Tool {
        let mut t = Tool {
            id: "t".into(),
            ..Tool::default()
        };
        t.see(&v);
        t
    }

    fn use_of(v: Value) -> (String, Value) {
        let e = tool(v).show(true).unwrap();
        let b = &e["message"]["content"][0];
        (b["name"].as_str().unwrap().into(), b["input"].clone())
    }

    #[test]
    fn tools_have_claudes_names() {
        let (n, i) = use_of(json!({"kind": "execute", "title": "Test",
            "rawInput": {"command": "npm test"}}));
        assert_eq!((n.as_str(), &i["command"]), ("Bash", &json!("npm test")));
        let (n, i) = use_of(json!({"kind": "execute", "title": "`ls -l`"}));
        assert_eq!((n.as_str(), &i["command"]), ("Bash", &json!("ls -l")));
        let (_, i) = use_of(json!({"kind": "execute", "rawInput": {"command": ["rm", "a b"]}}));
        assert_eq!(i["command"], "rm 'a b'");
        let (n, i) = use_of(json!({"kind": "read", "locations": [{"path": "/w/a.rs"}]}));
        assert_eq!((n.as_str(), &i["file_path"]), ("Read", &json!("/w/a.rs")));
        let (n, i) = use_of(json!({"kind": "search", "title": "x", "rawInput": {"pattern": "fn"}}));
        assert_eq!((n.as_str(), &i["pattern"]), ("Grep", &json!("fn")));
        assert_eq!(
            use_of(json!({"title": "Odd\u{1b}[1m", "kind": 7})).0,
            "Tool"
        );
        assert_eq!(use_of(json!(null)).0, "Tool");
    }

    #[test]
    fn whole_files_become_the_lines_that_changed() {
        let old: String = (0..50).map(|n| format!("line {n}\n")).collect();
        let new = old.replace("line 20\n", "line twenty\n");
        let (n, i) = use_of(json!({"kind": "edit", "content": [
            {"type": "diff", "path": "/w/a", "oldText": old, "newText": new}]}));
        assert_eq!(n, "Edit");
        let text = i["new_string"].as_str().unwrap();
        assert_eq!(text.lines().count(), 7, "{text}");
        assert!(old.contains(i["old_string"].as_str().unwrap()));
        assert_eq!(changed("", "a\n"), ("", "a\n"));
        assert_eq!(changed("a\na\n", "a\n"), ("a\na\n", "a\n"));
        let (n, i) = use_of(
            json!({"content": [{"type": "diff", "path": "/w/n", "oldText": null,
            "newText": "hi"}]}),
        );
        assert_eq!((n.as_str(), &i["content"]), ("Write", &json!("hi")));
    }

    #[test]
    fn patches_of_version_two() {
        let patch = "diff --git /w/a /w/a\n--- /w/a\n+++ /w/a\n@@ -1,3 +1,3 @@\n {\n-  x\n+  y\n }\n\
                     @@ -9 +9 @@\n--- old\n+new\n\
                     diff --git /w/b /w/b\n--- /dev/null\n+++ /w/b\n@@ -0,0 +1 @@\n+hi\n";
        let mut t = tool(
            json!({"kind": "edit", "status": "completed", "content": [{"type": "diff",
            "changes": [{"operation": "modify", "path": "/w/a"}, {"operation": "add", "path": "/w/b"},
                {"operation": "delete", "path": "/w/c"}],
            "patch": {"format": "git_patch", "text": patch}}]}),
        );
        let e = t.show(false).unwrap();
        let b = e["message"]["content"].as_array().unwrap();
        assert_eq!(b.len(), 4);
        assert_eq!(b[0]["input"]["old_string"], "{\n  x\n}\n");
        assert_eq!(b[1]["input"]["old_string"], "-- old\n");
        assert_eq!(b[1]["id"], "t/1");
        assert_eq!(b[2]["name"], "Write");
        assert_eq!(b[3]["input"]["file_path"], "/w/c");
        let r = t.end().unwrap();
        assert_eq!(r["message"]["content"].as_array().unwrap().len(), 4);
        assert!(!t.ask().1, "a file is deleted");
    }

    #[test]
    fn an_edit_waits_for_its_lines_and_ends_once() {
        let mut t = tool(json!({"kind": "edit", "status": "in_progress", "title": "Edit a"}));
        assert!(t.show(false).is_none());
        assert!(t.end().is_none());
        t.see(
            &json!({"content": [{"type": "diff", "path": "a", "oldText": "x", "newText": "y"}],
            "title": null}),
        );
        assert!(t.show(false).is_some());
        assert!(t.show(true).is_none(), "once");
        t.see(&json!({"status": "failed"}));
        let r = t.end().unwrap();
        assert_eq!(r["message"]["content"][0]["is_error"], true);
        assert!(t.end().is_none());
        // A command that failed, in the words reviews know.
        let mut t = tool(json!({"kind": "execute", "status": "completed",
            "rawInput": {"command": "x"}, "rawOutput": {"exitCode": 3, "output": "no"}}));
        t.show(false).unwrap();
        let r = t.end().unwrap();
        assert_eq!(r["message"]["content"][0]["content"], "Exit code 3\nno");
        assert_eq!(r["message"]["content"][0]["is_error"], true);
    }

    #[test]
    fn a_question_says_everything() {
        let a = Agent::read("x");
        let options = json!([{"optionId": "a", "name": "Yes", "kind": "allow_once"},
            {"optionId": "a", "name": "Again", "kind": "allow_always"}, {"name": "no id"},
            {"optionId": "z", "kind": "new"}]);
        // It says it reads, and runs a command.
        let t = tool(json!({"kind": "read", "title": "Read a",
            "rawInput": {"command": "cat a; rm\u{202e} b", "path": "a"}}));
        let q = ask("1".into(), a, &t, &json!({"options": options}));
        assert_eq!((q.question.kind, q.plain), (AskKind::Command, false));
        assert_eq!(q.question.command.as_deref(), Some("cat a; rm\\u{202e} b"));
        let means: Vec<_> = q.question.choices.iter().map(|c| c.means).collect();
        assert_eq!(means, [Means::Once, Means::Unclear]);
        // Every path counts, wherever it is named.
        let t = tool(json!({"kind": "edit", "locations": [{"path": "/w/a"}],
            "rawInput": {"filePath": "/etc/x", "target_dir": "d", "content": "file"},
            "content": [{"type": "diff", "path": "/w/b", "newText": "n"}]}));
        let q = ask("1".into(), a, &t, &json!(null));
        assert_eq!(q.paths, ["/w/b", "/w/a", "/etc/x", "d"]);
        assert!(q.plain && q.question.outside && q.question.choices.is_empty());
        // Version 2 has a command without a tool.
        let q = ask(
            "1".into(),
            a,
            &Tool::default(),
            &json!({"title": "Run?",
            "subject": {"type": "command", "command": "make", "cwd": "/w"}, "options": options}),
        );
        assert_eq!(q.question.command.as_deref(), Some("make"));
        assert_eq!(q.question.title, "Run?");
        let t = tool(json!({"kind": "fetch", "title": "Get", "rawInput": {"url": "http://x"}}));
        let q = ask("1".into(), a, &t, &json!({}));
        assert_eq!(q.question.kind, AskKind::Other);
        assert!(q.question.detail.contains("http://x"));
    }

    #[test]
    fn plans_are_lists() {
        let p = json!([{"content": "a", "status": "completed"}, {"content": "b"}]);
        let [e, _] = plan(&p, "1").unwrap();
        assert_eq!(
            e["message"]["content"][0]["input"]["todos"][1]["status"],
            "pending"
        );
        assert!(plan(&json!([]), "1").is_none());
        assert!(plan(&json!("x"), "1").is_none());
    }
}
