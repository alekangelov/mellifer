//! Talking to a `claude` whose stdin stays open: what it asks before it acts,
//! the answers, and further messages.
//!
//! The lines are the ones of `--input-format stream-json` and
//! `--permission-prompt-tool stdio`, as the public Agent SDK writes them. We
//! write them ourselves, to the user's own `claude`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use mellifer_runner_acp::wire::OnSend;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

/// How a chat's run is talked to. See [`crate::RunConfig::talk`].
#[derive(Debug, Clone, Default)]
pub struct Talk {
    /// Names the message, so that its answer can be told from another one.
    pub uuid: String,
    /// What its mode doesn't allow is asked ([`crate::Event::Ask`]) instead
    /// of refused.
    pub ask: bool,
    /// Keep it running after the answer, for [`crate::Run::again`].
    pub stay: bool,
    /// What was sent after the message, when this goes on with an answer that
    /// a box kept: these lines are written again, byte for byte.
    pub sent: Vec<String>,
    /// Told what is about to be sent after the message.
    pub on_send: Option<OnSend>,
}

/// What claude wants to do.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Ask {
    /// Its own id for the question. Nothing to show.
    pub id: String,
    pub tool: String,
    pub input: Value,
    /// Its words for it.
    pub title: String,
    /// Why it has to be asked.
    pub reason: String,
    /// No yes by accident, and none for good.
    pub careful: bool,
    /// A helper it started asks.
    pub helper: bool,
    /// Its own safety check said no already. A yes makes it try again.
    pub refused: bool,
    /// It may have left the folder it was started in, and doesn't say where
    /// it is.
    pub moved: bool,
}

/// The callback of the hook that tells us what its safety check refused.
const REFUSED: &str = "mellifer-refused";
/// How long a refused action waits for the user, in seconds. claude goes on
/// without it after that.
const PATIENCE: u64 = 6 * 3600;
/// Its safety check gave no answer at all: trying again is of no use.
const NO_VERDICT: &str = "Auto mode could not evaluate";

/// The first line, when it may ask.
pub(crate) fn hello() -> String {
    json!({"type": "control_request", "request_id": "mellifer-1", "request": {
        "subtype": "initialize",
        "hooks": {"PermissionDenied": [
            {"matcher": null, "hookCallbackIds": [REFUSED], "timeout": PATIENCE}]},
        "askWhenAutoModeCannotCheck": true,
    }})
    .to_string()
}

fn answer(id: &str, response: Value) -> Value {
    json!({"type": "control_response", "response":
        {"subtype": "success", "request_id": id, "response": response}})
}

fn no_such(id: &str) -> Value {
    json!({"type": "control_response", "response":
        {"subtype": "error", "request_id": id, "error": "Mellifer doesn't know this request"}})
}

pub(crate) fn message(uuid: &str, content: Value) -> Value {
    json!({"type": "user", "uuid": uuid, "message": {"role": "user", "content": content},
        "parent_tool_use_id": null})
}

/// The way in, shared by the run and whoever answers.
#[derive(Debug, Default)]
pub(crate) struct Way {
    out: Option<UnboundedSender<String>>,
    /// Through a link, the end of the input has to be said.
    link: bool,
    on_send: Option<OnSend>,
    /// Messages that no result named yet.
    messages: HashSet<String>,
    /// More than one was sent: which result is the last one matters.
    several: bool,
    /// Questions nobody answered yet.
    asks: HashSet<String>,
    /// The folder its shell starts in.
    cwd: String,
    /// Answered before a daemon took over from another one.
    before: HashSet<String>,
    /// What it does now that may lead its shell to another folder.
    moves: HashSet<String>,
    /// One of those is over. Nobody knows where its shell is from then on.
    moved: bool,
}

impl Way {
    /// Write a line that whoever goes on with this answer has to write too.
    fn send(&mut self, v: &Value) -> bool {
        let line = v.to_string();
        let Some(out) = &self.out else { return false };
        if let Some(f) = &self.on_send {
            (f.0)(&line);
        }
        out.send(line).is_ok()
    }

    fn say(&mut self, uuid: &str, text: &str) {
        if self.send(&message(uuid, json!([{"type": "text", "text": text}]))) {
            self.messages.insert(uuid.into());
            self.several = true;
        }
    }

