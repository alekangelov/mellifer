//! What an agent is doing right now, read from the events it prints. Only
//! what an event says is told; anything unknown is plain [`Doing::Working`].

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Doing {
    /// At work; the agent didn't say on what.
    #[default]
    Working,
    Thinking,
    /// The answer.
    Writing,
    /// A command.
    Running,
    Editing,
    Reading,
    Searching,
    /// For something else to end before it can begin.
    Waiting,
}

/// A word of a newer version is [`Doing::Working`].
impl<'de> Deserialize<'de> for Doing {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(d)?.as_str() {
            "thinking" => Self::Thinking,
            "writing" => Self::Writing,
            "running" => Self::Running,
            "editing" => Self::Editing,
            "reading" => Self::Reading,
            "searching" => Self::Searching,
            "waiting" => Self::Waiting,
            _ => Self::Working,
        })
    }
}

/// An agent the agent started, while it works.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Helper {
    pub id: String,
    /// What kind it is, "Explore"; empty when it wasn't said.
    #[serde(default)]
    pub name: String,
    /// What it was sent to do.
    #[serde(default)]
    pub task: String,
    #[serde(default)]
    pub doing: Doing,
    #[serde(default)]
    pub target: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    #[serde(default)]
    pub doing: Doing,
    /// The command, file or pattern.
    #[serde(default)]
    pub target: String,
    /// Oldest first.
    #[serde(default)]
    pub helpers: Vec<Helper>,
}

/// A tool call without a result.
#[derive(Debug, Clone)]
struct Open {
    id: String,
    /// The helper that made it.
    by: Option<String>,
    doing: Doing,
    target: String,
}

/// Follows one run or chat.
#[derive(Debug, Clone, Default)]
pub struct Tracker {
    now: Activity,
    open: Vec<Open>,
    /// Helpers whose call has its result already while they work on.
    background: Vec<String>,
    /// Claude's task ids and the helpers they are.
    tasks: Vec<(String, String)>,
}

impl Tracker {
    /// It waits for `what`, or no longer.
    pub fn waits(&mut self, what: Option<&str>) {
        self.now.doing = match what {
            Some(_) => Doing::Waiting,
            None => Doing::Working,
        };
        self.now.target = what.unwrap_or_default().into();
    }
}

/// The longest target or task kept.
const MOST: usize = 160;

fn short(s: &str) -> String {
    let line = s.lines().map(str::trim).find(|l| !l.is_empty());
    crate::remote::printable(line.unwrap_or(""), MOST)
}

/// What a tool of claude's does, by its name.
pub fn tool(name: &str) -> Doing {
    match name {
        "Bash" | "PowerShell" | "BashOutput" | "Monitor" => Doing::Running,
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => Doing::Editing,
        "Read" | "NotebookRead" | "WebFetch" => Doing::Reading,
        "Grep" | "Glob" | "LS" | "WebSearch" | "ToolSearch" => Doing::Searching,
        _ => Doing::Working,
    }
}

fn is_helper_call(name: &str) -> bool {
    // It was called Task before.
    matches!(name, "Agent" | "Task")
}

fn target(name: &str, input: &Value) -> String {
    let keys = [
        "command",
        "file_path",
        "notebook_path",
        "pattern",
        "path",
        "url",
        "query",
    ];
    match keys.iter().find_map(|k| input[k].as_str()) {
        Some(t) => short(t),
        None if tool(name) == Doing::Working => short(name),
        None => String::new(),
    }
}

impl Tracker {
    pub fn now(&self) -> &Activity {
        &self.now
    }

    /// Take in one event, as claude or codex printed it. True if that changed
    /// what is going on.
    pub fn see(&mut self, e: &Value) -> bool {
        let before = self.now.clone();
        if e["method"].is_string() {
            self.see_codex(e);
        } else {
            self.see_claude(e);
        }
        self.now != before
    }

    fn set(&mut self, by: Option<&str>, doing: Doing, target: String) {
        match by {
            None => (self.now.doing, self.now.target) = (doing, target),
            Some(id) => {
                if let Some(h) = self.now.helpers.iter_mut().find(|h| h.id == id) {
                    (h.doing, h.target) = (doing, target);
                }
            }
        }
    }

    fn begin(&mut self, id: &str, by: Option<&str>, doing: Doing, target: String) {
        self.open.retain(|o| o.id != id);
        self.open.push(Open {
            id: id.into(),
            by: by.map(str::to_string),
            doing,
            target: target.clone(),
        });
        self.set(by, doing, target);
    }

