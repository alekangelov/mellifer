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
use std::time::Duration;

use mellifer_core::activity::Tracker;
use mellifer_core::remote::{LINK_EVENT, Remote, shell_quote};
use mellifer_core::session::ChatOptions;
use mellifer_core::{How, Id, Project, Session, SessionKind, SessionState};
use mellifer_protocol::copies::NewCopy;
use mellifer_protocol::{
    ChatMessage, EventView, Now, ProjectView, SessionFeed, USER_MESSAGE, Waiting,
};

use crate::acp::Ended;
use crate::late::or_stopped;
use crate::{Daemon, Error, Result, Stopper, attach, boxes, ends, limits, talk};

const NEW_CHAT: &str = "New chat";

/// A chat that is answering.
#[derive(Debug, Default)]
pub(crate) struct LiveChat {
    pub(crate) stopper: Option<Stopper>,
    stop_requested: bool,
    /// Only for the next message: the agent is to have this one.
    pub(crate) makes_room: bool,
    /// The answer's text since the last stored event.
    pub(crate) partial: String,
    /// What the agent does.
    pub(crate) now: Tracker,
    /// What it asks the user, oldest first.
    pub(crate) questions: Vec<mellifer_core::asks::Question>,
    /// How the answers to those of claude and codex get there.
    pub(crate) open: Vec<crate::asks::Open>,
    /// Messages to send when this answer is done.
    waiting: VecDeque<Waiting>,
    /// The last [`Waiting::n`] given out.
    last_n: u64,
    pub box_name: Option<String>,
    /// The connection to its box is gone.
    away: bool,
    /// The box hasn't been reached with the message yet.
    pub(crate) unsent: bool,
    /// Stopped for an update, and the next service tells it to go on.
    goes_on: bool,
    /// Where it is being moved to.
    moving: Option<String>,
    /// Nothing is being written: the move can begin.
    parked: bool,
    /// The plan's usage limit ended this answer: when it is back.
    pub(crate) limited: Option<i64>,
    /// The user stopped it while it was being moved.
    stay_quiet: bool,
    /// Cut off for a move that came to nothing: it is to go on.
    go_on: bool,
    /// Only finds out what an agent on a box has running, which rested when
    /// the last service ended. Nobody waits for an answer.
    rests: bool,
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
    pub(crate) stopped: bool,
    /// The box has it.
    #[serde(default)]
    taken: bool,
    /// The box leaves a mark when it is over, so it can tell what was never
    /// there. Those of older versions didn't.
    #[serde(default)]
    marks: bool,
    /// Its answers are over. It is there for what it left running, or ends.
    #[serde(default)]
    pub(crate) rest: bool,
    /// The lines that an agent got which is answered as it goes.
    #[serde(default)]
    pub(crate) sent: Vec<String>,
    #[serde(default)]
    how: talk::How,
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
    let mut all = d.db(|s| s.sessions())?;
    all.retain(|s| s.project_id == id);
    let copy = |s: &&Session| s.copy.as_ref().is_some_and(|c| c.is_ready());
    if let Some(s) = all.iter().find(copy) {
        return Err(Error::Invalid(format!(
            "The chat “{}” has its own copy of this project. Keep its work as a branch or delete \
             the copy first.",
            s.title
        )));
    }
    let busy = all.iter().any(|s| live(d).contains_key(&s.id));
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
        crate::warm::forget(d, c);
        crate::snapshots::forget(d, c, project.clone(), false);
    }
    crate::history::tidy_soon(d);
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
    create_in(d, project, kind, options, first, None, None)
}