    pub(crate) fn close(&mut self) {
        if let Some(out) = self.out.take()
            && self.link
        {
            let _ = out.send(char::from(mellifer_keep::link::TALK_END).to_string());
        }
    }
}

/// Answers what a run asks. Cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct Talker(Arc<Mutex<Way>>);

impl Talker {
    pub(crate) fn starts_in(&self, cwd: String) {
        self.way().cwd = cwd;
    }

    pub(crate) fn way(&self) -> MutexGuard<'_, Way> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn begin(&self, out: UnboundedSender<String>, link: bool, t: &Talk, first: &str) {
        let mut w = self.way();
        if t.ask {
            let _ = out.send(hello());
        }
        let _ = out.send(first.into());
        w.messages.insert(t.uuid.clone());
        for line in &t.sent {
            let v: Value = serde_json::from_str(line).unwrap_or_default();
            if let Some(id) = v.pointer("/response/request_id").and_then(Value::as_str) {
                w.before.insert(id.into());
            }
            if let Some(id) = v["uuid"].as_str() {
                w.messages.insert(id.into());
                w.several = true;
            }
            let _ = out.send(line.clone());
        }
        (w.out, w.link, w.on_send) = (Some(out), link, t.on_send.clone());
    }

    /// The next message, once everything before it is answered.
    /// `busy`: it is at something of its own, whose result comes before the
    /// one for this message.
    pub(crate) fn next(&self, uuid: &str, line: String, busy: bool) -> bool {
        let mut w = self.way();
        w.several = busy;
        w.messages = HashSet::from([uuid.to_string()]);
        if let Some(f) = &w.on_send {
            (f.0)(&line);
        }
        w.out.as_ref().is_some_and(|out| out.send(line).is_ok())
    }

    /// Let it do that, this once. `uuid` names the message that may have to
    /// go with it.
    pub fn allow(&self, a: &Ask, uuid: &str) -> bool {
        let mut w = self.way();
        w.asks.remove(&a.id);
        if !a.refused {
            return w.send(&answer(
                &a.id,
                json!({"behavior": "allow", "updatedInput": a.input}),
            ));
        }
        // Its safety check reads the conversation: the user's own word for
        // exactly this action is what can change its mind.
        let what = match a.input["command"].as_str() {
            Some(c) => format!("run this exact command, once:\n\n{c}"),
            None => format!(
                "use {} once, with exactly this input:\n\n{}",
                a.tool, a.input
            ),
        };
        w.say(
            uuid,
            &format!("I was asked about the action that was just blocked. I allow you to {what}"),
        );
        w.send(&answer(
            &a.id,
            json!({"hookSpecificOutput": {"hookEventName": "PermissionDenied", "retry": true}}),
        ))
    }

    /// Don't. `why` is the user's reason, if they gave one.
    pub fn deny(&self, a: &Ask, why: &str, uuid: &str) -> bool {
        let mut w = self.way();
        w.asks.remove(&a.id);
        let why = why.trim();
        if a.refused {
            if !why.is_empty() {
                w.say(uuid, &format!("I don't want the blocked action. {why}"));
            }
            return w.send(&answer(&a.id, json!({})));
        }
        let text = match why {
            "" => "The user was asked and doesn't allow this. Don't try to get the same result \
                   in another way; ask them how to go on if you need it."
                .to_string(),
            why => format!("The user was asked and doesn't allow this. They say: {why}"),
        };
        w.send(&answer(&a.id, json!({"behavior": "deny", "message": text})))
    }

    pub(crate) fn leave(&self) {
        self.way().out = None;
    }

    /// Close its stdin: it ends after what it does now.
    pub fn end(&self) {
        self.way().close();
    }
}

