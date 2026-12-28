//! Chats the user had with claude and codex outside Mellifer: found, brought
//! in, gone on with, and taken out again. The agents' files are only read.
//!
//! Bringing in goes on in the background, the newest chats first, in small
//! steps: a history can be gigabytes, and the store has one lock.

pub mod files;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mellifer_core::history::{Event, IMPORTED, Ours, anew, is_asked, is_said};
use mellifer_core::{Id, Project, Session, SessionKind};
use mellifer_protocol::IdParams;
use mellifer_protocol::start::{
    BringParams, Earlier, EarlierParams, Elsewhere, History, Looked, Open, TakeOutParams, method,
};
use mellifer_store::{Import, now};
use serde_json::Value;
use tokio::sync::Notify;

use crate::api::{R, ok, params};
use crate::{Daemon, Error, Result, chats, start};
use files::{Chat, Heads, Places, Roots};

/// Goes up when the same file gives other events than before.
const READER: i64 = 1;
/// Chats this new are put in the sidebar, but not more than that of a project.
const RECENT: i64 = 30 * 86_400;
const LISTED: usize = 20;
/// Written to this lately, a file is in use.
const JUST_NOW: i64 = 90;
/// An answer about other windows is good for this long.
const KEEP: Duration = Duration::from_secs(20);
/// Between two steps of the background work, so that others get the store.
const BREATH: Duration = Duration::from_millis(4);