    /// Back to another call that is open, or to nothing in particular.
    fn end(&mut self, id: &str) {
        let Some(i) = self.open.iter().position(|o| o.id == id) else {
            return;
        };
        let by = self.open.remove(i).by;
        let next = self.open.iter().rfind(|o| o.by == by);
        let (doing, target) = next.map_or((Doing::Working, String::new()), |o| {
            (o.doing, o.target.clone())
        });
        self.set(by.as_deref(), doing, target);
    }

    fn add_helper(&mut self, id: &str, name: &str, task: &str) {
        if id.is_empty() || self.now.helpers.iter().any(|h| h.id == id) {
            return;
        }
        self.now.helpers.push(Helper {
            id: id.into(),
            name: short(name),
            task: short(task),
            ..Helper::default()
        });
    }

    fn home(&mut self, id: &str) {
        self.now.helpers.retain(|h| h.id != id);
        self.background.retain(|b| b != id);
        self.tasks.retain(|(_, h)| h != id);
        self.open.retain(|o| o.by.as_deref() != Some(id));
    }

    fn see_claude(&mut self, e: &Value) {
        let by = e["parent_tool_use_id"].as_str();
        match e["type"].as_str().unwrap_or_default() {
            "stream_event" => {
                let block = match e.pointer("/event/type").and_then(Value::as_str) {
                    Some("content_block_start") => &e["event"]["content_block"],
                    Some("content_block_delta") => &e["event"]["delta"],
                    _ => return,
                };
                let doing = match block["type"].as_str() {
                    Some("thinking" | "redacted_thinking" | "thinking_delta") => Doing::Thinking,
                    Some("text" | "text_delta") => Doing::Writing,
                    Some("tool_use") => tool(block["name"].as_str().unwrap_or_default()),
                    _ => return,
                };
                self.set(by, doing, String::new());
            }
            "assistant" => {
                for b in content(e) {
                    match b["type"].as_str() {
                        Some("tool_use") => self.claude_call(b, by),
                        // It has arrived; what comes next isn't known.
                        Some("text" | "thinking")
                            if !self.open.iter().any(|o| o.by.as_deref() == by) =>
                        {
                            self.set(by, Doing::Working, String::new());
                        }
                        _ => {}
                    }
                }
            }
            "user" => {
                let r = &e["tool_use_result"];
                let launched =
                    r["isAsync"] == true || r["status"].as_str() == Some("async_launched");
                for b in content(e) {
                    let Some(id) = b["tool_use_id"].as_str() else {
                        continue;
                    };
                    self.end(id);
                    if !self.now.helpers.iter().any(|h| h.id == id) {
                        continue;
                    }
                    if launched {
                        self.background.push(id.into());
                    } else if !self.background.iter().any(|x| x == id) {
                        self.home(id);
                    }
                }
            }
            "system" => self.see_system(e),
            "result" => *self = Tracker::default(),
            _ => {}
        }
    }

    fn claude_call(&mut self, b: &Value, by: Option<&str>) {
        let name = b["name"].as_str().unwrap_or_default();
        let id = b["id"].as_str().unwrap_or_default();
        let input = &b["input"];
        if !is_helper_call(name) {
            return self.begin(id, by, tool(name), target(name, input));
        }
        let task = input["description"].as_str().or(input["prompt"].as_str());
        let kind = input["subagent_type"].as_str().unwrap_or_default();
        self.add_helper(id, kind, task.unwrap_or_default());
        self.begin(id, by, Doing::Working, String::new());
    }

    fn see_system(&mut self, e: &Value) {
        let s = |k: &str| e[k].as_str().unwrap_or_default();
        let task = s("task_id");
        let known = self.tasks.iter().find(|(id, _)| id == task);
        let known = known.map(|(_, h)| h.clone());
        match s("subtype") {
            "thinking_tokens" if e["parent_tool_use_id"].is_null() => {
                self.set(None, Doing::Thinking, String::new());
            }
            // Commands in the background are tasks too.
            "task_started" if s("task_type").contains("agent") && !task.is_empty() => {
                let id = e["tool_use_id"].as_str().unwrap_or(task).to_string();
                self.add_helper(&id, s("subagent_type"), s("description"));
                self.tasks.push((task.into(), id));
            }
            "task_progress" => {
                if let (Some(id), Some(name)) = (known, e["last_tool_name"].as_str())
                    // The helper's own events say more, when there are any.
                    && !self.open.iter().any(|o| o.by.as_ref() == Some(&id))
                {
                    self.set(Some(&id), tool(name), String::new());
                }
            }
            "task_notification" => {
                if let Some(id) = known.or_else(|| Some(e["tool_use_id"].as_str()?.to_string())) {
                    self.home(&id);
                }
            }
            _ => {}
        }
    }

