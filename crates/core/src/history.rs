//! Chats that claude and codex kept themselves, read from their own files and
//! turned into the events we store. Neither format is promised to anybody:
//! what isn't known is counted and passed over, and nothing stops the reading.
//!
//! Lines only ever get added to such a file, so what a line becomes depends on
//! the lines before it alone: reading a file that has grown gives the same
//! events as before and the new ones after them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::SessionKind;
use crate::attention::clean_line;
use crate::said::USER_MESSAGE;

/// The `type` of our own remarks in a chat that was brought in.
pub const IMPORTED: &str = "mellifer_imported";

/// What one string of a tool may take. The rest stays in the agent's file.
const MAX_TEXT: usize = 200_000;
/// Calls that wait for their answer, and messages that may come a second time.
const MAX_WAITING: usize = 2_000;
const TWICE: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// Seconds. That of the event before it when the line says nothing.
    pub at: i64,
    pub json: String,
}

/// How much of a file was understood.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Count {
    pub lines: u64,
    /// Of a kind we have never heard of.
    pub unknown: u64,
    /// Not JSON, cut off, or too long.
    pub broken: u64,
}

impl Count {
    pub fn add(&mut self, o: Count) {
        self.lines += o.lines;
        self.unknown += o.unknown;
        self.broken += o.broken;
    }
}

/// What a file says about the chat in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct About {
    /// The agent's own name for the chat, which it can go on with.
    pub id: Option<String>,
    pub cwd: Option<String>,
    pub first_at: i64,
    pub last_at: i64,
    /// Not a chat of the user: a script's, a helper's, or our own.
    pub not_theirs: bool,
    /// The agent hasn't finished its last answer.
    pub open: bool,
    entered: bool,
    named: Option<String>,
    guessed: Option<String>,
    asked: Option<String>,
}

impl About {
    pub fn title(&self) -> String {
        [&self.named, &self.guessed, &self.asked]
            .into_iter()
            .flatten()
            .next()
            .cloned()
            .unwrap_or_default()
    }
}

/// Reads one file, line by line.
pub struct Reader {
    kind: SessionKind,
    made: Vec<Event>,
    pub about: About,
    pub count: Count,
    seen: HashSet<u64>,
    /// Codex: calls without an answer yet.
    calls: HashMap<String, Value>,
    /// Codex: calls that are told already.
    told: HashSet<String>,
    /// Codex says most things twice: who, from where, what.
    twice: VecDeque<(bool, bool, u64)>,
}

fn hash(t: &str) -> u64 {
    let mut h = DefaultHasher::new();
    t.hash(&mut h);
    h.finish()
}

/// Seconds since 1970 of `2026-12-27T03:20:42.123Z`.
pub fn seconds(t: &str) -> Option<i64> {
    let n = |a: usize, b: usize| t.get(a..b)?.parse::<i64>().ok();
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let (h, min, s) = (n(11, 13)?, n(14, 16)?, n(17, 19)?);
    if !(1970..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days from the civil date, with years that begin in March.
    let y = if m <= 2 { y - 1 } else { y };
    let of_year = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let of_era = (y % 400) * 365 + (y % 400) / 4 - (y % 400) / 100 + of_year;
    let days = y / 400 * 146_097 + of_era - 719_468;
    Some(days * 86_400 + h * 3600 + min * 60 + s)
}

/// Where a text is cut.
fn end(t: &str) -> usize {
    if t.len() <= MAX_TEXT {
        return t.len();
    }
    let end = (0..=MAX_TEXT).rev().find(|i| t.is_char_boundary(*i));
    end.unwrap_or(0)
}

fn cut(t: &str) -> String {
    if t.len() <= MAX_TEXT {
        return t.to_string();
    }
    let end = end(t);
    format!(
        "{}\n[{} more bytes are only in the agent's own file]",
        &t[..end],
        t.len() - end
    )
}

/// `v` with nothing in it that is very long.
fn trim(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(cut(s)),
        Value::Array(a) => a.iter().map(trim).collect(),
        Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), trim(v))).collect(),
        v => v.clone(),
    }
}

/// `t` without every `<tag …>…</tag>`.
fn without(t: &str, tag: &str) -> String {
    let (open, close) = (format!("<{tag}"), format!("</{tag}>"));
    let mut out = String::with_capacity(t.len());
    let mut rest = t;
    while let Some(a) = rest.find(&open) {
        let (before, tagged) = rest.split_at(a);
        out.push_str(before);
        if tagged[open.len()..].starts_with(['>', ' ', '\n']) {
            // Without an end here there is none for those after it: looking
            // again for each of them would take forever.
            let Some(n) = tagged.find(&close) else {
                rest = tagged;
                break;
            };
            rest = &tagged[n + close.len()..];
        } else {
            out.push_str(&open);
            rest = &tagged[open.len()..];
        }
    }
    out + rest
}

/// What is between `<tag>` and `</tag>`.
fn inside<'a>(t: &'a str, tag: &str) -> Option<&'a str> {
    let rest = t.split_once(&format!("<{tag}>"))?.1;
    Some(rest.split_once(&format!("</{tag}>"))?.0.trim())
}

