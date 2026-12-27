//! Which files a chat wrote, and when. Less than [`super::Chat`] knows, but
//! light enough for every other chat in a folder, and it also knows when a
//! command may have written something that nobody told.

use std::collections::HashMap;

use serde_json::Value;

use super::{shell, str_of};
use crate::ends::inside;

#[derive(Debug, Clone, Default)]
pub struct Wrote {
    root: String,
    /// The last event taken in.
    pub seq: i64,
    /// The last time it wrote to each.
    files: HashMap<String, i64>,
    /// Calls that may have written files, by their id. One without a result
    /// stays: it was stopped in the middle.
    unsure: HashMap<String, i64>,
    /// Edits without a result.
    open: HashMap<String, String>,
}

impl Wrote {
    /// `root`: the folder the agent works in.
    pub fn new(root: &str) -> Wrote {
        Wrote {
            root: root.into(),
            ..Wrote::default()
        }
    }

    /// Take in the event `seq`, stored at `at`.
    pub fn see(&mut self, seq: i64, at: i64, e: &Value) {
        self.seq = seq;
        if e["method"].is_string() {
            return self.see_codex(at, e);
        }
        let blocks = e.pointer("/message/content").and_then(Value::as_array);
        for b in blocks.into_iter().flatten() {
            match str_of(b, "type") {
                "tool_use" => self.begun(at, b),
                "tool_result" => self.ended(at, b, &e["tool_use_result"]),
                _ => {}
            }
        }
        // What a helper does is told after all.
        if let Some(by) = e["parent_tool_use_id"].as_str() {
            self.unsure.remove(by);
        }
    }

    fn begun(&mut self, at: i64, b: &Value) {
        let i = &b["input"];
        let id = str_of(b, "id").to_string();
        let command = str_of(i, "command");
        let may = match str_of(b, "name") {
            "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
                let path = i["file_path"].as_str().or(i["notebook_path"].as_str());
                if let Some(p) = path {
                    self.open.insert(id, p.into());
                }
                return;
            }
            "Bash" => writes(command),
            "PowerShell" => writes(command) && !only_gets(command),
            "Agent" | "Task" => !matches!(str_of(i, "subagent_type"), "Explore" | "Plan"),
            "Workflow" => true,
            _ => false,
        };
        if may {
            self.unsure.insert(id, at);
        }
    }

    /// `more`: what the result says for programs.
    fn ended(&mut self, at: i64, b: &Value, more: &Value) {
        let id = str_of(b, "tool_use_id");
        if let Some(p) = self.open.remove(id) {
            if b["is_error"] != true {
                self.wrote(&p, at);
            }
            return;
        }
        // Claude looks which files its commands changed.
        let diff = &more["bashEditDiff"];
        for list in ["changedFiles", "files"] {
            for f in diff[list].as_array().into_iter().flatten() {
                if let Some(p) = f.as_str().or(f["filePath"].as_str()) {
                    self.wrote(p, at);
                }
            }
        }
        let goes_on = more["backgroundTaskId"].is_string() || more["interrupted"] == true;
        if diff["changedFiles"].is_array() && diff["moreFiles"] == 0 && !goes_on {
            self.unsure.remove(id);
        } else if let Some(t) = self.unsure.get_mut(id) {
            *t = at;
        }
    }

    fn see_codex(&mut self, at: i64, e: &Value) {
        let done = e["method"] == "item/completed";
        if !done && e["method"] != "item/started" {
            return;
        }
        let i = &e["params"]["item"];
        let id = str_of(i, "id").to_string();
        let status = str_of(i, "status");
        let may = match str_of(i, "type") {
            "commandExecution" => {
                let command = match &i["command"] {
                    Value::Array(a) => {
                        let words: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
                        words.join(" ")
                    }
                    c => c.as_str().unwrap_or_default().to_string(),
                };
                writes(shell::unwrap(&command))
            }
            "collabAgentToolCall" => true,
            "fileChange" if done && !matches!(status, "failed" | "declined") => {
                for c in i["changes"].as_array().into_iter().flatten() {
                    let to = c.pointer("/kind/move_path").and_then(Value::as_str);
                    for p in [c["path"].as_str(), to].into_iter().flatten() {
                        self.wrote(p, at);
                    }
                }
                false
            }
            _ => false,
        };
        if done && status == "declined" {
            self.unsure.remove(&id);
        } else if may {
            self.unsure.insert(id, at);
        }
    }

    fn wrote(&mut self, path: &str, at: i64) {
        self.files.insert(inside(path, &self.root), at);
    }

    /// The files it is known to have written to since `from`.
    pub fn files(&self, from: i64) -> impl Iterator<Item = &str> {
        let since = self.files.iter().filter(move |(_, at)| **at >= from);
        since.map(|(p, _)| p.as_str())
    }

    /// Whether it may have written others since `from`.
    pub fn unsure(&self, from: i64) -> bool {
        self.unsure.values().any(|at| *at >= from)
    }
}