    /// One of codex's messages. Those of a thread it started itself count for
    /// that helper.
    fn see_codex(&mut self, e: &Value) {
        let p = &e["params"];
        let thread = p["threadId"].as_str();
        let by = thread.filter(|t| self.now.helpers.iter().any(|h| h.id == *t));
        let item = &p["item"];
        let id = item["id"].as_str().unwrap_or_default();
        match e["method"].as_str() {
            Some("item/started") => {
                let (doing, target) = codex_item(item);
                self.begin(id, by, doing, target);
                self.codex_helpers(item);
            }
            Some("item/completed") => {
                self.end(id);
                self.codex_helpers(item);
            }
            Some("turn/completed") => match by {
                Some(id) => self.home(id),
                None => *self = Tracker::default(),
            },
            _ => {}
        }
    }

    fn codex_helpers(&mut self, item: &Value) {
        if item["type"] != "collabAgentToolCall" {
            return;
        }
        if item["tool"] == "spawnAgent" && item["status"] != "failed" {
            let new = item["receiverThreadIds"].as_array();
            for id in new.into_iter().flatten().filter_map(Value::as_str) {
                self.add_helper(id, "", item["prompt"].as_str().unwrap_or_default());
            }
        }
        for (id, st) in item["agentsStates"].as_object().into_iter().flatten() {
            let status = st["status"].as_str().unwrap_or_default();
            if matches!(
                status,
                "completed" | "errored" | "shutdown" | "notFound" | "interrupted"
            ) {
                self.home(id);
            }
        }
    }
}

fn content(e: &Value) -> impl Iterator<Item = &Value> {
    let blocks = e.pointer("/message/content").and_then(Value::as_array);
    blocks.into_iter().flatten()
}