/// What claude puts around the user's words.
const CLAUDE_TAGS: &[&str] = &[
    "system-reminder",
    "local-command-caveat",
    "local-command-stdout",
    "local-command-stderr",
    "bash-stdout",
    "bash-stderr",
    "task-notification",
    "ide_opened_file",
    "ide_selection",
    "ide_diagnostics",
    "command-message",
];

/// The same for codex.
const CODEX_TAGS: &[&str] = &[
    "environment_context",
    "user_instructions",
    "INSTRUCTIONS",
    "permissions",
    "collaboration_mode",
    "turn_aborted",
    "skill",
    "subagent_notification",
    "user_shell_command",
    "image",
];

const INTERRUPTED: &str = "[Request interrupted by user";

fn untagged(t: &str, tags: &[&str]) -> String {
    let mut t = t.to_string();
    if t.contains('<') {
        for tag in tags {
            t = without(&t, tag);
        }
    }
    t.trim().to_string()
}

/// What the user really wrote.
fn claude_user(t: &str) -> String {
    if let Some(name) = inside(t, "command-name") {
        let args = inside(t, "command-args").unwrap_or_default();
        return format!("{name} {args}").trim().to_string();
    }
    if let Some(run) = inside(t, "bash-input") {
        return format!("! {run}");
    }
    let t = untagged(t, CLAUDE_TAGS);
    if t.starts_with(INTERRUPTED) {
        return String::new();
    }
    t
}

fn codex_user(t: &str) -> String {
    if t.trim_start().starts_with("# AGENTS.md instructions") {
        return String::new();
    }
    untagged(t, CODEX_TAGS)
}