/// Whether a command may change files. Tests and builds write only what is
/// left out of a review anyway.
fn writes(command: &str) -> bool {
    let c = shell::read(command, None, "");
    c.before || c.after
}

/// The same for PowerShell's own names.
fn only_gets(command: &str) -> bool {
    const GETS: [&str; 14] = [
        "get-",
        "select-",
        "test-",
        "where-",
        "sort-",
        "measure-",
        "format-",
        "write-output",
        "write-host",
        "out-string",
        "convertfrom-",
        "convertto-",
        "resolve-",
        "dir",
    ];
    let low = command.to_lowercase();
    !low.contains(['>', '{', '('])
        && low
            .split(['|', ';', '\n'])
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .all(|p| GETS.iter().any(|g| p.starts_with(g)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(id: &str, command: &str, result: Option<Value>) -> Vec<Value> {
        let mut v = vec![json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": id, "name": "Bash", "input": {"command": command}}]}})];
        v.extend(result.map(|more| {
            json!({"type": "user", "tool_use_result": more, "message": {"content": [
                {"type": "tool_result", "tool_use_id": id, "content": ""}]}})
        }));
        v
    }

    /// Files and whether there may be more, of events a second apart.
    fn told(events: &[Value], from: i64) -> (Vec<String>, bool) {
        let mut w = Wrote::new("/w");
        for (i, e) in events.iter().enumerate() {
            w.see(i as i64 + 1, i as i64 + 1, e);
        }
        (w.files(from).map(String::from).collect(), w.unsure(from))
    }

    #[test]
    fn what_a_command_wrote_or_may_have() {
        let nothing = || Some(json!({"stdout": ""}));
        let known = json!({"bashEditDiff": {"changedFiles": ["/w/a.txt"], "moreFiles": 0}});
        let more = json!({"bashEditDiff": {"changedFiles": ["/w/a.txt"], "moreFiles": 2}});
        let a = || vec!["a.txt".to_string()];
        let write = "echo x > a.txt";
        for (events, want) in [
            (run("1", "ls && git diff", nothing()), (vec![], false)),
            (run("1", "cargo test", nothing()), (vec![], false)),
            (run("1", write, Some(known)), (a(), false)),
            (run("1", write, Some(more)), (a(), true)),
            (run("1", write, nothing()), (vec![], true)),
            // Stopped in the middle.
            (run("1", "python gen.py", None), (vec![], true)),
        ] {
            assert_eq!(told(&events, 0), want, "{events:?}");
            assert_eq!(told(&events, 9), (vec![], false));
        }
        let codex = |how: &str, status: &str| {
            json!({"method": how, "params": {"item": {"id": "1", "type": "commandExecution",
                "command": "bash -lc 'sed -i s/a/b/ a.txt'", "status": status}}})
        };
        let began = codex("item/started", "inProgress");
        assert!(told(std::slice::from_ref(&began), 0).1);
        assert!(told(&[began.clone(), codex("item/completed", "completed")], 0).1);
        assert!(!told(&[began, codex("item/completed", "declined")], 0).1);
        assert!(only_gets("Get-ChildItem | Select-Object -First 3"));
        assert!(!only_gets("Get-Content a | Set-Content b"));
    }
}