/// The same, with a copy of the project of its own (see `copies.rs`).
pub fn create_in(
    d: &Daemon,
    project: Id,
    kind: SessionKind,
    options: ChatOptions,
    first: ChatMessage,
    copy: Option<NewCopy>,
    beside: Option<Id>,
) -> Result<Session> {
    options.check().map_err(Error::Invalid)?;
    if kind.is_chat() {
        crate::agents::of_chat(d, kind)?;
    }
    let place = match beside.filter(|_| !kind.is_chat()) {
        Some(id) => crate::copies::beside(d, project, id)?,
        None => None,
    };
    let title = match kind {
        SessionKind::Terminal => {
            let n = d
                .db(|s| s.sessions())?
                .iter()
                .filter(|s| s.project_id == project)
                .filter_map(|s| {
                    let n = s.title.strip_prefix("terminal ")?;
                    n.split(' ').next()?.parse::<u32>().ok()
                })
                .max()
                .unwrap_or(0);
            let name = format!("terminal {}", n + 1);
            place.as_ref().map_or(name.clone(), |c| c.named(&name))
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
            s.set_copy(x.id, copy.map(crate::copies::pending).as_ref())?;
        } else {
            s.set_copy(x.id, place.as_ref())?;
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
    let (session, project) = d.db(|s| Ok((s.session(id)?, s.workplace(id)?)))?;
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
        s.import_kept(id)?;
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
            l.makes_room |= !l.stop_requested;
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
        tokio::spawn(answer(d.clone(), id, project, message, None, None));
    }
    drop(chats);
    d.wake();
    d.db(|s| s.session(id))
}

/// The agent of chat `id` does something by itself, about what it left
/// running. Err: the chat is at work already.
pub(crate) fn goes_on(
    d: &Daemon,
    id: Id,
    r: crate::warm::Ready,
) -> std::result::Result<(), Box<crate::warm::Ready>> {
    let mut chats = live(d);
    let project = d.db(|s| {
        let p = s.workplace(id)?;
        s.set_session_state(id, SessionState::Working, None)?;
        Ok(p)
    });
    let (false, Ok(project)) = (chats.contains_key(&id), project) else {
        return Err(Box::new(r));
    };
    let l = LiveChat {
        box_name: project.box_name.clone(),
        ..Default::default()
    };
    chats.insert(id, l);
    drop(chats);
    d.wake();
    tokio::spawn(answer(d.clone(), id, project, GO_ON.into(), None, Some(r)));
    Ok(())
}

impl LiveChat {
    pub(crate) fn is_stopped(&self) -> bool {
        self.stop_requested
    }

    /// Its agent can wait for the next message.
    pub(crate) fn may_stay(&self) -> bool {
        !self.stop_requested && !self.goes_on && self.moving.is_none()
    }

    /// Stopped, and on a box: whether there is a connection to it. Not while
    /// it is moved: the move waits for the agent itself.
    pub(crate) fn stops_on_box(&self) -> Option<bool> {
        let stops = self.stop_requested && self.moving.is_none() && self.box_name.is_some();
        stops.then_some(self.away || self.unsent)
    }

    /// The user doesn't want this message done any more.
    pub(crate) fn is_off(&self) -> bool {
        self.stop_requested && !self.makes_room
    }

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
    let (mut feed, events) = stored_feed(d, id, after_seq, limit)?;
    feed.events = events
        .into_iter()
        .map(|e| EventView {
            seq: e.seq,
            at: e.at,
            event: event_of(&e.json),
        })
        .collect();
    Ok(feed)
}

/// A stored event as it is sent. One that is no JSON is `null`.
pub(crate) fn event_of(json: &str) -> serde_json::Value {
    let mut v = serde_json::from_str(json).unwrap_or_default();
    without_files(&mut v);
    v
}

/// [`feed`] without its events, and those as they are stored.
pub(crate) fn stored_feed(
    d: &Daemon,
    id: Id,
    after_seq: i64,
    limit: u32,
) -> Result<(SessionFeed, Vec<mellifer_store::StoredEvent>)> {
    d.inner.warm.looked(id);
    // Under the lock `keep` takes, so no text is both stored and partial.
    let chats = live(d);
    let events = d.db(|s| s.session_events(id, after_seq, limit))?;
    let l = chats.get(&id);
    let later = later(d, id)?;
    let feed = SessionFeed {
        resumes_at: later.map(|l| l.resume_at),
        events: Vec::new(),
        partial: l.map(|l| l.partial.clone()).unwrap_or_default(),
        working: l.is_some_and(|l| !l.rests || !l.waiting.is_empty()),
        waiting: l
            .map(|l| l.waiting.iter().cloned().collect())
            .unwrap_or_default(),
        away: l.is_some_and(|l| l.away),
        unsent: l.is_some_and(|l| l.unsent),
        moving: l.and_then(|l| l.moving.clone()),
        activity: l.map(|l| l.now.now().clone()).unwrap_or_default(),
        left: crate::left::of(d, id),
    };
    // Reading the events takes longest, and every agent that says something
    // waits for the lock on `chats`. So that is left to the caller.
    Ok((feed, events))
}

/// Whether a stored event can be sent as it is: one line of JSON that whoever
/// gets it can read, and no file in it that [`without_files`] would empty.
///
/// It reads every value and keeps none. Only skipping over them would let
/// through what fails on the other side, with all of the chat: half a
/// surrogate pair, a number that is too large, too many levels.
pub(crate) fn goes_as_it_is(json: &str) -> bool {
    !json.as_bytes().contains(&b'\n') && serde_json::from_str::<Plain>(json).is_ok()
}

/// See [`goes_as_it_is`].
struct Plain;

type Seen<E> = std::result::Result<Plain, E>;

impl<'de> serde::Deserialize<'de> for Plain {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Seen<D::Error> {
        d.deserialize_any(Plain)
    }
}

impl<'de> serde::de::Visitor<'de> for Plain {
    type Value = Plain;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("JSON without a file in it")
    }

    fn visit_bool<E>(self, _: bool) -> Seen<E> {
        Ok(Plain)
    }

    fn visit_i64<E>(self, _: i64) -> Seen<E> {
        Ok(Plain)
    }

    fn visit_u64<E>(self, _: u64) -> Seen<E> {
        Ok(Plain)
    }

    fn visit_f64<E>(self, _: f64) -> Seen<E> {
        Ok(Plain)
    }

    fn visit_unit<E>(self) -> Seen<E> {
        Ok(Plain)
    }

    fn visit_str<E: serde::de::Error>(self, s: &str) -> Seen<E> {
        match s {
            "base64" => Err(E::custom("a file")),
            _ => Ok(Plain),
        }
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut a: A) -> Seen<A::Error> {
        while a.next_element::<Plain>()?.is_some() {}
        Ok(Plain)
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut a: A) -> Seen<A::Error> {
        while a.next_entry::<Plain, Plain>()?.is_some() {}
        Ok(Plain)
    }
}