/// The words in claude's or codex's `content`, a string or a list of parts.
fn words(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(a) => {
            let parts = a.iter().filter_map(|b| match b["type"].as_str() {
                Some("image" | "input_image" | "local_image") => Some("[picture]"),
                Some("document") => Some("[file]"),
                _ => b["text"].as_str(),
            });
            parts.collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
}

/// Lines claude writes for itself.
const CLAUDE_OWN: &[&str] = &[
    "agent-color",
    "agent-name",
    "agent-setting",
    "attribution-snapshot",
    "bridge-session",
    "content-replacement",
    "file-history-delta",
    "file-history-snapshot",
    "last-prompt",
    "mode",
    "permission-mode",
    "pr-link",
    "progress",
    "queue-operation",
    "result",
    "summary",
    "tag",
    "task-summary",
    "worktree-state",
];

/// Events of codex that say nothing about the conversation, or say again what
/// another line says.
const CODEX_OWN: &[&str] = &[
    "agent_message_content_delta",
    "agent_reasoning",
    "agent_reasoning_raw_content",
    "agent_reasoning_section_break",
    "background_event",
    "context_compacted",
    "deprecation_notice",
    "entered_review_mode",
    "exec_command_begin",
    "exited_review_mode",
    "image_generation_begin",
    "image_generation_end",
    "item_started",
    "mcp_startup_complete",
    "mcp_startup_update",
    "mcp_tool_call_begin",
    "model_reroute",
    "patch_apply_begin",
    "plan_update",
    "session_configured",
    "stream_error",
    "sub_agent_activity",
    "terminal_interaction",
    "thread_goal_updated",
    "thread_name_updated",
    "thread_settings_applied",
    "token_count",
    "turn_diff",
    "view_image_tool_call",
    "warning",
    "web_search_begin",
    "web_search_end",
];

const SUMMED_UP: &str = "The agent summed up what came before, to make room.";

impl Reader {
    pub fn new(kind: SessionKind) -> Self {
        Self {
            kind,
            made: Vec::new(),
            about: About::default(),
            count: Count::default(),
            seen: HashSet::new(),
            calls: HashMap::new(),
            told: HashSet::new(),
            twice: VecDeque::new(),
        }
    }

    /// The events since this was last asked.
    pub fn take(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.made)
    }

    /// A line that was too long to be read.
    pub fn too_long(&mut self) {
        self.count.lines += 1;
        self.count.broken += 1;
    }

    pub fn line(&mut self, raw: &[u8]) {
        let raw = raw.trim_ascii();
        if raw.is_empty() {
            return;
        }
        self.count.lines += 1;
        let v = match serde_json::from_slice::<Value>(raw) {
            Ok(v) if v.is_object() => v,
            _ => {
                self.count.broken += 1;
                return;
            }
        };
        if let Some(at) = v["timestamp"].as_str().and_then(seconds) {
            if self.about.first_at == 0 {
                self.about.first_at = at;
            }
            self.about.last_at = self.about.last_at.max(at);
        }
        let known = match self.kind {
            SessionKind::Codex => self.codex(&v),
            _ => self.claude(&v),
        };
        if !known {
            self.count.unknown += 1;
        }
    }

    fn put(&mut self, v: Value) {
        self.made.push(Event {
            at: self.about.last_at,
            json: v.to_string(),
        });
    }

    fn note(&mut self, text: &str) {
        self.put(json!({"type": IMPORTED, "text": text}));
    }

    fn user(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.about.asked.is_none() {
            let t = crate::session::title_from(text);
            self.about.asked = Some(clean_line(&t)).filter(|t| !t.is_empty());
        }
        self.about.open = true;
        self.put(json!({"type": USER_MESSAGE, "text": cut(text), "attachments": []}));
    }

    // ---- claude ----

    fn claude(&mut self, v: &Value) -> bool {
        let a = &mut self.about;
        if a.id.is_none() {
            a.id = v["sessionId"].as_str().map(str::to_string);
        }
        if a.cwd.is_none() {
            a.cwd = v["cwd"].as_str().map(str::to_string);
        }
        // How it began says whose it is: a chat of the user's own that went on
        // through a program (as Mellifer does) stays theirs.
        if let (false, Some(e)) = (a.entered, v["entrypoint"].as_str()) {
            a.entered = true;
            a.not_theirs |= e.starts_with("sdk");
        }
        let kind = v["type"].as_str().unwrap_or_default();
        if kind == "custom-title" || kind == "ai-title" {
            let t = v["customTitle"].as_str().or(v["aiTitle"].as_str());
            let t = t.map(clean_line).filter(|t| !t.is_empty());
            let place = match kind {
                "custom-title" => &mut a.named,
                _ => &mut a.guessed,
            };
            *place = t.or(place.take());
            return true;
        }
        // The same line again, in a chat that went on from another.
        if let Some(id) = v["uuid"].as_str()
            && !self.seen.insert(hash(id))
        {
            return true;
        }
        // What helpers do is not part of the conversation.
        let aside = v["isSidechain"] == true || v["isMeta"] == true;
        match kind {
            "user" | "assistant" if aside => {}
            "user" if v["isCompactSummary"] == true => self.note(SUMMED_UP),
            "user" => self.claude_said(&v["message"]["content"]),
            "assistant" => self.claude_answer(v),
            "attachment" => {
                let q = &v["attachment"];
                let prompt = matches!(q["commandMode"].as_str(), None | Some("prompt"));
                if !aside && q["type"] == "queued_command" && prompt {
                    let t = claude_user(&words(&q["prompt"]));
                    self.user(&t);
                }
            }
            "system" => {
                if v["subtype"] == "turn_duration" {
                    self.about.open = false;
                }
            }
            k => return CLAUDE_OWN.contains(&k),
        }
        true
    }

    fn claude_said(&mut self, content: &Value) {
        let parts = content.as_array().map(Vec::as_slice).unwrap_or_default();
        let results: Vec<Value> = parts
            .iter()
            .filter(|b| b["type"] == "tool_result")
            .map(|b| {
                json!({
                    "type": "tool_result",
                    "tool_use_id": b["tool_use_id"],
                    "is_error": b["is_error"] == true,
                    "content": cut(&words(&b["content"])),
                })
            })
            .collect();
        if !results.is_empty() {
            self.put(json!({"type": "user", "message": {"role": "user", "content": results}}));
        }
        let text = match content {
            Value::String(s) => claude_user(s),
            _ => {
                let each = parts.iter().filter(|b| b["type"] != "tool_result");
                let each = each.map(|b| claude_user(&words(&json!([b]))));
                let each: Vec<String> = each.filter(|t| !t.is_empty()).collect();
                each.join("\n")
            }
        };
        if text.is_empty() && words(content).contains(INTERRUPTED) {
            self.about.open = false;
        }
        self.user(&text);
    }

    fn claude_answer(&mut self, v: &Value) {
        let m = &v["message"];
        if v["isApiErrorMessage"] == true {
            let t = clean_line(&words(&m["content"]));
            self.about.open = false;
            if !t.is_empty() {
                self.note(&t);
            }
            return;
        }
        // Claude's own filler, not an answer.
        if m["model"] == "<synthetic>" {
            return;
        }
        let blocks: Vec<Value> = match &m["content"] {
            Value::String(s) => vec![json!({"type": "text", "text": cut(s)})],
            c => c
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|b| match b["type"].as_str()? {
                    "text" => Some(json!({"type": "text", "text": cut(b["text"].as_str()?)})),
                    "tool_use" | "server_tool_use" => Some(json!({
                        "type": "tool_use", "id": b["id"], "name": b["name"],
                        "input": trim(&b["input"]),
                    })),
                    _ => None,
                })
                .collect(),
        };
        if let Some(stop) = m["stop_reason"].as_str() {
            self.about.open = stop == "tool_use";
        }
        if !blocks.is_empty() {
            self.put(json!({"type": "assistant",
                "message": {"role": "assistant", "content": blocks}}));
        }
    }

    // ---- codex ----

    fn codex(&mut self, v: &Value) -> bool {
        // The first files had the parts of the conversation bare.
        let (kind, p) = match v["type"].as_str() {
            Some(k) if v["payload"].is_object() => (k, &v["payload"]),
            Some(_) => ("response_item", v),
            None if v["id"].is_string() => ("session_meta", v),
            None => return v["record_type"].is_string(),
        };
        match kind {
            "session_meta" => {
                let a = &mut self.about;
                // One that goes on from another has the other's line as well.
                if a.id.is_none() {
                    a.id = p["id"].as_str().map(str::to_string);
                    a.cwd = p["cwd"].as_str().map(str::to_string).or(a.cwd.take());
                    let by = p["originator"].as_str().unwrap_or_default();
                    let from = &p["source"];
                    a.not_theirs = by.eq_ignore_ascii_case("mellifer")
                        || matches!(from.as_str(), Some("exec" | "mcp"))
                        || !from["subagent"].is_null()
                        || !from["internal"].is_null()
                        || p["thread_source"] == "subagent";
                }
            }
            "turn_context" => {
                if self.about.cwd.is_none() {
                    self.about.cwd = p["cwd"].as_str().map(str::to_string);
                }
            }
            "compacted" => self.note(SUMMED_UP),
            "event_msg" => return self.codex_event(p),
            "response_item" => return self.codex_item(p),
            "world_state" | "inter_agent_communication" | "inter_agent_communication_metadata" => {}
            _ => return false,
        }
        true
    }

    /// Codex writes a message as what it sent and as what it showed. True for
    /// the second of the two.
    fn again(&mut self, mine: bool, shown: bool, text: &str) -> bool {
        let h = hash(text);
        let other = |x: &(bool, bool, u64)| *x == (mine, !shown, h);
        if let Some(i) = self.twice.iter().position(other) {
            self.twice.remove(i);
            return true;
        }
        self.twice.push_back((mine, shown, h));
        if self.twice.len() > TWICE {
            self.twice.pop_front();
        }
        false
    }

    fn codex_text(&mut self, mine: bool, shown: bool, text: &str) {
        let text = match mine {
            true => codex_user(text),
            false => text.trim().to_string(),
        };
        if text.is_empty() || self.again(mine, shown, &text) {
            return;
        }
        if mine {
            return self.user(&text);
        }
        self.item(json!({"type": "agentMessage", "text": cut(&text)}));
    }

    fn item(&mut self, item: Value) {
        self.put(json!({"method": "item/completed", "params": {"item": item}}));
    }

    /// A tool that isn't a command or a change of files.
    fn tool(&mut self, id: &str, name: &str, input: Value, answer: &str, failed: bool) {
        self.put(
            json!({"type": "assistant", "message": {"role": "assistant", "content": [
            {"type": "tool_use", "id": id, "name": name, "input": input}]}}),
        );
        self.put(
            json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": id, "is_error": failed,
             "content": cut(answer)}]}}),
        );
    }

    fn turn(&mut self, how: &str) {
        self.about.open = false;
        self.put(json!({"method": "turn/completed", "params": {"turn": {"status": how}}}));
    }

    /// True the first time `id` is told of.
    fn first(&mut self, id: &str) -> bool {
        self.calls.remove(id);
        id.is_empty() || self.told.insert(id.to_string())
    }

    fn codex_event(&mut self, p: &Value) -> bool {
        let id = p["call_id"].as_str().unwrap_or_default();
        let message = p["message"].as_str().unwrap_or_default();
        match p["type"].as_str().unwrap_or_default() {
            "user_message" => self.codex_text(true, true, message),
            "agent_message" => self.codex_text(false, true, message),
            "task_started" | "turn_started" => self.about.open = true,
            "task_complete" | "turn_complete" => self.turn("completed"),
            "turn_aborted" => self.turn("interrupted"),
            "error" => {
                let t = clean_line(message);
                if !t.is_empty() {
                    self.note(&t);
                }
            }
            "thread_rolled_back" => {
                let what = match p["num_turns"].as_u64().unwrap_or(1) {
                    1 => "your last message and the answer".to_string(),
                    n => format!("your last {n} messages and their answers"),
                };
                self.note(&format!(
                    "You went back here: the agent doesn't know {what} any more."
                ));
            }
            "patch_apply_end" => {
                if self.first(id) {
                    self.changed(id, &p["changes"], p["success"] != false);
                }
            }
            "exec_command_end" => {
                if self.first(id) {
                    let out = p["aggregated_output"].as_str().or(p["stdout"].as_str());
                    let out = out.unwrap_or_default();
                    self.ran(id, &p["command"], out, &p["exit_code"], true);
                }
            }
            "mcp_tool_call_end" => {
                if self.first(id) {
                    let i = &p["invocation"];
                    let r = &p["result"];
                    let ok = if r["Ok"].is_null() { r } else { &r["Ok"] };
                    let failed = !r["Err"].is_null() || ok["isError"] == true;
                    let text = match r["Err"].as_str() {
                        Some(e) => e.to_string(),
                        None => words(&ok["content"]),
                    };
                    let name = named(&i["server"], &i["tool"]);
                    self.tool(id, &name, trim(&i["arguments"]), &text, failed);
                }
            }
            "item_completed" => return self.codex_done(&p["item"]),
            k => return CODEX_OWN.contains(&k),
        }
        true
    }

    /// A finished part of a turn, as newer versions of codex keep it.
    fn codex_done(&mut self, i: &Value) -> bool {
        let id = i["id"].as_str().unwrap_or_default();
        let ok = !matches!(i["status"].as_str(), Some("failed" | "declined"));
        match i["type"].as_str().unwrap_or_default() {
            "UserMessage" => self.codex_text(true, true, &words(&i["content"])),
            "AgentMessage" => self.codex_text(false, true, &words(&i["content"])),
            "Plan" => self.codex_text(false, true, i["text"].as_str().unwrap_or_default()),
            "CommandExecution" => {
                if self.first(id) {
                    let out = i["aggregated_output"].as_str().unwrap_or_default();
                    self.ran(id, &i["command"], out, &i["exit_code"], ok);
                }
            }
            "FileChange" => {
                if self.first(id) {
                    self.changed(id, &i["changes"], ok);
                }
            }
            "McpToolCall" => {
                if self.first(id) {
                    let name = named(&i["server"], &i["tool"]);
                    let text = words(&i["result"]["content"]);
                    let failed = !ok || !i["error"].is_null();
                    self.tool(id, &name, trim(&i["arguments"]), &text, failed);
                }
            }
            "WebSearch" => {
                if self.first(id) {
                    self.tool(id, "Web search", json!({"pattern": i["query"]}), "", false);
                }
            }
            "ContextCompaction" => self.note(SUMMED_UP),
            "Reasoning"
            | "HookPrompt"
            | "FunctionCallOutput"
            | "DynamicToolCall"
            | "CollabAgentToolCall"
            | "SubAgentActivity"
            | "ImageView"
            | "Extension"
            | "ImageGeneration"
            | "EnteredReviewMode"
            | "ExitedReviewMode" => {}
            _ => return false,
        }
        true
    }

    fn codex_item(&mut self, p: &Value) -> bool {
        let id = p["call_id"].as_str().or(p["id"].as_str());
        let id = id.unwrap_or_default();
        match p["type"].as_str().unwrap_or_default() {
            "message" => match p["role"].as_str() {
                Some("user") => {
                    // Its parts are separate: some are codex's own.
                    let parts = p["content"].as_array().into_iter().flatten();
                    let parts = parts.filter_map(|b| b["text"].as_str()).map(codex_user);
                    let text: Vec<String> = parts.filter(|t| !t.is_empty()).collect();
                    self.codex_text(true, false, &text.join("\n"));
                }
                Some("assistant") => self.codex_text(false, false, &words(&p["content"])),
                _ => {}
            },
            "function_call" | "custom_tool_call" | "local_shell_call" => {
                if self.calls.len() < MAX_WAITING && !self.told.contains(id) {
                    self.calls.insert(id.to_string(), trim(p));
                }
            }
            "function_call_output" | "custom_tool_call_output" => {
                if let Some(call) = self.calls.remove(id) {
                    self.told.insert(id.to_string());
                    self.called(id, &call, &p["output"]);
                }
            }
            "web_search_call" => {
                if let Some(q) = p["action"]["query"].as_str() {
                    let id = format!("search-{}", self.count.lines);
                    self.tool(&id, "Web search", json!({"pattern": q}), "", false);
                }
            }
            "reasoning"
            | "ghost_snapshot"
            | "compaction"
            | "compaction_summary"
            | "context_compaction"
            | "compaction_trigger"
            | "tool_search_call"
            | "tool_search_output"
            | "image_generation_call"
            | "additional_tools"
            | "agent_message"
            | "other" => {}
            _ => return false,
        }
        true
    }

    fn called(&mut self, id: &str, call: &Value, output: &Value) {
        let name = call["name"].as_str().unwrap_or("shell");
        let args: Value = call["arguments"]
            .as_str()
            .and_then(|a| serde_json::from_str(a).ok())
            .unwrap_or_default();
        let (text, code) = answered(output);
        let written = call["input"].as_str().or(args["input"].as_str());
        if name == "apply_patch" {
            let ok = code.as_i64().unwrap_or(0) == 0;
            return self.changes(id, patched(written.unwrap_or_default()), ok);
        }
        let command = [&args["command"], &args["cmd"], &call["action"]["command"]];
        if let Some(c) = command.into_iter().find(|c| !c.is_null()) {
            return self.ran(id, c, &text, &code, true);
        }
        // Keys for a command that runs, and its own to-do list.
        if matches!(name, "write_stdin" | "update_plan") {
            return;
        }
        let input = match &args {
            Value::Null => json!({"input": written}),
            a => a.clone(),
        };
        self.tool(id, &clean_line(name), input, &text, false);
    }

    fn ran(&mut self, id: &str, command: &Value, output: &str, code: &Value, ok: bool) {
        self.item(json!({
            "type": "commandExecution",
            "id": id,
            "command": spoken(command),
            "aggregatedOutput": cut(output),
            "exitCode": code,
            "status": if ok { "completed" } else { "failed" },
        }));
    }

    /// Changes as `{path: {add|delete|update: …}}`, or with a `type` inside.
    fn changed(&mut self, id: &str, changes: &Value, ok: bool) {
        let mut out = Vec::new();
        for (path, c) in changes.as_object().into_iter().flatten() {
            let tag = c["type"].as_str().or_else(|| {
                let first = c.as_object()?.keys().next()?;
                Some(first.as_str())
            });
            let tag = tag.unwrap_or_default();
            let body = if c["type"].is_string() { c } else { &c[tag] };
            let (kind, sign) = match tag {
                "add" => ("add", "+"),
                "delete" => ("delete", "-"),
                _ => ("update", ""),
            };
            let diff = match body["unified_diff"].as_str() {
                Some(d) => d.to_string(),
                None => signed(body["content"].as_str().unwrap_or_default(), sign),
            };
            out.push(json!({"path": path, "kind": kind, "diff": cut(&diff)}));
        }
        self.changes(id, out, ok);
    }

    fn changes(&mut self, id: &str, changes: Vec<Value>, ok: bool) {
        if !changes.is_empty() {
            let status = if ok { "completed" } else { "failed" };
            self.item(json!({"type": "fileChange", "id": id, "status": status,
                "changes": changes}));
        }
    }
}

