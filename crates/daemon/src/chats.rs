//! Projects and the chats in them.
//!
//! A chat is the user's own agent (`claude`, `codex`, or another one through
//! `acp.rs`) in the project's folder. Each
//! message is one turn: the agent's own session is resumed, so it remembers
//! the conversation, and nothing has to keep running in between. Messages sent
//! while it answers wait their turn.
//!
//! Chats work in the folder itself, not in a worktree, and with the user's own
//! claude and codex settings: this is the agent they would start there by
//! hand. claude runs in `auto` permission mode, codex in its
//! `workspace-write` sandbox.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use mellifer_core::activity::Tracker;
use mellifer_core::remote::{LINK_EVENT, shell_quote};
use mellifer_core::session::{ChatMode, ChatOptions};
use mellifer_core::{Agent, How, Id, Project, Session, SessionKind, SessionState};
use mellifer_protocol::{
    ChatMessage, EventView, Now, ProjectView, SessionFeed, USER_MESSAGE, Waiting,
};
use mellifer_runner_claude::{Event, Run as ClaudeRun, RunConfig, text_delta};
use mellifer_runner_codex as codex;

use crate::acp::Ended;
use crate::{Daemon, Error, Result, Stopper, attach, boxes, ends, exec, limits};

const NEW_CHAT: &str = "New chat";

/// A chat that is answering.
#[derive(Debug, Default)]
pub(crate) struct LiveChat {
    pub(crate) stopper: Option<Stopper>,
    stop_requested: bool,
    /// The answer's text since the last stored event.
    pub(crate) partial: String,
    /// What the agent does.
    pub(crate) now: Tracker,
    /// What it asks the user, oldest first.
    pub(crate) questions: Vec<mellifer_core::asks::Question>,
    /// Messages to send when this answer is done.
    waiting: VecDeque<Waiting>,
    /// The last [`Waiting::n`] given out.
    last_n: u64,
    pub box_name: Option<String>,
    /// The connection to its box is gone.
    away: bool,
    /// Where it is being moved to.
    moving: Option<String>,
    /// Nothing is being written: the move can begin.
    parked: bool,
    /// The plan's usage limit ended this answer: when it is back.
    limited: Option<i64>,
    /// The user stopped it while it was being moved.
    stay_quiet: bool,
    /// Cut off for a move that came to nothing: it is to go on.
    go_on: bool,
}

/// In the same place as [`Held`]: the plan's limit is used up, and the chat
/// goes on by itself when it is back.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Later {
    resume_at: i64,
    message: ChatMessage,
}

/// What an agent is told that was cut off.
pub(crate) const GO_ON: &str = "Go on where you left off.";

/// The message a chat waits to send, which it then no longer does.
fn take_later(d: &Daemon, id: Id) -> Result<Option<Later>> {
    let later = later(d, id)?;
    if later.is_some() {
        d.db(|s| s.set_held(id, None))?;
    }
    Ok(later)
}

fn later(d: &Daemon, id: Id) -> Result<Option<Later>> {
    let held = d.db(|s| s.held_by(id))?;
    Ok(held.and_then(|h| serde_json::from_str(&h).ok()))
}

/// Go on with the chats whose limit is back. True while one is waiting that
/// is close enough to keep the computer awake for.
pub fn resume_due(d: &Daemon, now: i64) -> Result<bool> {
    let mut soon = false;
    for (id, held) in d.db(|s| s.held())? {
        let Ok(l) = serde_json::from_str::<Later>(&held) else {
            continue;
        };
        if l.resume_at > now {
            soon |= l.resume_at - now <= limits::AWAKE_SECS;
            continue;
        }
        if let Err(e) = send(d, id, GO_ON, false) {
            eprintln!("melliferd: chat {id}: {e}");
            d.db(|s| s.set_held(id, None))?;
        }
    }
    Ok(soon)
}

/// An answer that is being written on a box: enough to go on with it when
/// this daemon starts again. What was sent to the agent is sent again, byte
/// for byte, and the box knows which bytes it has.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Held {
    id: String,
    message: ChatMessage,
    /// The message as the agent got it.
    text: String,
    agent_session: Option<String>,
    options: ChatOptions,
    /// Events from here on may be stored already.
    after_seq: i64,
    /// It was told to stop, which it may not have heard.
    #[serde(default)]
    stopped: bool,
    /// The lines that an agent got which is answered as it goes.
    #[serde(default)]
    pub(crate) sent: Vec<String>,
}

pub(crate) fn live(
    d: &Daemon,
) -> std::sync::MutexGuard<'_, std::collections::HashMap<Id, LiveChat>> {
    d.inner.chats.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn views(d: &Daemon) -> Result<Vec<ProjectView>> {
    let (projects, sessions) = d.db(|s| Ok((s.projects()?, s.sessions()?)))?;
    Ok(projects
        .into_iter()
        .map(|project| ProjectView {
            sessions: sessions
                .iter()
                .filter(|s| s.project_id == project.id)
                .cloned()
                .collect(),
            project,
        })
        .collect())
}