/// What a line of claude's means for the talk.
pub(crate) enum Heard {
    Ask(Box<Ask>),
    /// It takes this question back.
    Back(String),
    Nothing,
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

fn is_set(v: &Value, names: [&str; 2]) -> bool {
    names.iter().any(|n| v[*n] == true)
}

impl Talker {
    /// `v` is a line that isn't part of the conversation. Whatever nobody
    /// here can answer gets a no at once, or claude would wait for ever.
    pub(crate) fn hear(&self, v: &Value, may_ask: bool) -> Heard {
        let mut w = self.way();
        let id = text(v, "request_id");
        if v["type"] == "control_cancel_request" {
            w.asks.remove(&id);
            return Heard::Back(id);
        }
        if v["type"] != "control_request" || w.before.contains(&id) {
            return Heard::Nothing;
        }
        let r = &v["request"];
        let helper = r["agent_id"].is_string();
        let ask = match r["subtype"].as_str() {
            Some("can_use_tool") if may_ask => Ask {
                tool: text(r, "tool_name"),
                input: r["input"].clone(),
                title: match text(r, "title") {
                    t if t.is_empty() => text(r, "description"),
                    t => t,
                },
                reason: text(r, "decision_reason"),
                careful: is_set(r, ["auto_mode_unchecked", "autoModeUnchecked"])
                    || is_set(r, ["default_to_no", "defaultToNo"])
                    || is_set(r, ["suppress_always_allow_rule", "suppressAlwaysAllowRule"]),
                helper,
                refused: false,
                moved: w.moved,
                id,
            },
            Some("can_use_tool") => {
                let no = json!({"behavior": "deny", "message": "Nobody is there to ask."});
                w.send(&answer(&id, no));
                return Heard::Nothing;
            }
            Some("hook_callback") if r["callback_id"] == REFUSED => {
                let i = &r["input"];
                let reason = text(i, "reason");
                // A helper doesn't read what the user says to its parent.
                if i["agent_id"].is_string() || helper || reason.starts_with(NO_VERDICT) {
                    w.send(&answer(&id, json!({})));
                    return Heard::Nothing;
                }
                Ask {
                    tool: text(i, "tool_name"),
                    input: i["tool_input"].clone(),
                    title: text(&i["tool_input"], "description"),
                    reason,
                    careful: true,
                    helper: false,
                    refused: true,
                    moved: w.moved,
                    id,
                }
            }
            _ => {
                w.send(&no_such(&id));
                return Heard::Nothing;
            }
        };
        w.asks.insert(ask.id.clone());
        Heard::Ask(Box::new(ask))
    }
}

impl Talker {
    /// `v` is a line with what it does, or with what came of that.
    pub(crate) fn follow(&self, v: &Value) {
        let mut w = self.way();
        let parts = v.pointer("/message/content").and_then(Value::as_array);
        for p in parts.into_iter().flatten() {
            let id = |k: &str| p[k].as_str().unwrap_or_default().to_string();
            match p["type"].as_str() {
                Some("tool_use") if leaves(&p["name"], &p["input"], &w.cwd) => {
                    w.moves.insert(id("id"));
                }
                Some("tool_result") if w.moves.remove(&id("tool_use_id")) => w.moved = true,
                _ => {}
            }
        }
    }
}

/// Whether its shell may be in another folder after this. Rather once too
/// often: then a folder isn't named that could have been. It starts in `cwd`.
fn leaves(tool: &Value, input: &Value, cwd: &str) -> bool {
    match tool.as_str() {
        Some("Bash" | "PowerShell") => {}
        other => return other.is_some_and(|t| t.ends_with("Worktree")),
    }
    let plain = |c: &char| !matches!(c, '\'' | '"' | '\\' | '`' | '^');
    let command = input["command"].as_str().unwrap_or_default();
    let command = mellifer_core::asks::without_cd(command, cwd);
    let command: String = command.chars().filter(plain).collect();
    let command = command.to_lowercase();
    let word = |w: &str| {
        matches!(
            w.trim_end_matches('.'),
            "cd" | "chdir"
                | "pushd"
                | "popd"
                | "sl"
                | "location"
                | "source"
                | "eval"
                | "alias"
                | "function"
                | "iex"
                | "expression"
        )
    };
    let part = |p: &str| {
        let p = p.trim_start();
        p.starts_with('$') || p.starts_with(". ")
    };
    command.split([';', '|', '&', '(', '{', '\n']).any(part)
        || command
            .split(|c: char| !c.is_alphanumeric() && c != '.')
            .any(word)
}

/// Where a run is between messages and background work.
#[derive(Debug, Default)]
pub(crate) struct Course {
    /// What it does on the side, by id.
    tasks: HashMap<String, Task>,
    /// The commands of this answer, by the id of their tool call.
    commands: HashMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
struct Task {
    /// One whose end makes it go on by itself, so its answer isn't over.
    helper: bool,
    what: String,
}

/// What to do once claude said that an answer is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Then {
    /// Nothing is left to do.
    Rest,
    /// More comes. Close its stdin after this long without a word.
    Wait(Duration),
    Close,
}

impl Course {
    pub(crate) fn see(&mut self, v: &Value) {
        let Some(id) = v["task_id"].as_str() else {
            return;
        };
        let over = |s: &Value| {
            matches!(
                s.as_str(),
                Some("completed" | "failed" | "stopped" | "killed")
            )
        };
        match v["subtype"].as_str() {
            Some("task_started") => {
                let helper = matches!(
                    v["task_type"].as_str(),
                    Some("local_agent" | "local_workflow")
                );
                let command = v["tool_use_id"].as_str();
                let command = command.and_then(|t| self.commands.get(t).cloned());
                let what = command.unwrap_or_else(|| text(v, "description"));
                self.tasks.insert(id.into(), Task { helper, what });
            }
            Some("task_notification") => {
                self.tasks.remove(id);
            }
            Some("task_updated") if over(&v["patch"]["status"]) => {
                self.tasks.remove(id);
            }
            _ => {}
        }
    }