fn signed(text: &str, sign: &str) -> String {
    text.lines().map(|l| format!("{sign}{l}\n")).collect()
}

fn named(server: &Value, tool: &Value) -> String {
    let part = |v: &Value| clean_line(v.as_str().unwrap_or_default());
    match (part(server), part(tool)) {
        (s, t) if s.is_empty() => t,
        (s, t) => format!("{s}: {t}"),
    }
}

/// A command as a person would type it: without the shell that ran it.
fn spoken(c: &Value) -> String {
    let Some(parts) = c.as_array() else {
        return cut(c.as_str().unwrap_or_default());
    };
    let parts: Vec<&str> = parts.iter().filter_map(Value::as_str).collect();
    match parts[..] {
        [_, "-lc" | "-c" | "-Command", what] | [_, "-NoProfile", "-Command", what] => cut(what),
        _ => cut(&parts.join(" ")),
    }
}

/// What a call gave back and how the command ended, as far as it is told.
fn answered(output: &Value) -> (String, Value) {
    let text = match output {
        // Older versions wrap it once more.
        Value::String(s) if s.starts_with('{') => match serde_json::from_str::<Value>(s) {
            Ok(v) if v["output"].is_string() => {
                let text = v["output"].as_str().unwrap_or_default().to_string();
                return (text, v["metadata"]["exit_code"].clone());
            }
            _ => s.clone(),
        },
        Value::Object(_) => match output["content"].as_str() {
            Some(t) => t.to_string(),
            None => words(&output["content_items"]),
        },
        o => words(o),
    };
    let code = text.lines().take(6).find_map(|l| {
        let n = l
            .strip_prefix("Exit code: ")
            .or(l.strip_prefix("Process exited with code "))?;
        n.trim().parse::<i64>().ok()
    });
    let text = match text.split_once("\nOutput:\n") {
        Some((_, rest)) if code.is_some() => rest.to_string(),
        _ => text,
    };
    (text, code.map_or(Value::Null, Value::from))
}

