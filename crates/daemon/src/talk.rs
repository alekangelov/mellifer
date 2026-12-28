//! One answer of claude or codex in a chat. Its questions go to the user
//! (`asks.rs`), and it stays ready for the next message (`warm.rs`), unless
//! a schedule sent the message: nobody is there then, and what it may cost is
//! counted by its process.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use mellifer_core::asks::UNSURE;
use mellifer_core::remote::Remote;
use mellifer_core::session::{ChatMode, Media};
use mellifer_core::{Agent, Id, Project, Session, SessionKind, turn_cost};
use mellifer_runner_claude::{self as claude, Event, OnSend, text_delta};
use mellifer_runner_codex as codex;

use crate::acp::{Ended, note_sent};
use crate::asks::Asks;
use crate::chats::{begins, keep, link_event, live, set_stopper, track, write_on};
use crate::snapshots::Ahead;
use crate::{Daemon, Error, Result, Stopper, boxes, exec, gate, left, limits, warm};

pub(crate) struct Turn<'a> {
    pub session: &'a Session,
    pub project: &'a Project,
    pub text: String,
    pub media: Vec<Media>,
    /// Folders of the files that came with the message.
    pub folders: Vec<String>,
    pub instructions: Option<String>,
    pub remote: Option<Remote>,
    /// Nothing of this answer is stored before this event.
    pub after: i64,
    pub how: How,
    /// To be noted before a new process gets it on a box, see
    /// [`crate::chats::Held`].
    pub hold: Option<String>,
    /// What an earlier service stored and sent of it.
    pub stored: HashSet<String>,
    pub sent: Vec<String>,
    /// The snapshot that is taken meanwhile.
    pub ahead: Option<&'a Ahead>,
}

/// How its agent is talked to. Kept with an answer on a box: whoever goes on
/// with it has to do the same.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct How {
    /// The message's name. Empty: it gets one message and its input ends, as
    /// all did before there were questions.
    #[serde(default)]
    pub uuid: String,
    /// The user is asked.
    #[serde(default)]
    pub asks: bool,
}

impl How {
    pub fn new(d: &Daemon, session: &Session) -> Result<How> {
        if crate::schedules::sends(d, session.id)? {
            return Ok(How::default());
        }
        Ok(How {
            uuid: crate::asks::uuid(),
            asks: session.options.mode != ChatMode::Plan,
        })
    }

    fn talks(&self) -> bool {
        !self.uuid.is_empty()
    }
}

fn bad(e: impl ToString) -> Error {
    Error::Invalid(mellifer_core::remote::printable(&e.to_string(), 2000))
}

impl Turn<'_> {
    fn on_send(&self, d: &Daemon) -> Option<OnSend> {
        let link = self.remote.as_ref().is_some_and(|r| r.link.is_some());
        let (d, id) = (d.clone(), self.session.id);
        link.then(|| OnSend(std::sync::Arc::new(move |l: &str| note_sent(&d, id, l))))
    }

    fn hearing<'a>(&'a self, d: &'a Daemon, bin: &'a Path, with: String) -> Result<Hearing<'a>> {
        let s = self.session;
        Ok(Hearing {
            d,
            id: s.id,
            project: self.project,
            bin,
            stored: &self.stored,
            asks: Asks::new(d, s.id, self.project, s.kind, self.after, &self.stored)?,
            with,
            folders: Vec::new(),
            start: warm::Start::now(self.project, &d.inner.warm.home(), bin),
            used: false,
            ahead: self.ahead,
        })
    }

    /// What a process that is used again must have been started with, but for
    /// its session.
    fn started_with(&self) -> String {
        serde_json::json!([
            self.session.kind,
            self.session.options,
            self.project.path,
            self.session.port,
            self.instructions,
            self.how.asks,
        ])
        .to_string()
    }
}

fn key(with: &str, session: Option<&str>) -> String {
    format!("{} {with}", session.unwrap_or_default())
}

/// An agent that was ready got the message and ended without a word. It isn't
/// sent again by itself: what it asks for may be done already.
fn gone(who: &str) -> Error {
    bad(format!(
        "{who} ended without a word. {UNSURE} Look at what changed, then send it again if you \
         want that."
    ))
}