    pub(crate) fn then(&self, t: &Talker, v: &Value, bad: bool) -> Then {
        let mut w = t.way();
        let named = v["user_message_uuids"].as_array().filter(|a| !a.is_empty());
        match (named, v["user_message_uuid"].as_str()) {
            (Some(all), _) => {
                for id in all.iter().filter_map(Value::as_str) {
                    w.messages.remove(id);
                }
            }
            (None, Some(id)) => {
                w.messages.remove(id);
            }
            // It doesn't say. With one message there is only one answer.
            (None, None) if !w.several => w.messages.clear(),
            (None, None) => {}
        }
        if bad {
            return Then::Close;
        }
        if !w.messages.is_empty() {
            return Then::Wait(Duration::from_secs(20));
        }
        if self.tasks.values().any(|t| t.helper) {
            return Then::Wait(Duration::from_secs(600));
        }
        // A server, say, runs on and is nothing to wait for.
        Then::Rest
    }

    /// Note the commands of `v`, an `assistant` line.
    pub(crate) fn follow(&mut self, v: &Value) {
        let parts = v.pointer("/message/content").and_then(Value::as_array);
        for p in parts.into_iter().flatten() {
            if let (Some(id), Some(c)) = (p["id"].as_str(), p["input"]["command"].as_str()) {
                self.commands.insert(id.into(), c.into());
            }
        }
    }

    pub(crate) fn over(&mut self) {
        self.commands.clear();
    }