/// The files in a patch in codex's own format.
fn patched(patch: &str) -> Vec<Value> {
    let mut out: Vec<(String, &str, String)> = Vec::new();
    for l in patch.lines() {
        let file = [
            ("*** Add File: ", "add"),
            ("*** Update File: ", "update"),
            ("*** Delete File: ", "delete"),
        ];
        let file = file
            .iter()
            .find_map(|(p, k)| Some((l.strip_prefix(p)?.trim(), *k)));
        if let Some((path, kind)) = file {
            out.push((path.to_string(), kind, String::new()));
        } else if !l.starts_with("*** ")
            && let Some((_, _, diff)) = out.last_mut()
        {
            diff.push_str(l);
            diff.push('\n');
        }
    }
    out.into_iter()
        .map(|(path, kind, diff)| json!({"path": path, "kind": kind, "diff": cut(&diff)}))
        .collect()
}

/// The one thing Mellifer puts before the user's words in a chat that goes on.
const TOLD: &str = "(You work in a copy of the project";

/// What was said in a chat here, to tell from the agent's file what was said
/// elsewhere. A text counts as often as it was said.
#[derive(Default)]
pub struct Ours {
    said: HashMap<(char, String), VecDeque<i64>>,
    /// Messages with files, which the agent gets in other words.
    loose: Vec<(i64, String)>,
    /// The last answer here came to its end.
    ended: bool,
    /// What was judged last was said elsewhere.
    elsewhere: bool,
    /// The last event that is in the file as well.
    pub last: i64,
}