impl Held {
    /// What it is called on the box.
    pub(crate) fn name(&self) -> &str {
        &self.id
    }

    /// How long ago it was sent, see [`boxes::held_id`].
    fn age(&self) -> Option<Duration> {
        let at = self.id.split('-').nth(1)?;
        let at = Duration::from_nanos(u64::from_str_radix(at, 16).ok()?);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        now.ok()?.checked_sub(at)
    }

    /// When the box says that it was never there, that is certain.
    fn is_sure(&self) -> bool {
        // It forgets its marks after two weeks.
        let days = |n: u64| Duration::from_secs(n * 86_400);
        self.marks && !self.taken && self.age().is_some_and(|a| a < days(13))
    }

    /// It may go out now if it never did: nobody expects that of one from
    /// days ago.
    fn may_start(&self) -> bool {
        let day = Duration::from_secs(86_400);
        self.is_sure() && !self.stopped && self.age().is_some_and(|a| a < day)
    }
}

/// Why an answer on a box is lost, for the user: whether the message was sent
/// at all, and what they can do. `sure`: see [`Held::is_sure`].
fn lost_there(e: Error, sure: bool) -> Error {
    use mellifer_core::asks::{NOT_SENT, UNSURE};
    use mellifer_keep::link::{NEVER, OVER, RESTARTED};
    let text = e.to_string();
    let look = "Look at what changed, then send it again if you want that.";
    let never = text.contains(NEVER);
    let text = if never && sure {
        format!("{NOT_SENT} Send it again if you still want that.")
    } else if never {
        format!("The box knows nothing of this answer any more. {UNSURE} {look}")
    } else if text.contains(RESTARTED) || text.contains(OVER) {
        let mut all = text.chars();
        let first = all.next().map(char::to_uppercase);
        let first: String = first.into_iter().flatten().collect();
        format!("{first}{}. {UNSURE} {look}", all.as_str())
    } else {
        return e;
    };
    Error::Invalid(text)
}