/// What an answer needs while it comes, and its agent after it.
struct Hearing<'a> {
    d: &'a Daemon,
    id: Id,
    project: &'a Project,
    bin: &'a Path,
    stored: &'a HashSet<String>,
    asks: Asks<'a>,
    /// What the agent was started with, but for its session.
    with: String,
    folders: Vec<String>,
    start: warm::Start,
    /// It was ready, and got the message without a new process.
    used: bool,
    ahead: Option<&'a Ahead>,
}

impl Hearing<'_> {
    async fn keep(self, agent: warm::Agent, session: Option<&str>) {
        let key = key(&self.with, session);
        let on = self.project.box_name.clone();
        let r = warm::Ready::new(agent, key, self.folders, self.start, on);
        warm::keep(self.d, self.id, self.project, r, self.bin).await;
    }

    /// Its answer is over, and it gets no other message.
    fn leave(&self, agent: warm::Agent, kind: SessionKind) {
        if self.project.box_name.is_some() {
            left::rests(self.d, self.id, true);
        }
        self.lost(kind);
        warm::leave(self.d, self.id, agent);
    }

    /// It is gone, or ends now.
    fn lost(&self, kind: SessionKind) {
        let (d, id) = (self.d, self.id);
        if live(d).get(&id).is_some_and(|l| l.is_stopped()) {
            // The user knows why.
            return left::set(d, id, &[], None);
        }
        left::ended(
            d,
            id,
            &format!("{} ended, and that with it.", left::name(kind)),
        );
    }
}

/// What an agent that is ready does without a message, about what it left
/// running.
pub(crate) async fn by_itself(
    d: &Daemon,
    id: Id,
    project: &Project,
    r: warm::Ready,
) -> Result<Ended> {
    let warm::Agent::Claude(_) = &r.agent else {
        return Ok(Ended::Well);
    };
    if project.box_name.is_some() {
        left::rests(d, id, false);
    }
    let bin = match project.box_name {
        None => d.inner.cfg.claude_bin.clone(),
        Some(_) => boxes::box_bin(Agent::Claude),
    };
    let after = d.db(|s| s.last_session_seq(id))?;
    let (kind, stored) = (SessionKind::Claude, HashSet::new());
    let h = Hearing {
        d,
        id,
        project,
        bin: &bin,
        stored: &stored,
        asks: Asks::new(d, id, project, kind, after, &stored)?,
        with: r.with().into(),
        folders: r.folders,
        start: r.start,
        used: false,
        ahead: None,
    };
    let warm::Agent::Claude(p) = r.agent else {
        return Ok(Ended::Well);
    };
    hear_claude(h, p).await
}

/// Whether the agent may stay after this answer.
fn stays(d: &Daemon, id: Id) -> bool {
    live(d).get(&id).is_some_and(|l| l.may_stay())
}

pub(crate) async fn codex(d: &Daemon, mut t: Turn<'_>) -> Result<Ended> {
    let id = t.session.id;
    let local = t.remote.is_none();
    let bin = match local {
        true => d.inner.cfg.codex_bin.clone(),
        false => boxes::box_bin(Agent::Codex),
    };
    let with = t.started_with();
    let mut cfg =
        codex::RunConfig::new(PathBuf::from(&t.project.path), std::mem::take(&mut t.text));
    cfg.port = t.session.port;
    cfg.resume = t.session.agent_session.clone();
    cfg.media = std::mem::take(&mut t.media);
    cfg.model = t.session.options.model.clone();
    cfg.effort = t.session.options.effort.clone();
    cfg.developer_instructions = t.instructions.clone();
    match t.session.options.mode {
        ChatMode::Edit => {}
        // Nobody is there to ask.
        ChatMode::Ask if t.how.asks => {}
        ChatMode::Ask | ChatMode::Plan => cfg.sandbox = "read-only".into(),
    }
    if t.how.asks {
        let asks_first = t.session.options.mode == ChatMode::Ask;
        // "untrusted": every command but the few that only look, and every
        // change of a file.
        let policy = if asks_first {
            "untrusted"
        } else {
            "on-request"
        };
        cfg.approval_policy = policy.into();
    }
    if t.how.talks() {
        cfg.talk = Some(codex::Talk {
            stay: true,
            sent: std::mem::take(&mut t.sent),
            on_send: t.on_send(d),
        });
    }
    cfg.codex_bin = bin.clone();
    cfg.remote = t.remote.take();
    cfg.partial = true;

    let mut ready = None;
    let want = warm::Want {
        key: key(&with, cfg.resume.as_deref()),
        folders: &[],
        bin: &bin,
    };
    let warm = warm::take(d, id, t.project, &want).await;
    let mut h = t.hearing(d, &bin, with)?;
    if !begins(d, id, cfg.remote.as_ref()) {
        if let Some(r) = warm {
            warm::keep(d, id, t.project, r, &bin).await;
        }
        return Ok(Ended::NotBegun);
    }
    if let Some(r) = warm
        && let warm::Agent::Codex(mut p) = r.agent
        && p.again(&cfg)
    {
        h.start = r.start;
        ready = Some(p);
    }
    h.used = ready.is_some();
    let proc = match ready {
        Some(r) => r,
        None => {
            hold(d, &t)?;
            let (p, stamp) = gate::codex(d, &cfg).await?;
            h.start.stamp = stamp;
            Box::new(p)
        }
    };
    hear_codex(h, proc).await
}