impl Ours {
    /// An event of the chat, in their order.
    pub fn add(&mut self, seq: i64, json: &str) {
        let Ok(e) = serde_json::from_str::<Value>(json) else {
            return;
        };
        if e["type"] == USER_MESSAGE {
            self.ended = false;
            if e["attachments"].as_array().is_some_and(|a| !a.is_empty()) {
                let t = e["text"].as_str().unwrap_or_default();
                return self.loose.push((seq, same(t)));
            }
        }
        self.ended |= e["type"] == "result" || e["method"] == "turn/completed";
        for k in keys(&e) {
            self.said.entry(k).or_default().push_back(seq);
        }
    }

    /// Whether an event of the file, asked in their order, was not said here.
    pub fn is_new(&mut self, json: &str) -> bool {
        let e: Value = serde_json::from_str(json).unwrap_or_default();
        let keys = keys(&e);
        // Remarks go with what they are about.
        if keys.is_empty() {
            return self.elsewhere;
        }
        let mut new = false;
        for k in keys {
            new |= match self.find(&k) {
                Some(seq) => {
                    self.last = self.last.max(seq);
                    false
                }
                // Not every tool has the same name in the file. After an
                // answer that ended, all of it is here.
                None => !(k.0 == 't' && self.ended && !self.elsewhere),
            };
        }
        self.elsewhere = new;
        new
    }