    /// What goes on after the answer: the commands, or its words for them.
    pub(crate) fn left(&self) -> Vec<String> {
        let mut all: Vec<_> = self.tasks.iter().filter(|(_, t)| !t.helper).collect();
        all.sort_by_key(|(id, _)| *id);
        all.into_iter().map(|(_, t)| t.what.clone()).collect()
    }
}

impl Talker {
    /// A question waits for the user, so nothing else can happen.
    pub(crate) fn asking(&self) -> bool {
        !self.way().asks.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    fn talk(t: &Talk) -> (Talker, UnboundedReceiver<String>) {
        let (tx, rx) = unbounded_channel();
        let talker = Talker::default();
        talker.begin(tx, false, t, "first");
        (talker, rx)
    }

    fn lines(rx: &mut UnboundedReceiver<String>) -> Vec<Value> {
        let mut all = Vec::new();
        while let Ok(l) = rx.try_recv() {
            all.push(serde_json::from_str(&l).unwrap_or(Value::String(l)));
        }
        all
    }

    fn asks() -> Talk {
        Talk {
            uuid: "u1".into(),
            ask: true,
            stay: true,
            ..Default::default()
        }
    }

    fn tool(id: &str, more: Value) -> Value {
        let mut r = json!({"subtype": "can_use_tool", "tool_name": "Bash",
            "input": {"command": "git push", "timeout": 5}, "tool_use_id": "t"});
        r.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        json!({"type": "control_request", "request_id": id, "request": r})
    }

    #[test]
    fn a_question_and_its_answers() {
        let (t, mut rx) = talk(&asks());
        let first = lines(&mut rx);
        assert_eq!(first[0]["request"]["subtype"], "initialize");
        assert_eq!(first[1], "first");
        let Heard::Ask(a) = t.hear(&tool("r1", json!({"title": "Push"})), true) else {
            panic!("no question");
        };
        assert_eq!((a.tool.as_str(), a.title.as_str()), ("Bash", "Push"));
        assert!(!a.careful && !a.refused && t.asking());
        t.allow(&a, "u2");
        assert!(!t.asking());
        // Exactly the input it asked with, and nothing for good.
        assert_eq!(
            lines(&mut rx),
            [
                json!({"type": "control_response", "response": {"subtype": "success",
                "request_id": "r1", "response": {"behavior": "allow",
                "updatedInput": {"command": "git push", "timeout": 5}}}})
            ]
        );
        t.deny(&a, "", "u3");
        t.deny(&a, " not on a Friday ", "u3");
        let no = lines(&mut rx);
        for n in &no {
            assert_eq!(n["response"]["response"]["behavior"], "deny");
        }
        let said = no[1]["response"]["response"]["message"].as_str().unwrap();
        assert!(said.ends_with("They say: not on a Friday"), "{said}");
        for flag in ["default_to_no", "defaultToNo", "auto_mode_unchecked"] {
            let Heard::Ask(a) = t.hear(&tool("r2", json!({flag: true})), true) else {
                panic!("no question");
            };
            assert!(a.careful, "{flag}");
        }
        let back = json!({"type": "control_cancel_request", "request_id": "r2"});
        assert!(matches!(t.hear(&back, true), Heard::Back(id) if id == "r2"));
        assert!(!t.asking());
    }

    #[test]
    fn nothing_waits_for_nobody() {
        let (t, mut rx) = talk(&Talk::default());
        assert_eq!(lines(&mut rx), ["first"], "without questions no hello");
        assert!(matches!(
            t.hear(&tool("r1", json!({})), false),
            Heard::Nothing
        ));
        let other = json!({"type": "control_request", "request_id": "r2",
            "request": {"subtype": "something_new"}});
        assert!(matches!(t.hear(&other, true), Heard::Nothing));
        let all = lines(&mut rx);
        assert_eq!(all[0]["response"]["response"]["behavior"], "deny");
        assert_eq!(all[1]["response"]["subtype"], "error");
        // After the end nobody is told anything.
        t.end();
        assert!(!t.next("u", "x".into(), false));
    }

    #[test]
    fn what_its_own_check_refused_is_asked_too() {
        let (t, mut rx) = talk(&asks());
        lines(&mut rx);
        let hook = |id: &str, more: Value| {
            let mut i = json!({"tool_name": "Bash", "tool_input": {"command": "git push"},
                "reason": "Pushes to a remote"});
            i.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            json!({"type": "control_request", "request_id": id, "request":
                {"subtype": "hook_callback", "callback_id": REFUSED, "input": i}})
        };
        for useless in [
            json!({"agent_id": "a"}),
            json!({"reason": "Auto mode could not evaluate this"}),
        ] {
            assert!(matches!(t.hear(&hook("h0", useless), true), Heard::Nothing));
        }
        for v in lines(&mut rx) {
            assert_eq!(v["response"]["response"], json!({}));
        }
        let Heard::Ask(a) = t.hear(&hook("h1", json!({})), true) else {
            panic!("no question");
        };
        assert!(a.refused && a.careful);
        t.allow(&a, "u2");
        let all = lines(&mut rx);
        // The user's word first, or the check decides without it.
        assert_eq!(all[0]["uuid"], "u2");
        let said = all[0].pointer("/message/content/0/text").unwrap();
        assert!(said.as_str().unwrap().ends_with("\n\ngit push"));
        let out = &all[1]["response"]["response"]["hookSpecificOutput"];
        assert_eq!(
            out,
            &json!({"hookEventName": "PermissionDenied", "retry": true})
        );
        // Now the answer is over only when both messages have one.
        let c = Course::default();
        let r = |ids: Value| c.then(&t, &json!({"user_message_uuids": ids}), false);
        assert!(matches!(r(json!(["u1"])), Then::Wait(_)));
        assert_eq!(r(json!(["u2"])), Then::Rest);
    }

    #[test]
    fn it_rests_only_when_nothing_is_left() {
        let (t, _rx) = talk(&asks());
        let mut c = Course::default();
        assert_eq!(c.then(&t, &json!({}), true), Then::Close);
        assert_eq!(c.then(&t, &json!({}), false), Then::Rest);
        let task = |c: &mut Course, id: &str, kind: &str| {
            c.see(&json!({"subtype": "task_started", "task_id": id, "task_type": kind}));
        };
        task(&mut c, "a", "local_agent");
        assert!(matches!(c.then(&t, &json!({}), false), Then::Wait(_)));
        c.see(&json!({"subtype": "task_updated", "task_id": "a", "patch": {"status": "paused"}}));
        assert!(matches!(c.then(&t, &json!({}), false), Then::Wait(_)));
        c.see(&json!({"subtype": "task_notification", "task_id": "a"}));
        let does = json!({"type": "tool_use", "id": "t1", "input": {"command": "npm run dev"}});
        c.follow(&json!({"message": {"content": [does]}}));
        c.see(
            &json!({"subtype": "task_started", "task_id": "b", "task_type": "local_bash",
            "tool_use_id": "t1", "description": "Start it"}),
        );
        assert_eq!(c.then(&t, &json!({}), false), Then::Rest);
        assert_eq!(c.left(), ["npm run dev"]);
        c.see(&json!({"subtype": "task_updated", "task_id": "b", "patch": {"status": "killed"}}));
        assert_eq!(c.then(&t, &json!({}), false), Then::Rest);
        assert!(c.left().is_empty());
    }

    #[test]
    fn whoever_goes_on_writes_the_same_lines() {
        let noted = Arc::new(Mutex::new(Vec::<String>::new()));
        let mut one = asks();
        one.on_send = Some(OnSend(Arc::new({
            let noted = noted.clone();
            move |l: &str| noted.lock().unwrap().push(l.into())
        })));
        let (t, mut rx) = talk(&one);
        for id in ["r1", "r2"] {
            let Heard::Ask(a) = t.hear(&tool(id, json!({})), true) else {
                panic!("no question");
            };
            if id == "r1" {
                t.allow(&a, "u2");
            }
        }
        let before = lines(&mut rx);
        let sent = noted.lock().unwrap().clone();
        assert_eq!(sent.len(), 1, "not the hello and the message");
        let (t, mut rx) = talk(&Talk { sent, ..asks() });
        assert_eq!(lines(&mut rx), before);
        // It tells everything again: what has an answer isn't asked again.
        assert!(matches!(
            t.hear(&tool("r1", json!({})), true),
            Heard::Nothing
        ));
        assert!(matches!(
            t.hear(&tool("r2", json!({})), true),
            Heard::Ask(_)
        ));
        assert!(lines(&mut rx).is_empty());
    }

    #[test]
    fn its_folder_is_known_until_it_may_have_left() {
        let bash = |c: &str| leaves(&json!("Bash"), &json!({"command": c}), "/srv/web");
        for c in [
            "cd sub",
            "ls && cd ..",
            "cd..",
            "c\"d\" x",
            "\\cd x",
            "Set-Location x",
            "(pushd x)",
            ". ./env.sh",
            "ls; $GO x",
            "eval x",
            "cd /srv && ls",
            "cd /srv/web && cd sub && ls",
        ] {
            assert!(bash(c), "{c}");
        }
        for c in [
            "cargo test",
            "ls ./a",
            "echo $HOME",
            "cat abcd.rs",
            "git push",
            "cd \"/srv/web\" && cargo test",
        ] {
            assert!(!bash(c), "{c}");
        }
        assert!(leaves(&json!("EnterWorktree"), &json!({}), ""));
        assert!(!leaves(&json!("Read"), &json!({"file_path": "cd"}), ""));

        let (t, _rx) = talk(&asks());
        let moved = |t: &Talker, id: &str| match t.hear(&tool(id, json!({})), true) {
            Heard::Ask(a) => a.moved,
            _ => panic!("no question"),
        };
        let part = |v: Value| json!({"message": {"content": [v]}});
        let does = json!({"type": "tool_use", "id": "t", "name": "Bash",
            "input": {"command": "cd a"}});
        t.follow(&part(does));
        assert!(!moved(&t, "r1"), "it hasn't run yet");
        t.follow(&part(json!({"type": "tool_result", "tool_use_id": "t"})));
        assert!(moved(&t, "r2"));
    }
}