/// Empty the bytes of pictures and other files an agent read. No screen shows
/// them, each is in its event twice, and they were most of what a chat sent.
/// They stay in the store.
fn without_files(v: &mut serde_json::Value) {
    use serde_json::Value;
    match v {
        Value::Array(a) => a.iter_mut().for_each(without_files),
        Value::Object(o) => {
            let coded = o.get("type").is_some_and(|t| t == "base64");
            for (k, v) in o.iter_mut() {
                match v {
                    Value::String(s) if k == "base64" || (coded && k == "data") => s.clear(),
                    v => without_files(v),
                }
            }
        }
        _ => {}
    }
}

/// What the chats do that are at work, or wait for a limit.
pub(crate) fn now(d: &Daemon) -> Result<BTreeMap<Id, Now>> {
    let mut out: BTreeMap<Id, Now> = live(d)
        .iter()
        .map(|(id, l)| {
            let now = Now {
                activity: l.now.now().clone(),
                away: l.away,
                unsent: l.unsent,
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
        crate::warm::stop_left(d, id);
        return Vec::new();
    };
    l.makes_room = false;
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
        if !held.contains(&id) {
            crate::asks::give_up(d, id);
        }
        if held.contains(&id) {
            live(d).remove(&id);
        } else if d.inner.go_on.load(std::sync::atomic::Ordering::SeqCst) {
            stop_for_now(d, id);
        } else {
            stop(d, id);
        }
    }
}

/// Stop an answer on this computer so that the next service goes on with it,
/// and with the messages that wait.
fn stop_for_now(d: &Daemon, id: Id) {
    if live(d).get(&id).is_none_or(|l| l.moving.is_some()) {
        // A move puts itself right when the service is back.
        stop(d, id);
        return;
    }
    let waiting = stop(d, id);
    let mut message: ChatMessage = GO_ON.into();
    for w in waiting {
        message.text.push_str("\n\n");
        message.text.push_str(&w.message.text);
        message.attachments.extend(w.message.attachments);
    }
    let Some(l) = live(d).get_mut(&id).map(|l| {
        // Nothing else to say: it needn't, if it ends well before the stop.
        l.goes_on = message.text == GO_ON;
        Later {
            resume_at: 0,
            message,
        }
    }) else {
        return;
    };
    let later = serde_json::to_string(&l).unwrap_or_default();
    if let Err(e) = d.db(|s| s.set_held(id, Some(&later))) {
        eprintln!("melliferd: chat {id} won't go on by itself: {e}");
    }
}

/// Chats that answer on this computer.
pub(crate) fn answering_here(d: &Daemon) -> u32 {
    let n = live(d).values().filter(|l| l.box_name.is_none()).count();
    n as u32
}

/// Chats on their way to or from a box.
pub(crate) fn moving(d: &Daemon) -> usize {
    live(d).values().filter(|l| l.moving.is_some()).count()
}

/// Go on with what was being answered on boxes when the last daemon ended.
pub fn resume_held(d: &Daemon) {
    for (id, held) in d.db(|s| s.held()).unwrap_or_default() {
        if serde_json::from_str::<Later>(&held).is_ok() || crate::left::clear_away(d, id, &held) {
            continue;
        }
        let there = d.db(|s| s.workplace(id));
        let (Ok(held), Ok(project)) = (serde_json::from_str::<Held>(&held), there) else {
            let _ = d.db(|s| s.set_held(id, None));
            continue;
        };
        live(d).insert(
            id,
            LiveChat {
                box_name: project.box_name.clone(),
                stop_requested: held.stopped,
                rests: held.rest,
                ..Default::default()
            },
        );
        if !held.rest {
            let _ = d.db(|s| s.set_session_state(id, SessionState::Working, None));
        }
        let message = held.message.clone();
        tokio::spawn(answer(d.clone(), id, project, message, Some(held), None));
    }
}

pub fn remove(d: &Daemon, id: Id) -> Result<()> {
    if live(d).contains_key(&id) {
        return Err(Error::Invalid(
            "this chat is still answering; stop it first".into(),
        ));
    }
    let (project, copy) = d.db(|s| {
        let r = (s.workplace(id)?, s.session(id)?.copy);
        s.remove_session(id)?;
        Ok(r)
    })?;
    if let Some(c) = copy {
        crate::copies::left(d, c, project.box_name.clone());
    }
    crate::warm::forget(d, id);
    crate::snapshots::forget(d, id, project, false);
    crate::history::tidy_soon(d);
    Ok(())
}

/// Chats answering on box `name`.
pub(crate) fn running_on(d: &Daemon, name: &str) -> u32 {
    live(d)
        .values()
        .filter(|l| l.box_name.as_deref() == Some(name))
        .count() as u32
        + crate::left::on_box(d, name)
}

/// Answer `message`, then whatever was sent meanwhile. With `own` hear what
/// that agent does by itself first; `message` is nothing then.
async fn answer(
    d: Daemon,
    id: Id,
    mut project: Project,
    mut message: ChatMessage,
    mut held: Option<Held>,
    mut own: Option<crate::warm::Ready>,
) {
    let heard = d.db(|s| s.last_session_seq(id)).unwrap_or(0);
    loop {
        let ready = match &held {
            _ if own.is_some() => Ok(true),
            // It was sent, and its folder is there.
            Some(_) => Ok(true),
            None => crate::copies::before(&d, id, &mut project).await,
        };
        let sure = held.as_ref().is_none_or(Held::is_sure);
        let mut r = match ready {
            Ok(true) if let Some(r) = own.take() => {
                or_stopped(&d, id, talk::by_itself(&d, id, &project, r)).await
            }
            Ok(true) => {
                let turn = turn(&d, id, &project, &message, held.take(), false);
                or_stopped(&d, id, turn).await
            }
            Ok(false) => not_begun(&d, id, &message),
            Err(e) => Err(e),
        };
        if matches!(r, Ok(Ended::Gone)) {
            // The agent forgot its session: a new one is told what was said.
            r = match d.db(|s| s.forget_agent_session(id)) {
                Ok(()) => {
                    let turn = turn(&d, id, &project, &message, None, true);
                    or_stopped(&d, id, turn).await
                }
                Err(e) => Err(e),
            };
        }
        if matches!(r, Ok(Ended::NotBegun)) {
            r = not_begun(&d, id, &message);
        }
        if project.box_name.is_none() && !matches!(r, Err(Error::StillThere(_))) {
            crate::left::chat_agent(&d, id, None);
        }
        let mut r = r.map(|_| ());
        if project.box_name.is_some() {
            r = r.map_err(|e| lost_there(e, sure));
        }
        let mut chats = live(&d);
        let Some(l) = chats.get_mut(&id) else { return };
        if project.box_name.is_some() {
            let _ = d.db(|s| match s.held_by(id)? {
                // What it left running is still there.
                Some(h) if crate::left::is_rest(&h) => Ok(()),
                _ => s.set_held(id, None),
            });
        }
        let rested = std::mem::take(&mut l.rests);
        (l.away, l.unsent) = (false, false);
        l.partial.clear();
        l.questions.clear();
        l.open.clear();
        l.now = Tracker::default();
        let stopped = l.stop_requested;
        // What comes next takes the place of the error. This one the user has
        // to see: nobody else knows whether the message was done.
        let unsure = r.as_ref().err().map(Error::to_string);
        let unsure = unsure.filter(|e| !stopped && e.contains(mellifer_core::asks::UNSURE));
        if let Some(text) = unsure.filter(|_| l.moving.is_some() || !l.waiting.is_empty()) {
            let e =
                serde_json::json!({"type": mellifer_core::asks::NOTE, "text": text}).to_string();
            if let Err(e) = d.db(|s| s.append_session_event(id, &e, 0.0)) {
                eprintln!("melliferd: chat {id}: {e}");
            }
        }
        if std::mem::take(&mut l.goes_on) && r.is_ok() {
            // It was done before it heard of the stop.
            let _ = d.db(|s| s.set_held(id, None));
        }
        if l.moving.is_some() {
            l.stopper = None;
            l.stop_requested = false;
            l.makes_room = false;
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
            l.makes_room = false;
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
            if rested && how.is_some() && s.last_session_seq(id)? == heard {
                // Told already, by the service before this one.
                return Ok(());
            }
            s.set_session_state(id, state, error.as_deref())?;
            ends::note(s, id, &project, how)
        });
        if let Err(e) = r {
            eprintln!("melliferd: chat {id}: {e}");
        }
        drop(chats);
        d.wake();
        crate::history::after_turn(&d, id);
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
        l.makes_room = false;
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
    crate::warm::forget(d, id);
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
    // Its session and its folder are nobody's then.
    crate::warm::end_of(d, id).await;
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
            tokio::spawn(answer(d.clone(), id, project, m, None, None));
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
    let mut chats = live(d);
    if let Some(l) = chats.get_mut(&id) {
        l.away = v["state"] == "lost";
        l.unsent = v["state"] == "unsent";
    }
    if v["state"] == "taken" {
        // A later service must not start it a second time.
        let r = d.db(|s| {
            let held = s.held_by(id)?;
            let held = held.and_then(|h| serde_json::from_str::<Held>(&h).ok());
            let Some(mut h) = held else { return Ok(()) };
            h.taken = true;
            s.set_held(id, serde_json::to_string(&h).ok().as_deref())
        });
        if let Err(e) = r {
            eprintln!("melliferd: chat {id}: {e}");
        }
    }
    drop(chats);
    d.wake();
    true
}

pub(crate) fn set_stopper(d: &Daemon, id: Id, stopper: Stopper) {
    // On a box it goes on without the service.
    if live(d).get(&id).is_some_and(|l| l.box_name.is_none()) {
        crate::left::chat_agent(d, id, Some(stopper.pid()));
    }
    if let Some(l) = live(d).get_mut(&id) {
        if l.stop_requested {
            stopper.stop();
        }
        l.stopper = Some(stopper);
    }
}

/// One message and its answer. `Err` says why the agent couldn't finish.
///
/// The chat waits for `what`. False if it was stopped, and not to make room
/// for the next message.
pub(crate) fn waits(d: &Daemon, id: Id, what: &str) -> bool {
    let mut chats = live(d);
    let Some(l) = chats.get_mut(&id) else {
        return false;
    };
    l.now.waits(Some(what));
    !l.is_off()
}

/// Asked right before the agent gets the message: a stop can come at any
/// moment before, while the files are noted or a copy is made. An answer that
/// is going on already on a box is stopped there, see [`set_stopper`].
pub(crate) fn begins(d: &Daemon, id: Id, on: Option<&Remote>) -> bool {
    on.and_then(|r| r.link.as_ref()).is_some_and(|l| l.again)
        || !live(d).get(&id).is_some_and(LiveChat::is_off)
}

/// Stopped before the agent got `message`. Going on starts with it then.
fn not_begun(d: &Daemon, id: Id, message: &ChatMessage) -> Result<Ended> {
    if live(d).get(&id).is_some_and(|l| l.goes_on)
        && let Some(mut l) = later(d, id)?
    {
        l.message = message.clone();
        let l = serde_json::to_string(&l).unwrap_or_default();
        d.db(|s| s.set_held(id, Some(&l)))?;
        return Err(Error::Invalid("stopped before it began".into()));
    }
    Ok(Ended::Well)
}

/// Wait until the user allows what the files would start where the chat works.
/// False: it was stopped.
async fn may_start(d: &Daemon, id: Id, project: &Project) -> Result<bool> {
    // The user may be taking something back in this folder.
    if !crate::acts::wait_for(d, project, |what| waits(d, id, what)).await {
        return Ok(false);
    }
    let dir = std::path::Path::new(&project.path);
    if !dir.is_dir() {
        // The start says what is wrong.
        return Ok(true);
    }
    let kind = d.db(|s| s.session(id))?.kind;
    let agent = crate::agents::of_chat(d, kind)?.id;
    let wait = |waits: bool| {
        let mut chats = live(d);
        let Some(l) = chats.get_mut(&id) else {
            return false;
        };
        l.now.waits(waits.then_some(crate::acp::YOU));
        !l.is_off()
    };
    crate::gate::ready(d, crate::gate::Who::Chat(id), agent, dir, wait).await
}

/// The chat as it is now, in a mode that its agent has there.
fn fitted(d: &Daemon, id: Id, project: &Project, held: bool) -> Result<Session> {
    let mut session = d.db(|s| s.session(id))?;
    let set = &mut session.options;
    let fits = crate::agents::fit(d, session.kind, project.box_name.is_some(), set.mode);
    if !held && set.mode != fits {
        // It came from a box, say, or an older app set it. It may do less
        // now, never more, and the chat says so.
        set.mode = fits;
        let text = format!(
            "{} This chat is on \"{}\" now.",
            mellifer_core::agents::CANT_ASK,
            fits.name()
        );
        let note = serde_json::json!({"type": mellifer_core::asks::NOTE, "text": text});
        d.db(|s| {
            s.set_session_options(id, session.kind, &session.options)?;
            s.append_session_event(id, &note.to_string(), 0.0)
        })?;
    }
    Ok(session)
}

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
    let mut session = fitted(d, id, project, held.is_some())?;
    if held.is_none() && !crate::late::told(d, id, project).await? {
        return Ok(Ended::NotBegun);
    }
    if project.box_name.is_none() {
        // First: it could still change what is asked about next.
        crate::warm::gone(d, id).await;
        crate::left::chat_is_free(d, id).await?;
        if !may_start(d, id, project).await? {
            return Ok(Ended::NotBegun);
        }
        // Until the answer the user could choose something else.
        session = fitted(d, id, project, held.is_some())?;
    }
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
                let to = crate::copies::other_folder(&events, project);
                let to = to.as_deref().unwrap_or(
                    "This conversation was just moved to another computer, together with the \
                     folder's files. Paths differ from the ones mentioned, and files that git \
                     ignores (.env, installed packages, build output) did not come along.\n\n",
                );
                before.insert_str(0, to);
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
        if let Some(t) = crate::copies::told(&session) {
            text.insert_str(0, &t);
        }
    }
    if held.is_none() && !again {
        crate::history::before_turn(d, id).await?;
    }
    let instructions = d.db(|s| s.instructions(id))?;
    let mut ahead = None;
    if held.is_none() && !again {
        // The user may be taking something back in this folder.
        if !crate::acts::wait_for(d, project, |what| waits(d, id, what)).await {
            return not_begun(d, id, message);
        }
        if let Some(l) = live(d).get_mut(&id) {
            l.now.waits(None);
        }
        let host = on.map(|n| d.db(|s| s.box_named(n))).transpose()?;
        if session.kind == SessionKind::Claude && crate::warm::is_ready(d, id).await {
            ahead = crate::snapshots::ahead(d, id, project, &message.text);
        }
        if ahead.is_none() {
            crate::snapshots::before(d, id, project, host.as_ref(), &message.text).await;
        }
    }
    let after = match &held {
        Some(h) => h.after_seq,
        None => d.db(|s| s.last_session_seq(id))?,
    };
    let how = match &held {
        Some(h) => h.how.clone(),
        None => talk::How::new(d, &session)?,
    };
    let mut hold = None;
    let remote = match &project.box_name {
        Some(name) => {
            let host = d.db(|s| s.box_named(name))?;
            boxes::checked(&host)?;
            let mut r = boxes::remote_for(d, &host, &project.path);
            r.port = session.port;
            if let Some(l) = &mut r.link {
                match &held {
                    Some(h) => {
                        (l.id, l.again) = (h.id.clone(), true);
                        l.or_start = h.may_start();
                    }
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
                            taken: false,
                            marks: true,
                            rest: false,
                            sent: Vec::new(),
                            how: how.clone(),
                        };
                        hold = Some(serde_json::to_string(&h).unwrap_or_default());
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
        crate::warm::gone(d, id).await;
        if hold.is_some() {
            d.db(|s| s.set_held(id, hold.as_deref()))?;
        }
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
    let t = talk::Turn {
        hold,
        session: &session,
        project,
        text,
        media,
        folders: attach::folders(message),
        instructions,
        remote,
        after,
        how,
        stored,
        sent: held.map(|h| h.sent).unwrap_or_default(),
        ahead: ahead.as_ref(),
    };
    let out = match agent.how {
        How::Codex => talk::codex(d, t).await,
        _ => talk::claude(d, t).await,
    };
    if let Some(a) = &ahead {
        a.done().await;
    }
    out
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
    fn pictures_an_agent_read_are_not_sent() {
        let mut v = json!({"type": "user", "tool_use_result": {"file": {"base64": "AAAA", "x": 1}},
            "message": {"content": [{"type": "tool_result", "content": [
                {"type": "image", "source": {"type": "base64", "data": "AAAA"}},
                {"type": "text", "text": "seen", "data": "kept"}]}]}});
        without_files(&mut v);
        assert!(!v.to_string().contains("AAAA"));
        assert!(v.to_string().contains("kept") && v.to_string().contains("seen"));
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