/// The last part of a path, for the project's name.
fn folder_name(path: &str) -> String {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
        .to_string()
}

/// `cd` to a folder the user typed for a box: `~` is their home there.
fn cd_script(path: &str) -> String {
    let dir = match path.strip_prefix('~') {
        Some("") => "\"$HOME\"".to_string(),
        Some(rest) if rest.starts_with('/') => format!("\"$HOME\"{}", shell_quote(rest)),
        _ => shell_quote(path),
    };
    format!("cd -- {dir} && pwd -P")
}

pub async fn add_project(d: &Daemon, path: &str, box_name: Option<&str>) -> Result<Project> {
    let path = path.trim();
    if path.is_empty() {
        return Err(Error::Invalid("say which folder to open".into()));
    }
    let Some(name) = box_name else {
        let dir = mellifer_sys::canonicalize(&mellifer_sys::expand_home(path))
            .map_err(|e| Error::Invalid(format!("{path}: {e}")))?;
        if !dir.is_dir() {
            return Err(Error::Invalid(format!("{path} is not a folder")));
        }
        let dir = dir.to_string_lossy().into_owned();
        return d.db(|s| s.add_project(&folder_name(&dir), &dir, None));
    };
    let host = d.db(|s| s.box_named(name))?;
    let out = boxes::ssh_sh(d, &host, &cd_script(path), Duration::from_secs(20)).await;
    let dir = out.stdout.trim().lines().last().unwrap_or("").to_string();
    if !out.ok() || !dir.starts_with('/') {
        return Err(boxes::fail_step(
            d,
            &host,
            &format!("could not open {path}"),
            &out,
        ));
    }
    d.db(|s| s.add_project(&folder_name(&dir), &dir, Some(name)))
}

/// Forget a project and its chats; its folder stays as it is.
pub fn remove_project(d: &Daemon, id: Id) -> Result<()> {
    let busy = d
        .db(|s| s.sessions())?
        .iter()
        .any(|s| s.project_id == id && live(d).contains_key(&s.id));
    if busy {
        return Err(Error::Invalid(
            "a chat in this project is still answering; stop it first".into(),
        ));
    }
    let (project, chats) = d.db(|s| {
        let all = s.sessions()?;
        let chats = all
            .iter()
            .filter(|x| x.project_id == id && x.kind.is_chat());
        let r = (s.project(id)?, chats.map(|x| x.id).collect::<Vec<_>>());
        s.remove_project(id)?;
        Ok(r)
    })?;
    for c in chats {
        crate::snapshots::forget(d, c, project.clone(), false);
    }
    Ok(())
}

fn is_empty(m: &ChatMessage) -> bool {
    m.text.trim().is_empty() && m.attachments.is_empty()
}

/// A new chat or terminal. A chat's `first` message, unless it is empty, is
/// sent right away.
pub fn create(
    d: &Daemon,
    project: Id,
    kind: SessionKind,
    options: ChatOptions,
    first: ChatMessage,
) -> Result<Session> {
    options.check().map_err(Error::Invalid)?;
    if kind.is_chat() {
        crate::agents::of_chat(d, kind)?;
    }
    let title = match kind {
        SessionKind::Terminal => {
            let n = d
                .db(|s| s.sessions())?
                .iter()
                .filter(|s| s.project_id == project)
                .filter_map(|s| s.title.strip_prefix("terminal ")?.parse::<u32>().ok())
                .max()
                .unwrap_or(0);
            format!("terminal {}", n + 1)
        }
        _ if !is_empty(&first) => attach::title(&first),
        _ => NEW_CHAT.to_string(),
    };
    let s = d.db(|s| {
        let x = s.add_session(project, kind, &title)?;
        s.set_session_options(x.id, kind, &options)?;
        if kind.is_chat() {
            let i = s.project_settings(project)?.instructions;
            s.set_instructions(x.id, Some(i.as_str()).filter(|i| !i.is_empty()))?;
        }
        s.session(x.id)
    })?;
    if kind.is_chat() && !is_empty(&first) {
        return send(d, s.id, first, false);
    }
    Ok(s)
}

/// What the feed shows for a message, stored when the agent gets to it.
fn said(m: &ChatMessage) -> String {
    serde_json::json!({"type": USER_MESSAGE, "text": m.text, "attachments": m.attachments})
        .to_string()
}