#[derive(Default)]
pub(crate) struct State {
    places: Mutex<Places>,
    heads: Mutex<Heads>,
    now: Mutex<History>,
    /// There is something to bring in.
    more: Notify,
    /// There is something to delete.
    tidy: Notify,
    asked: Mutex<HashMap<Id, (Instant, Elsewhere)>>,
    /// Whose files are being read, by the agents' names for the chats.
    reading: Mutex<HashSet<String>>,
    /// Somebody wrote to an agent here.
    used: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl State {
    pub(crate) fn new(places: Places) -> Self {
        Self {
            places: Mutex::new(places),
            ..Default::default()
        }
    }
}

impl Daemon {
    /// Look for chats there instead of in the user's own folders.
    pub fn read_history_from(&self, places: Places) {
        *lock(&self.inner.history.places) = places;
    }
}

pub(crate) async fn handle(d: &Daemon, m: &str, p: &Value) -> Option<R> {
    answer(d, m, p.clone()).await.transpose()
}

async fn answer(
    d: &Daemon,
    m: &str,
    p: Value,
) -> std::result::Result<Option<Value>, mellifer_protocol::RpcError> {
    Ok(Some(match m {
        method::LOOK => ok(look(d).await?)?,
        method::BRING => ok(bring(d, params(p)?).await?)?,
        method::LIST => ok(list(d, params(p)?)?)?,
        method::OPEN => ok(open(d, params::<IdParams>(p)?.id).await?)?,
        method::ELSEWHERE => ok(elsewhere(d, params::<IdParams>(p)?.id).await?)?,
        method::TAKE_OUT => ok(take_out(d, params::<TakeOutParams>(p)?.project_id)?)?,
        _ => return Ok(None),
    }))
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    let r = tokio::task::spawn_blocking(f).await;
    r.map_err(|e| Error::Invalid(e.to_string()))
}

pub(crate) fn view(d: &Daemon) -> History {
    let mut h = lock(&d.inner.history.now).clone();
    let used = &d.inner.history.used;
    if !used.load(Ordering::Relaxed) {
        h.fresh = !d.db(|s| s.was_used()).unwrap_or(true);
        used.store(!h.fresh, Ordering::Relaxed);
    }
    h
}

fn recount(d: &Daemon) -> Result<()> {
    let all = d.db(|s| s.imported())?;
    lock(&d.inner.history.now).projects = all.into_iter().collect();
    d.wake();
    Ok(())
}

fn stopping(d: &Daemon) -> bool {
    *d.shutdown_requested().borrow()
}

// ---- finding ----

async fn look(d: &Daemon) -> Result<Looked> {
    let d2 = d.clone();
    let mut found = blocking(move || -> Result<Looked> {
        let at = lock(&d2.inner.history.places).clone();
        let ours = d2.db(|s| s.own_agent_sessions())?;
        let mut heads = lock(&d2.inner.history.heads);
        Ok(files::look(&at, &mut heads, &ours))
    })
    .await??;
    let open = d.db(|s| s.projects())?;
    for f in &mut found.projects {
        let same = |p: &&Project| p.box_name.is_none() && Path::new(&p.path) == Path::new(&f.path);
        f.project_id = open.iter().find(same).map(|p| p.id);
    }
    Ok(found)
}

async fn bring(d: &Daemon, p: BringParams) -> Result<Vec<Project>> {
    let mut out = Vec::new();
    for path in &p.paths {
        let project = chats::add_project(d, path, None).await?;
        d.db(|s| s.want_history(project.id))?;
        out.push(project);
    }
    lock(&d.inner.history.now).working = !out.is_empty();
    d.inner.history.more.notify_one();
    d.wake();
    Ok(out)
}

fn list(d: &Daemon, p: EarlierParams) -> Result<Vec<Earlier>> {
    let limit = if p.limit == 0 { 200 } else { p.limit.min(2000) };
    let all = d.db(|s| s.earlier(p.project_id, &p.text, limit))?;
    let all = all.into_iter().map(|e| Earlier {
        id: e.id,
        project_id: e.project_id,
        kind: e.kind,
        title: e.title,
        at: e.at,
        listed: e.listed,
    });
    Ok(all.collect())
}

fn take_out(d: &Daemon, project: Option<Id>) -> Result<usize> {
    let n = d.db(|s| s.take_out(project))?;
    recount(d)?;
    tidy_soon(d);
    Ok(n)
}

// ---- bringing in ----

/// Brings in what was asked for, also what a service that was stopped didn't
/// get to.
pub(crate) async fn watch(d: Daemon) {
    if let Err(e) = recount(&d) {
        eprintln!("melliferd: earlier chats: {e}");
    }
    loop {
        let wanted = d.db(|s| s.history_wanted()).unwrap_or_default();
        let wanted: Vec<Id> = wanted.iter().filter(|w| !w.1).map(|w| w.0).collect();
        if !wanted.is_empty() {
            let d2 = d.clone();
            let r = blocking(move || bring_in(&d2, &wanted)).await;
            let problem = match r {
                Ok(Ok(())) => None,
                Ok(Err(e)) | Err(e) => Some(e.to_string()),
            };
            if stopping(&d) {
                return;
            }
            let failed = problem.is_some();
            {
                let mut now = lock(&d.inner.history.now);
                (now.working, now.left) = (false, 0);
                now.problem = problem;
            }
            let _ = recount(&d);
            // Others may have been asked for meanwhile.
            if !failed {
                let left = d.db(|s| s.history_wanted()).unwrap_or_default();
                if left.iter().any(|w| !w.1) {
                    continue;
                }
                lock(&d.inner.history.heads).clear();
            }
        }
        d.inner.history.more.notified().await;
    }
}

fn bring_in(d: &Daemon, wanted: &[Id]) -> Result<()> {
    let at = lock(&d.inner.history.places).clone();
    let (projects, own, known) =
        d.db(|s| Ok((s.projects()?, s.own_agent_sessions()?, s.imports()?)))?;
    let mut projects: Vec<Project> = projects
        .into_iter()
        .filter(|p| p.box_name.is_none() && wanted.contains(&p.id))
        .collect();
    // A folder inside another one takes its own chats.
    projects.sort_by_key(|p| std::cmp::Reverse(p.path.len()));
    lock(&d.inner.history.now).working = true;
    let all = {
        let mut heads = lock(&d.inner.history.heads);
        files::chats(&at, &mut heads, &|| stopping(d))
    };
    let known: HashMap<(SessionKind, &str), &Import> = known
        .iter()
        .map(|i| ((i.agent, i.agent_session.as_str()), i))
        .collect();
    let mut roots = Roots::default();
    let mut todo: Vec<(Chat, &Project)> = Vec::new();
    for c in all {
        if c.not_theirs || own.contains(&c.id) {
            continue;
        }
        if let Some(i) = known.get(&(c.kind, c.id.as_str()))
            && (i.session_id.is_none()
                || i.went_on
                || (i.size, i.changed, i.reader) == (c.size, c.changed, READER))
        {
            continue;
        }
        let of = projects
            .iter()
            .find(|p| roots.is_in(&c.cwd, Path::new(&p.path)));
        todo.extend(of.map(|p| (c, p)));
    }
    let old = now() - RECENT;
    let mut listed: HashMap<Id, usize> = HashMap::new();
    let mut gone: HashSet<Id> = HashSet::new();
    let total = todo.len();
    for (n, (c, p)) in todo.into_iter().enumerate() {
        if stopping(d) {
            return Ok(());
        }
        {
            let mut now = lock(&d.inner.history.now);
            now.left = (total - n) as u32;
        }
        if gone.contains(&p.id) {
            continue;
        }
        let shown = listed.entry(p.id).or_default();
        let list = c.changed >= old && *shown < LISTED;
        match one(d, &c, p, list) {
            Ok(One::In) => *shown += usize::from(list),
            Ok(One::Nothing) => {}
            // Taken out, or its project closed, while this went on.
            Ok(One::NotWanted) => {
                gone.insert(p.id);
            }
            Err(e @ Error::Store(_)) => return Err(e),
            // A file that was just deleted, or can't be opened.
            Err(e) => eprintln!("melliferd: an earlier chat wasn't read: {e}"),
        }
        if n % 20 == 19 {
            recount(d)?;
        }
    }
    // Whoever hears that it is done sees how many there are.
    recount(d)?;
    for p in projects.iter().filter(|p| !gone.contains(&p.id)) {
        d.db(|s| s.history_done(p.id))?;
    }
    Ok(())
}

enum One {
    In,
    Nothing,
    NotWanted,
}

fn import(c: &Chat, project: Id) -> Import {
    Import {
        agent: c.kind,
        agent_session: c.id.clone(),
        session_id: None,
        project_id: project,
        file: c.file.to_string_lossy().into_owned(),
        size: -1,
        changed: 0,
        made: 0,
        reader: READER,
        cwd: c.cwd.to_string_lossy().into_owned(),
        went_on: false,
        known: 0,
        mark: 0,
    }
}

/// Bring in what of `c` isn't here yet.
fn one(d: &Daemon, c: &Chat, p: &Project, list: bool) -> Result<One> {
    let _reading = Reading::new(d, &c.id);
    let before = d.db(|s| s.import(c.kind, &c.id))?;
    // Since the list was made the user wrote in it.
    if before.as_ref().is_some_and(|b| b.went_on) {
        return Ok(One::Nothing);
    }
    let mut i = before.clone().unwrap_or_else(|| import(c, p.id));
    i.file = c.file.to_string_lossy().into_owned();
    let mut session = i.session_id;
    if let Some(id) = session
        && i.size >= 0
        && i.reader == READER
    {
        return more_of(d, id, &i, list);
    }
    let first = before.as_ref().is_none_or(|b| b.size < 0);
    // Other events than last time: only what was said after the last of them.
    let reread = before
        .as_ref()
        .filter(|b| b.reader != READER && b.made > 0)
        .and(session);
    let since = match reread {
        Some(id) => Some(d.db(|s| s.session(id))?.updated_at),
        None => None,
    };
    let mut skip = i.made as usize;
    // What it came to so far. Another file than the one that was begun with
    // is compared as a whole.
    let (mut come_to, mut other) = (0, false);
    let mut wanted = true;
    let r = files::read(c.kind, &c.file, &mut |about, mut lot| {
        if about.not_theirs || stopping(d) {
            wanted = !stopping(d);
            return Ok(false);
        }
        match since {
            Some(at) => lot.retain(|e| e.at > at),
            None => {
                let n = skip.min(lot.len());
                for e in lot.drain(..n) {
                    come_to = files::mark(come_to, &e);
                }
                skip -= n;
                if n > 0 && skip == 0 && ![0, come_to].contains(&i.mark) {
                    other = true;
                    return Ok(false);
                }
            }
        }
        if lot.is_empty() {
            return Ok(true);
        }
        come_to = lot.iter().fold(come_to, files::mark);
        let began = Instant::now();
        let ok = d.db(|s| {
            if !s.history_wanted()?.iter().any(|w| w.0 == p.id) {
                return Ok(false);
            }
            let id = match session {
                Some(id) => id,
                None => {
                    let (a, b) = (about.first_at, about.last_at.max(about.first_at));
                    s.begin_import(&i, &about.title(), a, b)?
                }
            };
            session = Some(id);
            // Deleted by the user while it came in.
            if s.session(id).is_err() {
                return Ok(false);
            }
            s.add_imported(id, &lot, come_to)?;
            Ok(true)
        })?;
        wanted = ok;
        // As long as it took, or everybody else would wait in line behind this.
        std::thread::sleep(began.elapsed().clamp(BREATH, 25 * BREATH));
        Ok(ok)
    })?;
    if let Some(id) = session
        && (other || (r.is_some() && since.is_none() && skip > 0))
    {
        return more_of(d, id, &i, list);
    }
    let Some(r) = r else {
        return Ok(if wanted { One::Nothing } else { One::NotWanted });
    };
    {
        let mut now = lock(&d.inner.history.now);
        now.lines += r.count.lines;
        now.skipped += r.count.unknown + r.count.broken;
    }
    let Some(id) = session else {
        return Ok(One::Nothing);
    };
    (i.size, i.changed, i.made, i.reader) = (r.size, r.changed, r.events, READER);
    i.mark = r.mark;
    let title = if first {
        r.about.title()
    } else {
        String::new()
    };
    let title = match title.is_empty() && first {
        true => "Chat without a name".to_string(),
        false => title,
    };
    d.db(|s| {
        if first && !same_folder(&i.cwd, &p.path) {
            let text = format!("This chat ran in {}. It goes on in {}.", i.cwd, p.path);
            let json = serde_json::json!({"type": IMPORTED, "text": text}).to_string();
            let at = r.about.last_at;
            s.add_imported(id, &[Event { at, json }], r.mark)?;
        }
        s.end_import(id, &i, &title, r.about.last_at, list)
    })?;
    Ok(One::In)
}

/// The same for a chat that is here already.
fn more_of(d: &Daemon, id: Id, i: &Import, list: bool) -> Result<One> {
    if !d.db(|s| Ok(s.history_wanted()?.iter().any(|w| w.0 == i.project_id)))? {
        return Ok(One::NotWanted);
    }
    if let Some(n) = read_news(d, id, i)? {
        add_news(d, id, i, &n)?;
        if list {
            d.db(|s| s.list_chat(id))?;
        }
    }
    Ok(One::In)
}

fn same_folder(a: &str, b: &str) -> bool {
    let real = |p: &str| mellifer_sys::canonicalize(Path::new(p)).unwrap_or_else(|_| p.into());
    a == b || real(a) == Path::new(b)
}

// ---- going on ----

/// The import of a chat that still is the same chat for its agent.
fn import_of(d: &Daemon, id: Id) -> Result<Option<(Session, Import)>> {
    d.db(|s| {
        let Some(i) = s.import_of(id)? else {
            return Ok(None);
        };
        let c = s.session(id)?;
        let same = c.agent_session.as_deref() == Some(&i.agent_session) && c.kind == i.agent;
        Ok(same.then_some((c, i)))
    })
}

/// One at a time reads the file of a chat, or both would add the same.
struct Reading(Daemon, String);

impl Reading {
    /// Waits for the one before. Not for async code.
    fn new(d: &Daemon, agent_session: &str) -> Self {
        while !lock(&d.inner.history.reading).insert(agent_session.into()) {
            std::thread::sleep(Duration::from_millis(10));
        }
        Self(d.clone(), agent_session.into())
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        lock(&self.0.inner.history.reading).remove(&self.1);
    }
}

/// What the file of a chat has more than the chat.
struct News {
    /// What to remember when it is added.
    then: Import,
    last_at: i64,
    events: Vec<Event>,
    /// Somebody said something, it isn't only a remark or a result.
    is_said: bool,
    /// The user did.
    is_asked: bool,
}

impl News {
    /// Whether another window said it. The agent that is `ready` here can do
    /// something of its own too, but nobody asks it anything elsewhere.
    fn is_theirs(&self, ready: bool) -> bool {
        self.is_asked || (self.is_said && !ready)
    }
}

/// `None` without the file.
fn read_news(d: &Daemon, id: Id, i: &Import) -> Result<Option<News>> {
    let since = d.db(|s| s.session(id))?.updated_at;
    let mut skip = i.made as usize;
    let mut come_to = 0;
    let mut events = Vec::new();
    let r = files::read(i.agent, Path::new(&i.file), &mut |_, mut lot| {
        if i.reader != READER {
            lot.retain(|e| e.at > since);
        } else {
            let n = skip.min(lot.len());
            for e in lot.drain(..n) {
                come_to = files::mark(come_to, &e);
            }
            skip -= n;
        }
        events.append(&mut lot);
        Ok(true)
    })?;
    let Some(r) = r else {
        return Ok(None);
    };
    let mut then = i.clone();
    (then.size, then.changed) = (r.size, r.changed);
    // Cut, or another file: what we knew of it says nothing any more. From
    // before there were marks only its length tells.
    let other = match i.mark {
        0 => r.size < i.size,
        m => m != come_to,
    };
    let r = if i.reader == READER && (skip > 0 || other) {
        events.clear();
        let r = files::read(i.agent, Path::new(&i.file), &mut |_, mut lot| {
            events.append(&mut lot);
            Ok(true)
        })?;
        let Some(r) = r else {
            return Ok(None);
        };
        (then.size, then.changed) = (r.size, r.changed);
        let all = d.db(|s| s.session_events(id, 0, u32::MAX))?;
        let found = anew(all.iter().map(|e| (e.seq, e.json.as_str())), &events);
        let mut new = found.is_new.iter();
        events.retain(|_| new.next() == Some(&true));
        // Without the chat's end the rest of the file may come back, so it is
        // compared as a whole the next time too.
        if !events.is_empty() || found.to_the_end {
            (then.made, then.mark) = (r.events, r.mark);
            then.known = i.known.max(found.last);
        }
        r
    } else {
        // After the file: what we said is here before the agent writes it.
        let mut ours = Ours::default();
        for e in d.db(|s| s.session_events(id, i.known, u32::MAX))? {
            ours.add(e.seq, &e.json);
        }
        events.retain(|e| ours.is_new(&e.json));
        (then.made, then.mark, then.reader) = (r.events, r.mark, READER);
        // What isn't in the file yet can still come.
        then.known = i.known.max(ours.last);
        r
    };
    Ok(Some(News {
        then,
        last_at: r.about.last_at,
        is_said: events.iter().any(|e| is_said(&e.json)),
        is_asked: events.iter().any(|e| is_asked(&e.json)),
        events,
    }))
}

async fn news(d: &Daemon, id: Id, i: &Import) -> Result<Option<News>> {
    let (d, i) = (d.clone(), i.clone());
    blocking(move || read_news(&d, id, &i)).await?
}

/// Add `n`, unless the chat went on since it was read. True if it said
/// anything.
fn add_news(d: &Daemon, id: Id, i: &Import, n: &News) -> Result<bool> {
    // Taken before the store, as everywhere.
    let chats = d.inner.chats.lock().unwrap_or_else(|p| p.into_inner());
    if chats.contains_key(&id) {
        return Ok(false);
    }
    d.db(|s| {
        let now = s.import_of(id)?;
        if now.is_none_or(|now| (now.made, now.known) != (i.made, i.known)) {
            return Ok(false);
        }
        if n.events.is_empty() {
            s.import_caught_up(id, &n.then)?;
            return Ok(false);
        }
        s.add_imported(id, &n.events, n.then.mark)?;
        s.end_import(id, &n.then, "", n.last_at, false)?;
        Ok(true)
    })
}

async fn settle(d: &Daemon, id: Id, i: Import, n: News) -> Result<()> {
    let d2 = d.clone();
    if blocking(move || add_news(&d2, id, &i, &n)).await?? {
        // The one that is ready for the chat doesn't know of it.
        crate::warm::end_of(d, id).await;
    }
    Ok(())
}

/// What was said in the agent's own window since, and what a service that
/// died in the middle of an answer didn't hear.
async fn catch_up(d: &Daemon, id: Id) -> Result<()> {
    let d2 = d.clone();
    let added = blocking(move || {
        let d = &d2;
        let Some((_, i)) = import_of(d, id)? else {
            return Ok(false);
        };
        let _reading = Reading::new(d, &i.agent_session);
        // Another one may just have done it.
        let Some((_, i)) = import_of(d, id)? else {
            return Ok(false);
        };
        let Ok(m) = std::fs::symlink_metadata(&i.file) else {
            return Ok(false);
        };
        if (i.size, i.changed) == files::size_and_time(&m) || !m.is_file() {
            return Ok(false);
        }
        match read_news(d, id, &i)? {
            Some(n) => add_news(d, id, &i, &n),
            None => Ok(false),
        }
    })
    .await?;
    if added? {
        // The one that is ready for the chat doesn't know of it.
        crate::warm::end_of(d, id).await;
    }
    Ok(())
}

async fn open(d: &Daemon, id: Id) -> Result<Session> {
    d.db(|s| s.list_chat(id))?;
    if !is_live(d, id)
        && let Err(e) = catch_up(d, id).await
    {
        eprintln!("melliferd: chat {id}: {e}");
    }
    d.wake();
    d.db(|s| s.session(id))
}

fn is_live(d: &Daemon, id: Id) -> bool {
    let chats = d.inner.chats.lock().unwrap_or_else(|p| p.into_inner());
    chats.contains_key(&id)
}

/// Whether `claude agents --json` lists the chat. `None`: it can't say.
async fn claude_has(d: &Daemon, agent_session: &str) -> Option<bool> {
    let (code, said) = start::ask(&d.inner.cfg.claude_bin, &["agents", "--json"]).await?;
    let all: Value = serde_json::from_str(said.trim()).ok()?;
    let all = all.as_array().filter(|_| code == 0)?;
    Some(all.iter().any(|a| a["sessionId"] == agent_session))
}

/// Two at once would both write to the one file, and what one says is lost to
/// the other.
pub(crate) async fn elsewhere(d: &Daemon, id: Id) -> Result<Elsewhere> {
    let none = Elsewhere::default();
    if is_live(d, id) {
        return Ok(none);
    }
    let Some((_, i)) = import_of(d, id)? else {
        return Ok(none);
    };
    if let Some((at, e)) = lock(&d.inner.history.asked).get(&id)
        && at.elapsed() < KEEP
    {
        return Ok(e.clone());
    }
    let file = std::fs::symlink_metadata(&i.file).map(|m| files::size_and_time(&m));
    // Without its file nobody has it open.
    let Ok((size, changed)) = file else {
        return Ok(none);
    };
    let name = if i.agent == SessionKind::Codex {
        "Codex"
    } else {
        "Claude"
    };
    let news = match i.went_on && size != i.size {
        true => news(d, id, &i).await?,
        false => None,
    };
    let ready = news.is_some() && crate::warm::is_ready(d, id).await;
    let ours = match &news {
        Some(n) => !n.is_theirs(ready),
        None => i.went_on,
    };
    let age = now() - changed;
    // The one that is ready for this chat has it open too.
    let ask = !ours || (news.is_some() && !ready);
    let says_so = match i.agent {
        SessionKind::Claude if ask && age < 7 * 86_400 => claude_has(d, &i.agent_session).await,
        _ => None,
    };
    let e = if says_so == Some(true) || (!ours && age < JUST_NOW) {
        Elsewhere {
            open: Open::Yes,
            text: format!(
                "{name} has this chat open in another window. Close it there to go on here, or \
                 start a new chat from here."
            ),
        }
    } else if !ours && age < 86_400 {
        Elsewhere {
            open: Open::Maybe,
            text: format!(
                "If this chat is still open in {name}'s own window, close it there first: two at \
                 once lose what the other says."
            ),
        }
    } else {
        if let Some(n) = news {
            settle(d, id, i, n).await?;
        }
        none
    };
    let mut asked = lock(&d.inner.history.asked);
    asked.retain(|_, (at, _)| at.elapsed() < KEEP);
    asked.insert(id, (Instant::now(), e.clone()));
    Ok(e)
}

/// Before the user's message goes into the chat: nobody else is in it, and
/// what was said elsewhere is here. Anything else is left to the turn.
pub(crate) async fn before_message(d: &Daemon, id: Id) -> Result<()> {
    if is_live(d, id) {
        return Ok(());
    }
    not_elsewhere(d, id).await?;
    if let Err(e) = catch_up(d, id).await {
        eprintln!("melliferd: chat {id}: {e}");
    }
    d.db(|s| s.list_chat(id))
}

async fn not_elsewhere(d: &Daemon, id: Id) -> Result<()> {
    let e = elsewhere(d, id).await?;
    if e.open == Open::Yes {
        // Closed there, it can go on at once.
        lock(&d.inner.history.asked).remove(&id);
        return Err(Error::Invalid(e.text));
    }
    Ok(())
}

/// The agent is about to go on with the chat, whoever asked for it.
pub(crate) async fn before_turn(d: &Daemon, id: Id) -> Result<()> {
    let Some((_, i)) = import_of(d, id)? else {
        return Ok(());
    };
    if i.size >= 0 {
        let m = std::fs::symlink_metadata(&i.file).map(|m| files::size_and_time(&m));
        let news = match m.is_ok_and(|(size, _)| size != i.size) {
            true => news(d, id, &i).await?,
            false => None,
        };
        let ready = news.is_some() && crate::warm::is_ready(d, id).await;
        let grown = news.is_some_and(|n| n.is_theirs(ready));
        let asked = lock(&d.inner.history.asked).get(&id).cloned();
        let said = asked.filter(|(at, _)| at.elapsed() < KEEP);
        let open = said.is_some_and(|(_, e)| e.open == Open::Yes);
        if grown || open {
            return Err(Error::Invalid(
                "This chat went on in another window. Close it there, then send your message \
                 again."
                    .into(),
            ));
        }
    }
    d.db(|s| s.import_went_on(id))
}

/// What the agent just wrote to its file is here already.
pub(crate) fn after_turn(d: &Daemon, id: Id) {
    let d = d.clone();
    tokio::spawn(async move {
        lock(&d.inner.history.asked).remove(&id);
        if let Ok(Some((_, i))) = import_of(&d, id)
            && i.went_on
            && !is_live(&d, id)
            && let Err(e) = catch_up(&d, id).await
        {
            eprintln!("melliferd: chat {id}: {e}");
        }
    });
}

// ---- deleting ----

/// Delete the rest of what the user deleted, and make the database smaller.
pub(crate) fn tidy_soon(d: &Daemon) {
    d.inner.history.tidy.notify_one();
}

pub(crate) async fn tidy_up(d: Daemon) {
    loop {
        match tidy(&d).await {
            Ok(true) => {}
            // It has to be quiet for a moment, and wasn't.
            Ok(false) => tokio::time::sleep(Duration::from_secs(600)).await,
            Err(e) => {
                eprintln!("melliferd: making the database smaller: {e}");
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        }
        d.inner.history.tidy.notified().await;
    }
}

/// False: another time.
async fn tidy(d: &Daemon) -> Result<bool> {
    while d.db(|s| s.purge_some())? {
        tokio::time::sleep(BREATH).await;
    }
    let room = d.db(|s| s.room())?;
    if room.steps {
        // Worth it after a lot: it goes over the whole index.
        if room.free > room.all / 5 {
            let mut more = d.db(|s| s.tidy_search(true))?;
            while more && !stopping(d) {
                tokio::time::sleep(BREATH).await;
                more = d.db(|s| s.tidy_search(false))?;
            }
        }
        while d.db(|s| s.give_back(200))? {
            tokio::time::sleep(BREATH).await;
        }
        d.db(|s| s.settle())?;
        return Ok(true);
    }
    // A database from before: worth it only for a lot.
    if room.free < 8 << 20 || room.free < room.all / 5 {
        return Ok(true);
    }
    let quiet = || d.live_count() == 0;
    let again = || {
        d.inner.history.tidy.notify_one();
        Ok(false)
    };
    if !quiet() {
        return again();
    }
    if d.db(|s| s.is_small())? {
        d.db(|s| s.write_anew())?;
        return Ok(true);
    }
    let db = d.inner.cfg.db.clone();
    let needed = room.all - room.free + (200 << 20);
    let free = db.parent().and_then(mellifer_sys::free_space);
    if free.is_some_and(|f| f < needed) {
        return Ok(true);
    }
    let written = d.db(|s| Ok(s.written()))?;
    let new = blocking(move || mellifer_store::copy(&db)).await??;
    if d.db_mut(|s| s.take(&new, written))? {
        return Ok(true);
    }
    again()
}