/// Before a new process gets the message on a box.
fn hold(d: &Daemon, t: &Turn<'_>) -> Result<()> {
    match &t.hold {
        Some(h) => d.db(|s| s.set_held(t.session.id, Some(h))),
        None => Ok(()),
    }
}

async fn hear_codex(mut h: Hearing<'_>, mut proc: Box<codex::Run>) -> Result<Ended> {
    let (d, id) = (h.d, h.id);
    set_stopper(d, id, Stopper::Codex(proc.stopper()));
    let talker = proc.talker();
    let mut any = false;
    while !proc.is_over() {
        let Some((raw, ev)) = proc.next_raw().await.map_err(bad)? else {
            break;
        };
        // Such a line can still be about the answer before.
        any |= !matches!(ev, codex::Event::Other(_));
        match &ev {
            codex::Event::Other(v) if link_event(d, id, v) => continue,
            codex::Event::Ask(a) => {
                h.asks.codex(&talker, (**a).clone()).await?;
                continue;
            }
            codex::Event::Settled(a) => {
                h.asks.settle(a)?;
                continue;
            }
            _ => {}
        }
        track(d, id, &raw);
        if h.stored.contains(&raw) {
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
    if proc.is_idle() && stays(d, id) {
        let session = proc.session_id().map(str::to_string);
        h.keep(warm::Agent::Codex(proc), session.as_deref()).await;
        return Ok(Ended::Well);
    }
    let out = if proc.is_over() {
        let out = proc.outcome();
        h.leave(warm::Agent::Codex(proc), SessionKind::Codex);
        out
    } else {
        let group = proc.stopper();
        let out = proc.wait().await.map_err(bad)?;
        let _ = group.stop_group();
        h.lost(SessionKind::Codex);
        left::forget(d, id);
        out
    };
    if h.used && !any && !out.stop_requested {
        return Err(gone("Codex"));
    }
    match out.succeeded() {
        true => Ok(Ended::Well),
        false => Err(bad(out
            .error_text()
            .unwrap_or_else(|| "codex stopped without an answer".into()))),
    }
}

pub(crate) async fn claude(d: &Daemon, mut t: Turn<'_>) -> Result<Ended> {
    let id = t.session.id;
    let local = t.remote.is_none();
    let bin = match local {
        true => d.inner.cfg.claude_bin.clone(),
        false => boxes::box_bin(Agent::Claude),
    };
    let with = t.started_with();
    let mut cfg =
        claude::RunConfig::new(PathBuf::from(&t.project.path), std::mem::take(&mut t.text));
    cfg.port = t.session.port;
    cfg.resume = t.session.agent_session.clone();
    cfg.media = std::mem::take(&mut t.media);
    cfg.add_dirs = t.folders.clone();
    cfg.model = t.session.options.model.clone();
    cfg.effort = t.session.options.effort.clone();
    cfg.append_system_prompt = t.instructions.clone();
    match t.session.options.mode {
        ChatMode::Edit => {}
        // Called "manual" in its help now; older ones only know this name.
        // Without somebody to ask it refuses.
        ChatMode::Ask => cfg.permission_mode = "default".into(),
        ChatMode::Plan => cfg.permission_mode = "plan".into(),
    }
    if t.how.asks {
        // They come with somebody to ask, and have no screen here yet.
        cfg.disallowed_tools = ["AskUserQuestion", "EnterPlanMode", "ExitPlanMode"]
            .map(String::from)
            .into();
    }
    if t.how.talks() {
        cfg.talk = Some(claude::Talk {
            uuid: t.how.uuid.clone(),
            ask: t.how.asks,
            stay: true,
            sent: std::mem::take(&mut t.sent),
            on_send: t.on_send(d),
        });
    } else {
        cfg.max_budget_usd = crate::schedules::budget(d, id)?;
    }
    cfg.claude_bin = bin.clone();
    cfg.remote = t.remote.take();
    cfg.partial = true;

    let mut ready = None;
    let want = warm::Want {
        key: key(&with, cfg.resume.as_deref()),
        folders: &t.folders,
        bin: &bin,
    };
    let warm = warm::take(d, id, t.project, &want).await;
    let mut h = t.hearing(d, &bin, with)?;
    h.folders = t.folders.clone();
    if !begins(d, id, cfg.remote.as_ref()) {
        if let Some(r) = warm {
            warm::keep(d, id, t.project, r, &bin).await;
        }
        return Ok(Ended::NotBegun);
    }
    if let Some(r) = warm
        && let warm::Agent::Claude(mut p) = r.agent
    {
        if !local {
            left::rests(d, id, false);
        }
        if p.again(&cfg) {
            // It may read more than it needs now, and goes on doing so.
            (h.folders, h.start) = (r.folders, r.start);
            ready = Some(p);
        }
    }
    h.used = ready.is_some();
    let proc = match ready {
        Some(r) => r,
        None => {
            if let Some(a) = t.ahead {
                // A start can run programs of the project.
                a.done().await;
            }
            hold(d, &t)?;
            let (p, stamp) = gate::claude(d, &cfg).await?;
            h.start.stamp = stamp;
            Box::new(p)
        }
    };
    hear_claude(h, proc).await
}

/// Its model answers: a tool can run after this.
fn does(ev: &Event) -> bool {
    match ev {
        Event::Assistant(_) | Event::Ask(_) => true,
        Event::Other(v) => v["type"] == "stream_event",
        _ => false,
    }
}

async fn hear_claude(mut h: Hearing<'_>, mut proc: Box<claude::Run>) -> Result<Ended> {
    let (d, id) = (h.d, h.id);
    set_stopper(d, id, Stopper::Claude(proc.stopper()));
    let talker = proc.talker();
    let mut limit = limits::Watch::default();
    let mut any = false;
    while !proc.is_over() {
        let Some((raw, ev)) = proc.next_raw().await.map_err(bad)? else {
            break;
        };
        // Such a line can still be about the answer before.
        any |= !matches!(ev, Event::Other(_));
        limit.see(&ev);
        if let Some(a) = h.ahead
            && does(&ev)
        {
            a.over();
        }
        match &ev {
            Event::Other(v) if link_event(d, id, v) => continue,
            Event::Ask(a) => {
                h.asks.claude(&talker, (**a).clone()).await?;
                continue;
            }
            Event::Settled(a) => {
                h.asks.settle(&serde_json::Value::from(a.as_str()))?;
                continue;
            }
            _ => {}
        }
        track(d, id, &raw);
        if h.stored.contains(&raw) {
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
                turn_cost(r.total_cost_usd, before)
            }
            _ => 0.0,
        };
        if exec::keep_event(&ev) {
            keep(d, id, &raw, cost, matches!(ev, Event::Assistant(_)))?;
        }
    }
    if proc.is_idle() && stays(d, id) {
        let session = proc.session_id().map(str::to_string);
        h.keep(warm::Agent::Claude(proc), session.as_deref()).await;
        return Ok(Ended::Well);
    }
    let out = if proc.is_over() {
        let out = proc.outcome();
        h.leave(warm::Agent::Claude(proc), SessionKind::Claude);
        out
    } else {
        let group = proc.stopper();
        let out = proc.wait().await.map_err(bad)?;
        let _ = group.stop_group();
        h.lost(SessionKind::Claude);
        left::forget(d, id);
        out
    };
    let stopped = live(d).get(&id).is_none_or(|l| l.is_stopped());
    if h.used && !any && !stopped {
        return Err(gone("Claude"));
    }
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