/// Send a message. While the agent answers it waits its turn; with `now` the
/// answer is stopped and this message is next.
pub fn send(d: &Daemon, id: Id, message: impl Into<ChatMessage>, now: bool) -> Result<Session> {
    let mut message = message.into();
    message.text = message.text.trim().to_string();
    if is_empty(&message) {
        return Err(Error::Invalid("the message is empty".into()));
    }
    let (session, project) = d.db(|s| {
        let x = s.session(id)?;
        let p = s.project(x.project_id)?;
        Ok((x, p))
    })?;
    if !session.kind.is_chat() {
        return Err(Error::Invalid("a terminal takes no messages".into()));
    }
    crate::agents::of_chat(d, session.kind)?;
    // Say now what can't be sent, while the user still has it in the box.
    attach::load(&message, session.kind, project.box_name.as_deref())?;
    // One lock around "is it answering" and "queue or start": a turn that ends
    // meanwhile must not miss the message.
    let mut chats = live(d);
    if let Some(l) = take_later(d, id)?
        && l.message.text != GO_ON
    {
        // What was waiting when the limit hit comes first.
        if message.text == GO_ON {
            message = l.message;
        } else {
            message.text = format!("{}\n\n{}", l.message.text, message.text);
            message.attachments.splice(0..0, l.message.attachments);
        }
    }
    d.db(|s| {
        if !chats.contains_key(&id) {
            s.append_session_event(id, &said(&message), 0.0)?;
        }
        if session.title == NEW_CHAT {
            s.rename_session(id, &attach::title(&message))?;
        }
        // Whoever writes in it has seen how it ended.
        s.see_chat(id, s.last_end(id)?)?;
        s.set_session_state(id, SessionState::Working, None)
    })?;
    if let Some(l) = chats.get_mut(&id) {
        l.last_n += 1;
        let w = Waiting {
            n: l.last_n,
            message,
        };
        if now {
            l.waiting.push_front(w);
            l.interrupt();
        } else {
            l.waiting.push_back(w);
        }
    } else {
        chats.insert(
            id,
            LiveChat {
                box_name: project.box_name.clone(),
                ..Default::default()
            },
        );
        tokio::spawn(answer(d.clone(), id, project, message, None));
    }
    drop(chats);
    d.wake();
    d.db(|s| s.session(id))
}

impl LiveChat {
    fn interrupt(&mut self) {
        self.stop_requested = true;
        if let Some(s) = &self.stopper {
            s.stop();
        }
    }
}

/// Take a waiting message back.
pub fn unqueue(d: &Daemon, id: Id, n: u64) -> Result<Waiting> {
    let mut chats = live(d);
    let l = chats.get_mut(&id);
    l.and_then(|l| {
        let i = l.waiting.iter().position(|w| w.n == n)?;
        l.waiting.remove(i)
    })
    .ok_or_else(|| Error::Invalid("the agent already has this message".into()))
}

/// Change how a chat goes on. The answer being written is not affected.
pub fn update(d: &Daemon, id: Id, kind: SessionKind, options: ChatOptions) -> Result<Session> {
    options.check().map_err(Error::Invalid)?;
    if kind.is_chat() {
        crate::agents::of_chat(d, kind)?;
    }
    // Held so that no turn starts or ends in between.
    let chats = live(d);
    let s = d.db(|s| s.session(id))?;
    if !s.kind.is_chat() || !kind.is_chat() {
        return Err(Error::Invalid("a terminal has no agent to change".into()));
    }
    if s.kind != kind && chats.contains_key(&id) {
        return Err(Error::Invalid(
            "wait for this answer before another agent takes over".into(),
        ));
    }
    d.db(|s| s.set_session_options(id, kind, &options))?;
    drop(chats);
    d.wake();
    d.db(|s| s.session(id))
}

/// How much of a conversation a new agent is given, from its end.
const MAX_HANDOFF: usize = 60_000;

/// What was said so far, for an agent that takes the chat over. `None` when
/// the last message is the first.
fn handoff(events: &[serde_json::Value]) -> Option<String> {
    let last = events.iter().rposition(|e| e["type"] == USER_MESSAGE)?;
    let mut said: Vec<String> = Vec::new();
    for e in &events[..last] {
        let mut add = |who: &str, t: Option<&str>| {
            if let Some(t) = t.map(str::trim).filter(|t| !t.is_empty()) {
                said.push(format!("{who}: {t}"));
            }
        };
        if e["type"] == USER_MESSAGE {
            add("User", e["text"].as_str());
        } else if e["type"] == "assistant" {
            let blocks = e.pointer("/message/content").and_then(|c| c.as_array());
            for b in blocks.into_iter().flatten() {
                add("Agent", b["text"].as_str().filter(|_| b["type"] == "text"));
            }
        } else if e
            .pointer("/params/item/type")
            .is_some_and(|t| t == "agentMessage")
        {
            add(
                "Agent",
                e.pointer("/params/item/text").and_then(|t| t.as_str()),
            );
        }
    }
    let mut left = MAX_HANDOFF;
    let mut kept: Vec<&str> = said
        .iter()
        .rev()
        .map_while(|t| {
            left = left.checked_sub(t.len())?;
            Some(t.as_str())
        })
        .collect();
    kept.reverse();
    if kept.is_empty() {
        return None;
    }
    Some(format!(
        "You are taking over this conversation from another coding agent, which worked in this \
         same folder. Its changes are in the files; look at them before relying on what it said.\n\n\
         <conversation>\n{}\n</conversation>\n\nThe user's next message:\n",
        kept.join("\n\n")
    ))
}