    fn find(&mut self, k: &(char, String)) -> Option<i64> {
        if let Some(all) = self.said.get_mut(k)
            && let Some(seq) = all.pop_front()
        {
            return Some(seq);
        }
        if k.0 != 'u' {
            return None;
        }
        if k.1.starts_with(TOLD) {
            let mut all = self.said.iter_mut();
            let of = all.find(|(o, at)| o.0 == 'u' && !at.is_empty() && k.1.ends_with(&o.1));
            if let Some((_, at)) = of {
                return at.pop_front();
            }
        }
        let files = ["[picture]", "[file]", "<attached-file "];
        let files = files.iter().any(|f| k.1.contains(f));
        let is = |t: &str| k.1 == t || (files && k.1.contains(t));
        let i = self.loose.iter().position(|(_, t)| is(t))?;
        Some(self.loose.remove(i).0)
    }
}

/// What of a file that isn't the one it was is not in the chat.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Anew {
    /// One for each event of the file.
    pub is_new: Vec<bool>,
    /// The chat's last event that is in the file as well.
    pub last: i64,
    /// The file has the end of the chat.
    pub to_the_end: bool,
}

/// How many times the whole rest is compared. After that the next one counts.
const TRIES: usize = 2000;

/// Compare a whole chat with a file that was cut, or that another one took the
/// place of. What was said is found by its place among the rest: "go on" alone
/// says nothing.
pub fn anew<'a>(chat: impl Iterator<Item = (i64, &'a str)>, file: &[Event]) -> Anew {
    let mut file: Vec<Vec<(char, String)>> = file
        .iter()
        .map(|e| keys(&serde_json::from_str(&e.json).unwrap_or_default()))
        .collect();
    let mut tools: HashMap<String, i64> = HashMap::new();
    let mut said: Vec<(i64, (char, String), bool)> = Vec::new();
    let mut ended = false;
    for (seq, json) in chat {
        let e: Value = serde_json::from_str(json).unwrap_or_default();
        let mut files = false;
        if e["type"] == USER_MESSAGE {
            ended = false;
            files = e["attachments"].as_array().is_some_and(|a| !a.is_empty());
        }
        ended |= e["type"] == "result" || e["method"] == "turn/completed";
        for k in keys(&e) {
            match k.0 {
                't' => drop(tools.insert(k.1, seq)),
                _ => said.push((seq, k, files)),
            }
        }
    }
    // The agent got these in other words than the chat has them.
    let users = file.iter_mut().flatten().filter(|k| k.0 == 'u');
    for k in users {
        if k.1.starts_with(TOLD) {
            let of = said
                .iter()
                .rev()
                .find(|(_, s, _)| s.0 == 'u' && k.1.ends_with(&s.1));
            if let Some((_, s, _)) = of {
                *k = s.clone();
            }
        } else if ["[picture]", "[file]", "<attached-file "]
            .iter()
            .any(|f| k.1.contains(f))
        {
            let of = said
                .iter_mut()
                .find(|(_, s, files)| *files && k.1.contains(&s.1));
            if let Some((_, s, files)) = of {
                *s = k.clone();
                *files = false;
            }
        }
    }
    let chat: Vec<u64> = said.iter().map(|s| hash_of(&s.1)).collect();
    let texts: Vec<u64> = file
        .iter()
        .flatten()
        .filter(|k| k.0 != 't')
        .map(hash_of)
        .collect();
    let mut places: HashMap<u64, Vec<usize>> = HashMap::new();
    for (n, h) in chat.iter().enumerate() {
        places.entry(*h).or_default().push(n);
    }

    let mut out = Anew::default();
    // Where both are, and whether what came last was new, and the last question.
    let (mut at, mut next, mut elsewhere, mut tries) = (0, 0, false, 0);
    let mut asked = false;
    for keys in &file {
        let mut new = keys.is_empty() && elsewhere;
        for k in keys {
            if k.0 == 't' {
                match tools.get(&k.1) {
                    Some(seq) => out.last = out.last.max(*seq),
                    None => new |= elsewhere || !ended,
                }
                continue;
            }
            let rest = &texts[next..];
            next += 1;
            let from = match places
                .get(&rest[0])
                .map(|p| &p[p.partition_point(|n| *n < at)..])
            {
                None | Some([]) => None,
                // The same words, but to another question.
                _ if asked && k.0 == 'a' => None,
                Some([first, ..]) if at > 0 && !elsewhere && *first == at => Some(*first),
                Some([first, ..]) if tries >= TRIES => Some(*first),
                Some(of) => {
                    tries += 1;
                    place(&chat[at..], rest, of, at)
                }
            };
            if k.0 == 'u' {
                asked = from.is_none();
            }
            match from {
                Some(n) => {
                    out.last = out.last.max(said[n].0);
                    at = n + 1;
                }
                None => new = true,
            }
        }
        if !keys.is_empty() {
            elsewhere = new;
        }
        out.is_new.push(new);
    }
    out.to_the_end = at == chat.len();
    out
}