fn codex_item(item: &Value) -> (Doing, String) {
    let s = |k: &str| short(item[k].as_str().unwrap_or_default());
    match item["type"].as_str() {
        Some("reasoning" | "plan") => (Doing::Thinking, String::new()),
        Some("agentMessage") => (Doing::Writing, String::new()),
        Some("commandExecution") => {
            let command = match &item["command"] {
                Value::Array(a) => {
                    let words: Vec<_> = a.iter().filter_map(Value::as_str).collect();
                    short(&words.join(" "))
                }
                _ => s("command"),
            };
            // Codex reads and searches with commands, and says which.
            let kinds = item["commandActions"].as_array();
            let mut kinds = kinds.into_iter().flatten().map(|a| a["type"].as_str());
            let first = kinds.next().flatten();
            let same = kinds.all(|k| k == first);
            let doing = match first.filter(|_| same) {
                Some("read") => Doing::Reading,
                Some("search" | "listFiles") => Doing::Searching,
                _ => Doing::Running,
            };
            (doing, command)
        }
        Some("fileChange") => {
            let path = item["changes"][0]["path"].as_str();
            (Doing::Editing, short(path.unwrap_or_default()))
        }
        Some("webSearch") => (Doing::Searching, s("query")),
        Some("mcpToolCall") => (Doing::Working, s("tool")),
        _ => (Doing::Working, String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str, name: &str, input: Value) -> Value {
        json!({"type": "assistant", "parent_tool_use_id": null, "message": {"content": [
            {"type": "tool_use", "id": id, "name": name, "input": input}]}})
    }

    fn result(id: &str) -> Value {
        json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "content": "ok"}]}})
    }

    fn of(mut e: Value, parent: &str) -> Value {
        e["parent_tool_use_id"] = json!(parent);
        e
    }

    fn delta(kind: &str) -> Value {
        json!({"type": "stream_event", "parent_tool_use_id": null,
            "event": {"type": "content_block_delta", "delta": {"type": kind}}})
    }

    #[test]
    fn claude_thinks_writes_and_uses_tools() {
        let mut t = Tracker::default();
        assert_eq!(t.now(), &Activity::default());
        assert!(t.see(&delta("thinking_delta")));
        assert_eq!(t.now().doing, Doing::Thinking);
        assert!(!t.see(&delta("thinking_delta")), "nothing new");
        t.see(&delta("text_delta"));
        assert_eq!(t.now().doing, Doing::Writing);
        t.see(&call("a", "Bash", json!({"command": "cargo test\n&& x"})));
        assert_eq!(t.now().doing, Doing::Running);
        assert_eq!(t.now().target, "cargo test");
        // Two at once: the one still open is told.
        t.see(&call("b", "Read", json!({"file_path": "a.rs"})));
        t.see(&result("b"));
        assert_eq!(t.now().doing, Doing::Running);
        t.see(&result("a"));
        assert_eq!(t.now(), &Activity::default());
        t.see(&call("c", "SomethingNew", json!({})));
        assert_eq!(t.now().doing, Doing::Working);
        assert_eq!(t.now().target, "SomethingNew");
        t.see(&json!({"type": "result"}));
        assert_eq!(t.now(), &Activity::default());
    }

    #[test]
    fn helpers_leave_work_and_come_home() {
        let mut t = Tracker::default();
        let go = |d: &str| json!({"subagent_type": "Explore", "description": d, "prompt": "…"});
        t.see(&call("h1", "Agent", go("Find the login")));
        t.see(&call("h2", "Task", go("Find the logout")));
        assert_eq!(t.now().helpers.len(), 2);
        assert_eq!(t.now().helpers[0].name, "Explore");
        assert_eq!(t.now().helpers[0].task, "Find the login");
        // What a helper does is its own.
        t.see(&of(call("x", "Grep", json!({"pattern": "login"})), "h1"));
        assert_eq!(t.now().doing, Doing::Working);
        assert_eq!(t.now().helpers[0].doing, Doing::Searching);
        assert_eq!(t.now().helpers[0].target, "login");
        t.see(&of(result("x"), "h1"));
        assert_eq!(t.now().helpers[0].doing, Doing::Working);
        t.see(&result("h1"));
        assert_eq!(t.now().helpers.len(), 1);
        assert_eq!(t.now().helpers[0].id, "h2");
        t.see(&result("h2"));
        assert!(t.now().helpers.is_empty());
    }

    #[test]
    fn a_helper_in_the_background_outlives_its_call() {
        let mut t = Tracker::default();
        t.see(&call("h", "Agent", json!({"description": "Look around"})));
        t.see(
            &json!({"type": "system", "subtype": "task_started", "task_id": "t1",
            "tool_use_id": "h", "task_type": "local_agent", "description": "Look around"}),
        );
        let mut r = result("h");
        r["tool_use_result"] = json!({"isAsync": true, "status": "async_launched"});
        t.see(&r);
        assert_eq!(t.now().helpers.len(), 1);
        t.see(
            &json!({"type": "system", "subtype": "task_progress", "task_id": "t1",
            "last_tool_name": "Read"}),
        );
        assert_eq!(t.now().helpers[0].doing, Doing::Reading);
        // A command in the background is no helper.
        t.see(
            &json!({"type": "system", "subtype": "task_started", "task_id": "t2",
            "task_type": "local_bash", "description": "npm run dev"}),
        );
        assert_eq!(t.now().helpers.len(), 1);
        t.see(
            &json!({"type": "system", "subtype": "task_notification", "task_id": "t1",
            "status": "completed"}),
        );
        assert!(t.now().helpers.is_empty());
    }

    #[test]
    fn codex_says_it_in_items() {
        let item =
            |m: &str, v: Value| json!({"method": m, "params": {"threadId": "me", "item": v}});
        let mut t = Tracker::default();
        let think = json!({"type": "reasoning", "id": "1"});
        t.see(&item("item/started", think.clone()));
        assert_eq!(t.now().doing, Doing::Thinking);
        t.see(&item("item/completed", think));
        assert_eq!(t.now().doing, Doing::Working);
        let grep = json!({"type": "commandExecution", "id": "2", "command": "rg x",
            "commandActions": [{"type": "search"}]});
        t.see(&item("item/started", grep.clone()));
        assert_eq!(t.now().doing, Doing::Searching);
        assert_eq!(t.now().target, "rg x");
        t.see(&item("item/completed", grep));
        let spawn = |tool: &str, status: &str| {
            json!({"type": "collabAgentToolCall", "id": "3",
            "tool": tool, "status": "completed", "prompt": "Check the tests",
            "receiverThreadIds": ["sub"], "agentsStates": {"sub": {"status": status}}})
        };
        t.see(&item("item/completed", spawn("spawnAgent", "running")));
        assert_eq!(t.now().helpers[0].task, "Check the tests");
        t.see(
            &json!({"method": "item/started", "params": {"threadId": "sub",
            "item": {"type": "fileChange", "id": "9", "changes": [{"path": "a.rs"}]}}}),
        );
        assert_eq!(t.now().doing, Doing::Working);
        assert_eq!(t.now().helpers[0].doing, Doing::Editing);
        t.see(&item("item/completed", spawn("wait", "completed")));
        assert!(t.now().helpers.is_empty());
        t.see(&json!({"method": "turn/completed", "params": {"threadId": "me"}}));
        assert_eq!(t.now(), &Activity::default());
    }

    #[test]
    fn words_of_a_newer_version_are_plain_work() {
        let a: Activity = serde_json::from_value(json!({"doing": "juggling"})).unwrap();
        assert_eq!(a, Activity::default());
        let a = Activity {
            doing: Doing::Reading,
            ..Activity::default()
        };
        let v = serde_json::to_value(&a).unwrap();
        assert_eq!(v["doing"], "reading");
        assert_eq!(serde_json::from_value::<Activity>(v).unwrap(), a);
    }
}