/// The events after `after_seq` and the text being written after them.
pub fn feed(d: &Daemon, id: Id, after_seq: i64, limit: u32) -> Result<SessionFeed> {
    // Under the lock `keep` takes, so no text is both stored and partial.
    let chats = live(d);
    let events = d.db(|s| s.session_events(id, after_seq, limit))?;
    let l = chats.get(&id);
    let later = later(d, id)?;
    let mut feed = SessionFeed {
        resumes_at: later.map(|l| l.resume_at),
        events: Vec::new(),
        partial: l.map(|l| l.partial.clone()).unwrap_or_default(),
        working: l.is_some(),
        waiting: l
            .map(|l| l.waiting.iter().cloned().collect())
            .unwrap_or_default(),
        away: l.is_some_and(|l| l.away),
        moving: l.and_then(|l| l.moving.clone()),
        activity: l.map(|l| l.now.now().clone()).unwrap_or_default(),
    };
    // Reading them takes longest, and every agent that says something waits
    // for this lock.
    drop(chats);
    feed.events = events
        .into_iter()
        .map(|e| EventView {
            seq: e.seq,
            at: e.at,
            event: serde_json::from_str(&e.json).unwrap_or_default(),
        })
        .collect();
    Ok(feed)
}

/// What the chats do that are at work, or wait for a limit.
pub(crate) fn now(d: &Daemon) -> Result<BTreeMap<Id, Now>> {
    let mut out: BTreeMap<Id, Now> = live(d)
        .iter()
        .map(|(id, l)| {
            let now = Now {
                activity: l.now.now().clone(),
                away: l.away,
                moving: l.moving.clone(),
                ..Now::default()
            };
            (*id, now)
        })
        .collect();
    for (id, held) in d.db(|s| s.held())? {
        if let Ok(l) = serde_json::from_str::<Later>(&held) {
            out.entry(id).or_default().resumes_at = Some(l.resume_at);
        }
    }
    Ok(out)
}

/// Note what `raw`, an event of its agent, says it does.
pub(crate) fn track(d: &Daemon, id: Id, raw: &str) {
    if let (Ok(v), Some(l)) = (serde_json::from_str(raw), live(d).get_mut(&id)) {
        l.now.see(&v);
    }
}

/// Store an event; `whole` when it holds the text that was being written.
pub(crate) fn keep(d: &Daemon, id: Id, raw: &str, cost: f64, whole: bool) -> Result<()> {
    let mut chats = live(d);
    d.db(|s| s.append_session_event(id, raw, cost))?;
    if whole && let Some(l) = chats.get_mut(&id) {
        l.partial.clear();
    }
    Ok(())
}

pub(crate) fn write_on(d: &Daemon, id: Id, text: &str) {
    if let Some(l) = live(d).get_mut(&id) {
        l.partial.push_str(text);
    }
}

/// Stop the answer that is being written. The messages waiting are dropped
/// and returned.
pub fn stop(d: &Daemon, id: Id) -> Vec<Waiting> {
    let mut chats = live(d);
    let Some(l) = chats.get_mut(&id) else {
        let _ = take_later(d, id);
        return Vec::new();
    };
    l.interrupt();
    l.go_on = false;
    l.stay_quiet = l.moving.is_some();
    let waiting = l.waiting.drain(..).collect();
    let held = d.db(|s| s.held_by(id)).ok().flatten();
    if let Some(mut h) = held.and_then(|h| serde_json::from_str::<Held>(&h).ok()) {
        h.stopped = true;
        let h = serde_json::to_string(&h).unwrap_or_default();
        let _ = d.db(|s| s.set_held(id, Some(&h)));
    }
    waiting
}

/// The daemon ends. Answers on boxes go on without it (see [`resume_held`]).
pub fn stop_all(d: &Daemon) {
    let held: Vec<Id> = d
        .db(|s| s.held())
        .map(|v| v.into_iter().map(|(id, _)| id).collect())
        .unwrap_or_default();
    let ids: Vec<Id> = live(d).keys().copied().collect();
    for id in ids {
        if held.contains(&id) {
            live(d).remove(&id);
        } else {
            stop(d, id);
        }
    }
}

