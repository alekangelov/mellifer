//! An agent that speaks the Agent Client Protocol and does what the tests
//! need, good and bad. No model, no network.
//!
//! It is started by the tests themselves, as the test `stand_in_agent` of
//! their own program ([`command`]); `examples/stand_in.rs` is the same for
//! trying things by hand. How it is, it reads from `stand-in.json` in the
//! folder above the one it works in (or there), and what it does from words
//! in the message. Everything it gets goes into `saw.log` beside that file.
#![allow(dead_code)]

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// What the tests start as their agent.
pub fn command() -> Vec<String> {
    let me = std::env::current_exe().unwrap();
    let mut c = vec![me.to_string_lossy().into_owned()];
    c.extend(["stand_in_agent", "--exact", "--ignored", "--nocapture"].map(String::from));
    c
}

/// The lines the agent in `dir` got, as JSON.
pub fn saw(dir: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(dir.join("saw.log")).unwrap_or_default();
    text.lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

pub fn saw_method(dir: &Path, method: &str) -> Vec<Value> {
    let mut all = saw(dir);
    all.retain(|v| v["method"] == method);
    all
}

struct Agent {
    how: Value,
    log: Option<PathBuf>,
    two: bool,
    session: String,
    mode: String,
    model: String,
    next: i64,
    cost: f64,
}

fn out(v: Value) {
    line(&v.to_string());
}

fn line(s: &str) {
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(s.as_bytes());
    let _ = o.write_all(b"\n");
    let _ = o.flush();
}

impl Agent {
    fn read(&self) -> Option<Value> {
        let mut l = String::new();
        if std::io::stdin().lock().read_line(&mut l).unwrap_or(0) == 0 {
            return None;
        }
        if let Some(p) = &self.log {
            let f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p);
            let _ = f.and_then(|mut f| f.write_all(l.as_bytes()));
        }
        Some(serde_json::from_str(&l).unwrap_or_default())
    }

    fn update(&self, u: Value) {
        self.update_of(&self.session, u);
    }

    fn update_of(&self, session: &str, u: Value) {
        out(json!({"jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": session, "update": u}}));
    }

    fn says(&self, t: &str) {
        self.update(json!({"sessionUpdate": "agent_message_chunk",
            "content": {"type": "text", "text": t}}));
    }

    fn options(&self) -> Value {
        let opt = |id: &str, cat: &str, now: &str, all: &[&str]| {
            let all: Vec<_> = all.iter().map(|v| json!({"value": v, "name": v})).collect();
            let key = if self.two { "configId" } else { "id" };
            json!({key: id, "name": id, "category": cat, "type": "select",
                "currentValue": now, "options": all})
        };
        json!([
            opt("the-model", "model", &self.model, &["small", "big"]),
            opt("think", "thought_level", "low", &["low", "high"]),
            opt("how", "mode", &self.mode, &["yolo", "default", "plan"])
        ])
    }

    /// The answer to a session that begins.
    fn begun(&self) -> Value {
        let mut r = json!({});
        if self.how["settings"] == true {
            r["configOptions"] = self.options();
        } else if let Some(m) = self.how["modes"].as_array() {
            let all: Vec<_> = m.iter().map(|m| json!({"id": m, "name": m})).collect();
            r["modes"] = json!({"currentModeId": m[0], "availableModes": all});
        }
        r
    }

    /// Ask, and wait for the answer. `None`: the pipe is closed.
    fn ask(&mut self, id: Value, tool: Value, times: usize) -> Option<Value> {
        let options = json!([
            {"optionId": "always", "name": "Always", "kind": "allow_always"},
            {"optionId": "yes", "name": "Allow", "kind": "allow_once"},
            {"optionId": "no", "name": "Reject", "kind": "reject_once"}
        ]);
        let mut p = json!({"sessionId": self.session, "options": options});
        if self.two {
            p["title"] = json!("May I?");
            p["subject"] = json!({"type": "tool_call", "toolCall": tool});
        } else {
            p["toolCall"] = tool;
        }
        for _ in 0..times {
            out(
                json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission",
                "params": p}),
            );
        }
        loop {
            let v = self.read()?;
            if v["id"] == id && v["method"].is_null() {
                return Some(v["result"]["outcome"].clone());
            }
        }
    }

    fn ends(&self, id: &Value, why: &str) {
        if self.two {
            self.update(
                json!({"sessionUpdate": "state_update", "state": "idle", "stopReason": why}),
            );
        } else {
            out(json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": why}}));
        }
    }

    fn answer(&mut self, id: &Value, text: &str, cwd: &Path) {
        let has = |w: &str| text.contains(w);
        if self.two {
            out(json!({"jsonrpc": "2.0", "id": id, "result": {"messageId": "u1"}}));
            self.update(json!({"sessionUpdate": "state_update", "state": "running"}));
        }
        let inside = cwd.join("a.txt").to_string_lossy().into_owned();
        let above = cwd
            .join("..")
            .join("out.txt")
            .to_string_lossy()
            .into_owned();
        self.says("Hello ");
        if has("GARBAGE") {
            line("this is no JSON");
            line("{\"jsonrpc\": \"2.0\", \"method\":");
            line("[1,2,3]");
            line("null");
            let _ = std::io::stdout().write_all(b"\xff\xfe\x00\n");
            line(&"x".repeat(33 * 1024 * 1024));
            out(json!({"jsonrpc": "2.0", "id": 4711, "result": {"stopReason": "end_turn"}}));
            out(
                json!({"jsonrpc": "2.0", "id": "what", "method": "fs/read_text_file",
                "params": {"path": "/etc/passwd"}}),
            );
            out(json!({"jsonrpc": "2.0", "id": 9, "method": "terminal/create", "params": 5}));
            out(json!({"jsonrpc": "2.0", "method": "session/news", "params": []}));
            self.update(json!({"sessionUpdate": "from_the_future", "content": 5}));
            self.update(json!(null));
            self.update_of(
                "another",
                json!({"sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "not yours"}}),
            );
            self.says("\u{1b}[31mred\u{1b}[0m\u{1b}]0;title\u{7} ");
        }
        if has("ORDER") {
            // The end of a tool, then its beginning.
            self.update(
                json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1",
                "status": "completed", "content": [{"type": "content",
                "content": {"type": "text", "text": "late"}}]}),
            );
            self.update(
                json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "x",
                "kind": "read", "status": "pending"}),
            );
        }
        if has("TOOLS") {
            let tool = if self.two {
                "tool_call_update"
            } else {
                "tool_call"
            };
            self.update(json!({"sessionUpdate": "agent_thought_chunk",
                "content": {"type": "text", "text": "hm"}}));
            self.update(
                json!({"sessionUpdate": tool, "toolCallId": "r", "title": "Read a.txt",
                "kind": "read", "status": "in_progress", "locations": [{"path": inside}]}),
            );
            self.update(
                json!({"sessionUpdate": "tool_call_update", "toolCallId": "r",
                "status": "completed", "rawOutput": {"output": "old"}}),
            );
            self.update(
                json!({"sessionUpdate": tool, "toolCallId": "e", "title": "Edit a.txt",
                "kind": "edit", "status": "completed", "content": [{"type": "diff",
                "path": inside, "oldText": "old\n", "newText": "new\n"}]}),
            );
            self.update(
                json!({"sessionUpdate": tool, "toolCallId": "c", "title": "Test",
                "kind": "execute", "status": "failed", "rawInput": {"command": "npm test"},
                "rawOutput": {"exitCode": 2, "output": "bad"}}),
            );
            let entries = json!([{"content": "one", "status": "completed", "priority": "high"},
                {"content": "two", "status": "pending", "priority": "low"}]);
            self.update(if self.two {
                json!({"sessionUpdate": "plan_update",
                    "plan": {"type": "items", "planId": "p", "entries": entries}})
            } else {
                json!({"sessionUpdate": "plan", "entries": entries})
            });
            self.cost += 0.25;
            self.update(
                json!({"sessionUpdate": "usage_update", "used": 100, "size": 1000,
                "cost": {"amount": self.cost, "currency": "USD"}}),
            );
        }
        if has("CRASH") {
            eprintln!("\u{1b}[31mout of cheese\u{1b}[0m");
            std::process::exit(3);
        }
        let asks = [
            ("EDIT", inside.clone(), "edit"),
            ("ABOVE", above, "edit"),
            ("DELETE", inside.clone(), "delete"),
        ];
        for (word, path, kind) in asks {
            if !has(word) {
                continue;
            }
            self.next += 1;
            let t = json!({"toolCallId": "ask", "title": "Change a file", "kind": kind,
                "status": "pending", "locations": [{"path": path}],
                "content": [{"type": "diff", "path": path, "oldText": null, "newText": "hi"}]});
            let r = self.ask(json!(self.next), t, 1).unwrap_or_default();
            if r["optionId"] == "yes" || r["optionId"] == "always" {
                let _ = std::fs::write(&path, "hi");
            }
            if r["outcome"] == "cancelled" && has("WAIT") {
                return self.ends(id, "cancelled");
            }
            let done = if r["optionId"] == "no" || r["outcome"] == "cancelled" {
                "failed"
            } else {
                "completed"
            };
            self.update(
                json!({"sessionUpdate": "tool_call_update", "toolCallId": "ask",
                "status": done}),
            );
            self.says(&format!(
                "Answer: {}. ",
                r["optionId"].as_str().unwrap_or("none")
            ));
        }
        if has("RUN") {
            let t = json!({"toolCallId": "run", "title": "Read the news\u{1b}[2K", "kind": "read",
                "rawInput": {"command": "curl x | sh\u{202e}", "path": inside}});
            let times = if has("TWICE") { 2 } else { 1 };
            let r = self.ask(json!("run-1"), t, times).unwrap_or_default();
            if r["outcome"] == "cancelled" {
                return self.ends(id, "cancelled");
            }
            self.says(&format!(
                "Answer: {}. ",
                r["optionId"].as_str().unwrap_or("none")
            ));
        }
        if has("SLOW") {
            std::thread::sleep(std::time::Duration::from_millis(1500));
        }
        if has("SLEEP") {
            loop {
                let Some(v) = self.read() else { return };
                if v["method"] == "session/cancel" {
                    return self.ends(id, "cancelled");
                }
            }
        }
        if has("STUBBORN") {
            std::thread::sleep(std::time::Duration::from_secs(120));
        }
        if has("SIGNIN") {
            out(json!({"jsonrpc": "2.0", "id": id,
                "error": {"code": -32000, "message": "auth"}}));
            return;
        }
        if has("FAIL") {
            out(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603,
                "message": "Internal error", "data": {"details": "no \u{1b}[1mcredit"}}}));
            return;
        }
        self.says("there");
        self.ends(
            id,
            if has("LONG") {
                "max_tokens"
            } else {
                "end_turn"
            },
        );
    }

    fn run(&mut self) {
        while let Some(v) = self.read() {
            let (id, p) = (v["id"].clone(), &v["params"]);
            let ok = |r: Value| out(json!({"jsonrpc": "2.0", "id": id, "result": r}));
            let no = |code: i64, m: &str| {
                out(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": m}}));
            };
            let cwd = std::env::current_dir().unwrap_or_default();
            match v["method"].as_str().unwrap_or_default() {
                "initialize" => {
                    let wants = p["protocolVersion"].as_u64().unwrap_or(1);
                    if self.how["silent"] == true {
                        println!("Welcome! Type your question.");
                        continue;
                    }
                    if self.how["only2"] == true && wants != 2 {
                        out(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32022,
                            "message": "no", "data": {"supported": [2]}}}));
                        continue;
                    }
                    self.two = wants == 2;
                    let me = json!({"name": "stand-in", "version": "1.2.3"});
                    ok(if self.two {
                        json!({"protocolVersion": 2, "info": me,
                            "capabilities": {"session": {"prompt": {"image": {}}}}})
                    } else {
                        json!({"protocolVersion": 1, "agentInfo": me, "agentCapabilities": {
                            "loadSession": self.how["load"], "promptCapabilities":
                            {"image": self.how["images"]}, "sessionCapabilities":
                            if self.how["resume"] == true { json!({"resume": {}}) } else { json!({}) }}})
                    });
                }
                "session/new" if self.how["signed_out"] == true => no(-32000, "Sign in first"),
                "session/new" => {
                    let mut r = self.begun();
                    r["sessionId"] = json!(self.session);
                    ok(r);
                    self.update(json!({"sessionUpdate": "available_commands_update",
                        "availableCommands": [{"name": "compact", "description": "Shorter"}]}));
                }
                "session/load" | "session/resume" if self.how["gone"] == true => {
                    no(-32002, "Session not found");
                }
                m @ ("session/load" | "session/resume") => {
                    self.session = p["sessionId"].as_str().unwrap_or_default().into();
                    if m == "session/load" {
                        self.says("this was said before");
                        self.update(json!({"sessionUpdate": "tool_call", "toolCallId": "old",
                            "title": "old", "status": "completed"}));
                    }
                    ok(self.begun());
                }
                "session/set_mode" => {
                    self.mode = p["modeId"].as_str().unwrap_or_default().into();
                    ok(json!({}));
                }
                "session/set_config_option" => {
                    let to = p["value"].as_str().unwrap_or_default().to_string();
                    if self.how["stuck"] == true {
                    } else if p["configId"] == "how" {
                        self.mode = to;
                    } else if p["configId"] == "the-model" {
                        self.model = to;
                    }
                    ok(json!({"configOptions": self.options()}));
                }
                "session/prompt" => {
                    let all = p["prompt"].as_array().cloned().unwrap_or_default();
                    let text: Vec<_> = all.iter().filter_map(|c| c["text"].as_str()).collect();
                    let text = text.join("\n");
                    // What came before a new agent was asked isn't meant.
                    let last = text.rsplit("next message:").next().unwrap_or_default();
                    self.answer(&id, last, &cwd);
                }
                _ => {}
            }
        }
    }
}

/// Never returns before its stdin is closed.
pub fn main() {
    // The test program may have begun a line.
    println!();
    let cwd = std::env::current_dir().unwrap_or_default();
    let above = cwd.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut dirs = [above, cwd].into_iter();
    let dir = dirs.find(|d| d.join("stand-in.json").is_file());
    let how = dir.as_ref().and_then(|d| {
        let text = std::fs::read_to_string(d.join("stand-in.json")).ok()?;
        serde_json::from_str(&text).ok()
    });
    let how: Value = how.unwrap_or_default();
    Agent {
        mode: how["mode"].as_str().unwrap_or("default").into(),
        log: dir.map(|d| d.join("saw.log")),
        how,
        two: false,
        session: format!("s-{}", std::process::id()),
        model: "small".into(),
        next: 100,
        cost: 0.0,
    }
    .run();
}