fn hash_of(k: &(char, String)) -> u64 {
    hash(&format!("{}{}", k.0, k.1))
}

/// Which of the places `of` in `chat` (which begins at `at`) is where `file`
/// goes on. Best is one from which they are the same up to the chat's end,
/// then the one where they are the same for longest.
fn place(chat: &[u64], file: &[u64], of: &[usize], at: usize) -> Option<usize> {
    let same = alike(file, chat);
    let of = of.iter().map(|n| (same[n - at], *n));
    let best = of.max_by_key(|(long, n)| {
        // Of equals the last when nothing is found yet, else the next.
        let tie = if at == 0 { *n as i64 } else { -(*n as i64) };
        (n - at + long == chat.len(), *long, tie)
    });
    best.map(|b| b.1)
}

/// For each place in `chat` how far it goes on as `file` begins.
fn alike(file: &[u64], chat: &[u64]) -> Vec<usize> {
    let file = &file[..file.len().min(chat.len())];
    let all: Vec<Option<u64>> = file
        .iter()
        .map(|h| Some(*h))
        .chain([None])
        .chain(chat.iter().map(|h| Some(*h)))
        .collect();
    // The "Z function": in one go, however often the same words come.
    let mut z = vec![0; all.len()];
    let (mut l, mut r) = (0, 0);
    for i in 1..all.len() {
        if i < r {
            z[i] = z[i - l].min(r - i);
        }
        while i + z[i] < all.len() && all[z[i]] == all[i + z[i]] {
            z[i] += 1;
        }
        if i + z[i] > r {
            (l, r) = (i, i + z[i]);
        }
    }
    z.split_off(file.len() + 1)
}

/// `t` as it is in the file as well as in the chat.
fn same(t: &str) -> String {
    let t = untagged(&claude_user(t.trim()), CODEX_TAGS);
    // The file's part of a long one says how much is missing.
    t[..end(&t)]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// What of an event can be found again: `u`ser, `a`gent, `t`ool.
fn keys(e: &Value) -> Vec<(char, String)> {
    let text = |k: char, v: &Value| {
        let t = v.as_str().map(same).filter(|t| !t.is_empty());
        t.map(|t| (k, t))
    };
    let tool = |id: &Value| Some(('t', id.as_str().unwrap_or_default().to_string()));
    if e["type"] == USER_MESSAGE {
        return text('u', &e["text"]).into_iter().collect();
    }
    if e["method"] == "item/completed" {
        let i = &e["params"]["item"];
        let k = match i["type"].as_str() {
            Some("agentMessage") => text('a', &i["text"]),
            Some("reasoning" | "userMessage") | None => None,
            _ => tool(&i["id"]),
        };
        return k.into_iter().collect();
    }
    // What helpers do is not in the file.
    if !e["parent_tool_use_id"].is_null()
        || !matches!(e["type"].as_str(), Some("assistant" | "user"))
    {
        return Vec::new();
    }
    let blocks = e.pointer("/message/content").and_then(Value::as_array);
    let blocks = blocks.into_iter().flatten();
    let keys = blocks.filter_map(|b| match b["type"].as_str()? {
        "text" if e["type"] == "assistant" => text('a', &b["text"]),
        "tool_use" | "server_tool_use" => tool(&b["id"]),
        "tool_result" => tool(&json!(format!("answer {}", b["tool_use_id"]))),
        _ => None,
    });
    keys.collect()
}

/// The user said it.
pub fn is_asked(json: &str) -> bool {
    let e: Value = serde_json::from_str(json).unwrap_or_default();
    e["type"] == USER_MESSAGE
}

/// Somebody said or did it: no result of a tool and no remark.
pub fn is_said(json: &str) -> bool {
    let e: Value = serde_json::from_str(json).unwrap_or_default();
    keys(&e).iter().any(|k| !k.1.starts_with("answer "))
}

#[cfg(test)]
mod tests;