/// Go on with what was being answered on boxes when the last daemon ended.
pub fn resume_held(d: &Daemon) {
    for (id, held) in d.db(|s| s.held()).unwrap_or_default() {
        if serde_json::from_str::<Later>(&held).is_ok() {
            continue;
        }
        let there = d.db(|s| s.project(s.session(id)?.project_id));
        let (Ok(held), Ok(project)) = (serde_json::from_str::<Held>(&held), there) else {
            let _ = d.db(|s| s.set_held(id, None));
            continue;
        };
        live(d).insert(
            id,
            LiveChat {
                box_name: project.box_name.clone(),
                stop_requested: held.stopped,
                ..Default::default()
            },
        );
        let _ = d.db(|s| s.set_session_state(id, SessionState::Working, None));
        let message = held.message.clone();
        tokio::spawn(answer(d.clone(), id, project, message, Some(held)));
    }
}

pub fn remove(d: &Daemon, id: Id) -> Result<()> {
    if live(d).contains_key(&id) {
        return Err(Error::Invalid(
            "this chat is still answering; stop it first".into(),
        ));
    }
    let project = d.db(|s| {
        let p = s.project(s.session(id)?.project_id)?;
        s.remove_session(id)?;
        Ok(p)
    })?;
    crate::snapshots::forget(d, id, project, false);
    Ok(())
}

/// Chats answering on box `name`.
pub(crate) fn running_on(d: &Daemon, name: &str) -> u32 {
    live(d)
        .values()
        .filter(|l| l.box_name.as_deref() == Some(name))
        .count() as u32
}

/// Answer `message`, then whatever was sent meanwhile.
async fn answer(
    d: Daemon,
    id: Id,
    project: Project,
    mut message: ChatMessage,
    mut held: Option<Held>,
) {
    loop {
        let mut r = turn(&d, id, &project, &message, held.take(), false).await;
        if matches!(r, Ok(Ended::Gone)) {
            // The agent forgot its session: a new one is told what was said.
            r = match d.db(|s| s.forget_agent_session(id)) {
                Ok(()) => turn(&d, id, &project, &message, None, true).await,
                Err(e) => Err(e),
            };
        }
        let r = r.map(|_| ());
        let mut chats = live(&d);
        let Some(l) = chats.get_mut(&id) else { return };
        if project.box_name.is_some() {
            let _ = d.db(|s| s.set_held(id, None));
        }
        l.away = false;
        l.partial.clear();
        l.questions.clear();
        l.now = Tracker::default();
        let stopped = l.stop_requested;
        if l.moving.is_some() {
            l.stopper = None;
            l.stop_requested = false;
            l.parked = true;
            return;
        }
        if std::mem::take(&mut l.go_on) && r.is_err() && l.waiting.is_empty() {
            l.last_n += 1;
            let (n, message) = (l.last_n, GO_ON.into());
            l.waiting.push_back(Waiting { n, message });
        }
        let limited = l.limited.take().filter(|_| r.is_err() && !stopped);
        if let Some(resume_at) = limited {
            // Nothing sent now would be answered.
            let mut message: ChatMessage = GO_ON.into();
            if !l.waiting.is_empty() {
                let texts: Vec<_> = l.waiting.iter().map(|w| w.message.text.clone()).collect();
                message.text = texts.join("\n\n");
                for w in l.waiting.drain(..) {
                    message.attachments.extend(w.message.attachments);
                }
            }
            chats.remove(&id);
            let later = serde_json::to_string(&Later { resume_at, message }).unwrap_or_default();
            let r = d.db(|s| {
                s.set_held(id, Some(&later))?;
                s.set_session_state(id, SessionState::Idle, None)
            });
            if let Err(e) = r {
                eprintln!("melliferd: chat {id}: {e}");
            }
            drop(chats);
            d.wake();
            return;
        }
        if let Some(next) = l.waiting.pop_front() {
            l.stopper = None;
            // The stop was for the answer that just ended.
            l.stop_requested = false;
            message = next.message;
            // It is said when the agent gets it, after the answer before it.
            if let Err(e) = d.db(|s| s.append_session_event(id, &said(&message), 0.0)) {
                eprintln!("melliferd: chat {id}: {e}");
            }
            continue;
        }
        chats.remove(&id);
        let (state, error) = match r {
            Err(e) if !stopped => (SessionState::Failed, Some(e.to_string())),
            _ => (SessionState::Idle, None),
        };
        let how = match &error {
            _ if stopped => None,
            Some(e) => Some(Err(e.as_str())),
            None => Some(Ok(())),
        };
        let r = d.db(|s| {
            s.set_session_state(id, state, error.as_deref())?;
            ends::note(s, id, &project, how)
        });
        if let Err(e) = r {
            eprintln!("melliferd: chat {id}: {e}");
        }
        drop(chats);
        d.wake();
        crate::review::ahead(&d, id);
        return;
    }
}

/// Stop the answer and keep new messages waiting. True if there was one.
pub(crate) fn hold_for_move(d: &Daemon, id: Id, to: &str) -> Result<bool> {
    let mut chats = live(d);
    if let Some(l) = chats.get_mut(&id) {
        if l.moving.is_some() {
            return Err(Error::Invalid("the chat is being moved already".into()));
        }
        l.moving = Some(to.into());
        l.interrupt();
        return Ok(true);
    }
    d.db(|s| s.set_session_state(id, SessionState::Working, None))?;
    chats.insert(
        id,
        LiveChat {
            moving: Some(to.into()),
            parked: true,
            ..Default::default()
        },
    );
    drop(chats);
    d.wake();
    Ok(false)
}

pub(crate) async fn wait_stopped(d: &Daemon, id: Id, at_most: Duration) -> Result<()> {
    let end = tokio::time::Instant::now() + at_most;
    while !live(d).get(&id).is_some_and(|l| l.parked) {
        if tokio::time::Instant::now() > end {
            return Err(Error::Invalid("the answer didn't stop in time".into()));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

/// The chat goes on in its new project, or where it was if that failed.
pub(crate) fn end_move(
    d: &Daemon,
    id: Id,
    old: Project,
    moved: Result<(Project, String)>,
    go_on: Option<&str>,
) {
    let mut chats = live(d);
    let Some(l) = chats.get_mut(&id) else { return };
    l.moving = None;
    if !l.parked {
        // The stop is on its way still, and it goes on after that.
        l.go_on = !std::mem::take(&mut l.stay_quiet);
        let _ = d.db(|s| {
            s.append_session_event(
                id,
                &crate::carry::event("Not moved: the answer didn't stop in time."),
                0.0,
            )
        });
        return;
    }
    l.parked = false;
    let (project, text) = match moved {
        Ok((p, text)) => match d.db(|s| s.move_session(id, p.id)) {
            Ok(()) => {
                // Its snapshots are of the other folder.
                crate::snapshots::forget(d, id, old, true);
                (p, text)
            }
            Err(e) => (old, e.to_string()),
        },
        Err(e) => (old, e.to_string()),
    };
    l.box_name = project.box_name.clone();
    let quiet = std::mem::take(&mut l.stay_quiet);
    let next = match go_on.filter(|_| !quiet) {
        // What the user sent meanwhile says how to go on.
        Some(t) if l.waiting.is_empty() => Some(t.into()),
        _ => l.waiting.pop_front().map(|w| w.message),
    };
    l.stop_requested = false;
    if next.is_some() {
        let _ = take_later(d, id);
    }
    let r = d.db(|s| {
        s.append_session_event(id, &crate::carry::event(&text), 0.0)?;
        match &next {
            Some(m) => s.append_session_event(id, &said(m), 0.0).map(|_| ()),
            None => s.set_session_state(id, SessionState::Idle, None),
        }
    });
    if let Err(e) = r {
        eprintln!("melliferd: chat {id}: {e}");
    }
    match next {
        Some(m) => {
            tokio::spawn(answer(d.clone(), id, project, m, None));
        }
        None => {
            chats.remove(&id);
        }
    }
    drop(chats);
    d.wake();
}

/// The connection to the box went or came back. True if `v` says so.
pub(crate) fn link_event(d: &Daemon, id: Id, v: &serde_json::Value) -> bool {
    if v["type"] != LINK_EVENT {
        return false;
    }
    if let Some(l) = live(d).get_mut(&id) {
        l.away = v["state"] == "lost";
    }
    d.wake();
    true
}

pub(crate) fn set_stopper(d: &Daemon, id: Id, stopper: Stopper) {
    if let Some(l) = live(d).get_mut(&id) {
        if l.stop_requested {
            stopper.stop();
        }
        l.stopper = Some(stopper);
    }
}

/// One message and its answer. `Err` says why the agent couldn't finish.
///
/// With `held` it is one that a daemon before this one started. `again`: it
/// was begun just now, and nothing was sent.
async fn turn(
    d: &Daemon,
    id: Id,
    project: &Project,
    message: &ChatMessage,
    held: Option<Held>,
    again: bool,
) -> Result<Ended> {
    let mut session = d.db(|s| s.session(id))?;
    let on = project.box_name.as_deref();
    let (mut text, media) = attach::load(message, session.kind, on)?;
    let mut stored = std::collections::HashSet::new();
    if let Some(h) = &held {
        text = h.text.clone();
        session.agent_session = h.agent_session.clone();
        session.options = h.options.clone();
        // The box tells it all from the start.
        let after = d.db(|s| s.session_events(id, h.after_seq, u32::MAX))?;
        stored.extend(after.into_iter().map(|e| e.json));
    } else if session.agent_session.is_none() {
        let events: Vec<serde_json::Value> = d
            .db(|s| s.session_events(id, 0, u32::MAX))?
            .iter()
            .filter_map(|e| serde_json::from_str(&e.json).ok())
            .collect();
        if let Some(mut before) = handoff(&events) {
            if crate::carry::just_moved(&events) {
                before.insert_str(
                    0,
                    "This conversation was just moved to another computer, together with the \
                     folder's files. Paths differ from the ones mentioned, and files that git \
                     ignores (.env, installed packages, build output) did not come along.\n\n",
                );
            }
            if events
                .iter()
                .any(|e| e["type"] == mellifer_core::said::BRANCHED)
            {
                before.insert_str(
                    0,
                    "The user went back to an earlier point of a conversation and goes on from \
                     there. The files may hold changes that were made after that point.\n\n",
                );
            }
            text.insert_str(0, &before);
        }
    }
    let plan = session.options.mode == ChatMode::Plan;
    let instructions = d.db(|s| s.instructions(id))?;
    if held.is_none() && !again {
        // The user may be taking something back in this folder.
        let each = |what: &'static str| {
            let mut chats = live(d);
            let Some(l) = chats.get_mut(&id) else {
                return false;
            };
            l.now.waits(Some(what));
            // Stopped, and not to make room for the next message.
            !l.stop_requested || !l.waiting.is_empty()
        };
        if !crate::acts::wait_for(d, project, each).await {
            return Ok(Ended::Well);
        }
        if let Some(l) = live(d).get_mut(&id) {
            l.now.waits(None);
        }
        let host = on.map(|n| d.db(|s| s.box_named(n))).transpose()?;
        crate::snapshots::before(d, id, project, host.as_ref(), &message.text).await;
    }
    let after = match &held {
        Some(h) => h.after_seq,
        None => d.db(|s| s.last_session_seq(id))?,
    };
    let remote = match &project.box_name {
        Some(name) => {
            let host = d.db(|s| s.box_named(name))?;
            boxes::checked(&host)?;
            let mut r = boxes::remote_for(d, &host, &project.path);
            if let Some(l) = &mut r.link {
                match &held {
                    Some(h) => (l.id, l.again) = (h.id.clone(), true),
                    None => {
                        l.id = boxes::held_id("chat");
                        let h = Held {
                            id: l.id.clone(),
                            message: message.clone(),
                            text: text.clone(),
                            agent_session: session.agent_session.clone(),
                            options: session.options.clone(),
                            after_seq: after,
                            stopped: false,
                            sent: Vec::new(),
                        };
                        let h = serde_json::to_string(&h).unwrap_or_default();
                        d.db(|s| s.set_held(id, Some(&h)))?;
                    }
                }
            }
            Some(r)
        }
        None => {
            if !std::path::Path::new(&project.path).is_dir() {
                return Err(Error::Invalid(format!(
                    "the folder {} is not there any more",
                    project.path
                )));
            }
            None
        }
    };
    let agent = crate::agents::of_chat(d, session.kind)?;
    if agent.how == How::Acp {
        let t = crate::acp::Turn {
            agent,
            session: &session,
            project,
            text,
            media,
            instructions,
            remote,
            after,
            stored,
            sent: held.map(|h| h.sent).unwrap_or_default(),
        };
        return crate::acp::turn(d, t).await;
    }
    let bad = |e: String| Error::Invalid(mellifer_core::remote::printable(&e, 2000));
    let cwd = PathBuf::from(&project.path);
    if agent.how == How::Codex {
        let mut cfg = codex::RunConfig::new(cwd, text);
        cfg.resume = session.agent_session.clone();
        cfg.media = media;
        cfg.model = session.options.model.clone();
        cfg.effort = session.options.effort.clone();
        cfg.developer_instructions = instructions;
        if plan {
            cfg.sandbox = "read-only".into();
        }
        cfg.codex_bin = match remote {
            Some(_) => boxes::box_bin(Agent::Codex),
            None => d.inner.cfg.codex_bin.clone(),
        };
        cfg.remote = remote;
        cfg.partial = true;
        let mut proc = codex::Run::spawn(&cfg).map_err(|e| bad(e.to_string()))?;
        set_stopper(d, id, Stopper::Codex(proc.stopper()));
        while let Some((raw, ev)) = proc.next_raw().await.map_err(|e| bad(e.to_string()))? {
            if let codex::Event::Other(v) = &ev
                && link_event(d, id, v)
            {
                continue;
            }
            track(d, id, &raw);
            if stored.contains(&raw) {
                continue;
            }
            if let codex::Event::TextDelta(t) = &ev {
                write_on(d, id, t);
                continue;
            }
            if let codex::Event::ThreadStarted { thread_id } = &ev {
                d.db(|s| s.set_agent_session(id, thread_id))?;
            }
            if exec::keep_codex_event(&ev) {
                let whole = matches!(ev, codex::Event::Item(codex::Item::AgentMessage { .. }));
                keep(d, id, &raw, 0.0, whole)?;
            }
        }
        let group = proc.stopper();
        let out = proc.wait().await.map_err(|e| bad(e.to_string()))?;
        let _ = group.stop_group();
        return match out.succeeded() {
            true => Ok(Ended::Well),
            false => Err(bad(out
                .error_text()
                .unwrap_or_else(|| "codex stopped without an answer".into()))),
        };
    }
    let mut cfg = RunConfig::new(cwd, text);
    cfg.resume = session.agent_session.clone();
    cfg.media = media;
    cfg.add_dirs = attach::folders(message);
    cfg.model = session.options.model.clone();
    cfg.effort = session.options.effort.clone();
    cfg.append_system_prompt = instructions;
    cfg.max_budget_usd = crate::schedules::budget(d, id)?;
    if plan {
        cfg.permission_mode = "plan".into();
    }
    cfg.claude_bin = match remote {
        Some(_) => boxes::box_bin(Agent::Claude),
        None => d.inner.cfg.claude_bin.clone(),
    };
    cfg.remote = remote;
    cfg.partial = true;
    let mut proc = ClaudeRun::spawn(&cfg).map_err(|e| bad(e.to_string()))?;
    set_stopper(d, id, Stopper::Claude(proc.stopper()));
    let mut limit = limits::Watch::default();
    while let Some((raw, ev)) = proc.next_raw().await.map_err(|e| bad(e.to_string()))? {
        limit.see(&ev);
        if let Event::Other(v) = &ev
            && link_event(d, id, v)
        {
            continue;
        }
        track(d, id, &raw);
        if stored.contains(&raw) {
            // It ends the text that was being written, here too.
            if let (Event::Assistant(_), Some(l)) = (&ev, live(d).get_mut(&id)) {
                l.partial.clear();
            }
            continue;
        }
        if let Some(t) = text_delta(&ev) {
            write_on(d, id, t);
        }
        // The rest of the streaming: starts, stops, thinking, tool input.
        if matches!(&ev, Event::Other(v) if v["type"] == "stream_event") {
            continue;
        }
        if let Event::Init(i) = &ev {
            d.db(|s| s.set_agent_session(id, &i.session_id))?;
        }
        let cost = match &ev {
            Event::Result(r) => {
                let before = d.db(|s| s.agent_session_total(id, &r.session_id))?;
                mellifer_core::turn_cost(r.total_cost_usd, before)
            }
            _ => 0.0,
        };
        if exec::keep_event(&ev) {
            keep(d, id, &raw, cost, matches!(ev, Event::Assistant(_)))?;
        }
    }
    let group = proc.stopper();
    let out = proc.wait().await.map_err(|e| bad(e.to_string()))?;
    let _ = group.stop_group();
    if let Some(at) = limit.resume_at(out.result.as_ref(), mellifer_store::now())
        && let Some(l) = live(d).get_mut(&id)
    {
        l.limited = Some(at);
    }
    match exec::error_text(&out) {
        Some(e) => Err(bad(e)),
        None => Ok(Ended::Well),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_new_agent_hears_what_was_said() {
        let user = |t: &str| json!({"type": USER_MESSAGE, "text": t});
        assert_eq!(handoff(&[user("hi")]), None);
        let claude = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "name": "Bash"}, {"type": "text", "text": "from claude"}]}});
        let codex = json!({"method": "item/completed", "params": {"item":
            {"type": "agentMessage", "text": "from codex"}}});
        let t = handoff(&[user("one"), claude.clone(), codex, user("two")]).unwrap();
        assert!(t.contains("User: one\n\nAgent: from claude\n\nAgent: from codex\n<"));
        assert!(!t.contains("two"), "the next message is not history");
        // The end of a long conversation matters most.
        let t = handoff(&[user(&"x".repeat(MAX_HANDOFF)), claude, user("two")]).unwrap();
        assert!(t.contains("from claude") && !t.contains("xxx"));
    }

    #[test]
    fn folders_on_a_box_are_quoted() {
        assert_eq!(cd_script("~"), "cd -- \"$HOME\" && pwd -P");
        assert_eq!(
            cd_script("~/a b"),
            format!("cd -- \"$HOME\"{} && pwd -P", shell_quote("/a b"))
        );
        assert_eq!(
            cd_script("/x;rm"),
            format!("cd -- {} && pwd -P", shell_quote("/x;rm"))
        );
    }

    #[test]
    fn projects_are_named_after_their_folder() {
        assert_eq!(folder_name("C:\\src\\web"), "web");
        assert_eq!(folder_name("/home/a/api/"), "api");
        assert_eq!(folder_name("/"), "/");
    }
}
