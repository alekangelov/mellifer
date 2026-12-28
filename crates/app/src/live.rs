//! Where the window's data comes from: the prototype's demo screen, or the
//! running daemon through `mellifer-protocol`. A background thread owns the
//! socket so the UI thread never blocks on it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::process::Command as Proc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mellifer_core::asks;
use mellifer_core::ports::is_web;
use mellifer_core::{Agent, RunKind, RunStatus, SessionKind, SessionState, usd};
use mellifer_protocol::{
    CheckIn, Client, CrewInfo, CrewView, EventView, ForwardView, Now, ProjectView, SessionFeed,
    StatusInfo, StatusResult, USER_MESSAGE, method,
};
use mellifer_ui::Dot;
use serde_json::{Value, json};

use crate::box_files::Follow;
use crate::model::{
    BoxRow, FeedItem, FileRow, FilesSrc, Fleet, FleetBox, HOST_KEY, Model, ProjectRow, RemoteShell,
    Reply, SessionRow, SessionView, StatusBar, Tone, ToolState, Tree, Turn, tree_rows,
    turns_from_feed,
};
use crate::projects::{project_key, session_id, session_key};

/// Box methods a newer daemon has (`box.prices`, `box.rent`, `box.release`).
/// Named here so this app builds against a protocol crate without them.
pub mod box_method {
    pub const PRICES: &str = "box.prices";
    pub const RENT: &str = "box.rent";
    pub const RELEASE: &str = "box.release";
}

pub enum Command {
    Select(String),
    /// Demo: add a message to the conversation. Live, the message box sends
    /// `chat.send` as an [`Command::Rpc`] so it can show the answer.
    Chat(String),
    /// Call `method` on the daemon; the answer lands in `Model::replies`
    /// under `tag`, and the status is refreshed after it.
    Rpc {
        tag: String,
        method: String,
        params: Value,
    },
    /// Refresh the status now.
    Refresh,
    /// Try the daemon again, starting it if it isn't running.
    Connect,
}

/// Answers to the window's commands, by tag. The panes share them: one can be
/// closed while its command runs.
type Replies = Arc<Mutex<BTreeMap<String, Reply>>>;

#[derive(Default)]
struct Shared {
    model: Model,
    dirty: bool,
    bell: Bell,
    /// What the service said last, for all panes.
    asked: Arc<Mutex<Asked>>,
    replies: Replies,
    /// Errors the window hasn't shown yet.
    notices: Vec<String>,
    ports: Arc<Mutex<PortNews>>,
}

/// Which ports of boxes the user has heard of. The panes share it, so each is
/// told once: per port and process, not when the connection comes back.
#[derive(Default)]
struct PortNews {
    /// Box, port and process. `None` until the first status: what is open
    /// then is no news.
    told: Option<HashSet<(String, u16, Option<u32>)>>,
    fresh: Vec<ForwardView>,
}

impl PortNews {
    fn see<'a>(&mut self, all: impl Iterator<Item = &'a ForwardView>) {
        let first = self.told.is_none();
        let told = self.told.get_or_insert_default();
        for f in all {
            let key = |pid| (f.box_name.clone(), f.remote_port, pid);
            let new = !told.contains(&key(None)) && told.insert(key(f.pid));
            // One the user asked for is no news either.
            if new && !first && f.auto && is_web(f.remote_port, f.command.as_deref()) {
                self.fresh.push(f.clone());
            }
        }
    }
}

/// What the toast says when a port opens.
pub fn port_news(f: &ForwardView) -> String {
    let at = f.short_address();
    match (&f.project, &f.command) {
        (Some(p), Some(c)) => format!("{p} is up: {c} on {at}"),
        (Some(one), None) | (None, Some(one)) => format!("{one} is up on {at}"),
        (None, None) => format!("Port {} of {} is up on {at}", f.remote_port, f.box_name),
    }
}

/// Wakes the window when there is something new for it. All panes ring the
/// same one, so that nothing has to ask at intervals.
#[derive(Clone)]
pub struct Bell(async_channel::Sender<()>, async_channel::Receiver<()>);

impl Default for Bell {
    fn default() -> Bell {
        let (tx, rx) = async_channel::bounded(1);
        Bell(tx, rx)
    }
}

impl Bell {
    pub(crate) fn ring(&self) {
        // Full: it rings already.
        let _ = self.0.try_send(());
    }

    /// Until it rings. `None` when nobody can ring it any more.
    pub async fn wait(&self) -> Option<()> {
        self.1.recv().await.ok()
    }

    /// Until it rings or `most` is over.
    pub async fn wait_or(&self, most: impl Future<Output = ()>) {
        let mut rung = std::pin::pin!(self.wait());
        let mut over = std::pin::pin!(most);
        std::future::poll_fn(|cx| {
            match rung.as_mut().poll(cx).is_ready() || over.as_mut().poll(cx).is_ready() {
                true => std::task::Poll::Ready(()),
                false => std::task::Poll::Pending,
            }
        })
        .await;
    }
}

/// The questions every pane has are asked once for all of them.
#[derive(Default)]
struct Asked {
    at: Option<Instant>,
    status: Arc<Value>,
    crews: Arc<Value>,
}

impl Shared {
    /// The model changed.
    fn touch(&mut self) {
        self.dirty = true;
        self.bell.ring();
    }

    fn set_reply(&mut self, tag: &str, r: Reply) {
        let mut all = self.replies.lock().unwrap();
        all.insert(tag.to_string(), r);
        self.model.replies = all.clone();
        drop(all);
        self.touch();
    }
}

pub struct Backend {
    shared: Arc<Mutex<Shared>>,
    tx: Option<Sender<Command>>,
    /// No pane shows it: don't ask the daemon anything.
    paused: Arc<AtomicBool>,
    /// The list of files is on screen.
    files: Arc<AtomicBool>,
}

impl Backend {
    pub fn demo() -> Backend {
        Backend {
            shared: Arc::new(Mutex::new(Shared {
                model: Model::demo(),
                ..Shared::default()
            })),
            tx: None,
            paused: Arc::default(),
            files: Arc::default(),
        }
    }

    /// It shows this and nothing else.
    #[cfg(test)]
    pub fn showing(model: Model) -> Backend {
        let b = Self::demo();
        b.shared.lock().unwrap().model = model;
        b
    }

    /// Connect to melliferd (starting it if needed) from a background thread.
    pub fn live() -> Backend {
        Backend::start(Shared {
            model: Model {
                org: "Mellifer".into(),
                offline: Some("Starting Mellifer’s background service…".into()),
                ..Model::default()
            },
            ..Shared::default()
        })
    }

    /// Another one for a second pane, with its own selection. It starts from
    /// what this one knows, so the pane doesn't flash "connecting".
    pub fn beside(&self) -> Backend {
        let s = self.shared.lock().unwrap();
        let mut model = s.model.clone();
        model.selected = None;
        let shared = Shared {
            model,
            replies: s.replies.clone(),
            ports: s.ports.clone(),
            bell: s.bell.clone(),
            asked: s.asked.clone(),
            ..Shared::default()
        };
        if self.tx.is_some() {
            return Backend::start(shared);
        }
        Backend {
            shared: Arc::new(Mutex::new(shared)),
            tx: None,
            paused: Arc::default(),
            files: Arc::default(),
        }
    }

    pub fn set_paused(&self, on: bool) {
        if self.paused.swap(on, Ordering::Relaxed) && !on {
            self.send(Command::Refresh);
            // What came meanwhile wasn't taken.
            self.bell().ring();
        }
    }

    pub fn bell(&self) -> Bell {
        self.shared.lock().unwrap().bell.clone()
    }

    /// Whether the user sees the list of files, which is then read often.
    pub fn show_files(&self, on: bool) {
        if !self.files.swap(on, Ordering::Relaxed) && on {
            self.send(Command::Refresh);
        }
    }

    fn start(shared: Shared) -> Backend {
        let shared = Arc::new(Mutex::new(shared));
        let paused = Arc::<AtomicBool>::default();
        let files = Arc::<AtomicBool>::default();
        let (tx, rx) = mpsc::channel();
        let (s, p, f) = (shared.clone(), paused.clone(), files.clone());
        std::thread::Builder::new()
            .name("mellifer-live".into())
            .spawn(move || Worker::new(s, rx, p, f).run())
            .expect("spawn live thread");
        Backend {
            shared,
            tx: Some(tx),
            paused,
            files,
        }
    }

    pub fn snapshot(&self) -> Model {
        self.shared.lock().unwrap().model.clone()
    }

    /// The latest model, if it changed since the last poll.
    pub fn poll(&self) -> Option<Model> {
        let mut s = self.shared.lock().unwrap();
        if !s.dirty {
            return None;
        }
        s.dirty = false;
        Some(s.model.clone())
    }

    /// More words of an answer are there, and nothing else since `news`.
    pub fn wrote(&self, news: u64) -> bool {
        let s = self.shared.lock().unwrap();
        s.dirty && s.model.news == news
    }

    /// Errors since the last call, for toasts.
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut self.shared.lock().unwrap().notices)
    }

    /// Ports that opened since the last call, for toasts.
    pub fn take_ports(&self) -> Vec<ForwardView> {
        let ports = self.shared.lock().unwrap().ports.clone();
        std::mem::take(&mut ports.lock().unwrap().fresh)
    }

    /// Demo: rename the workspace (Settings › General › Workspace name), so
    /// the sidebar keeps the new name when the model is polled again.
    pub fn set_org(&self, org: &str) {
        if self.tx.is_none() {
            self.shared.lock().unwrap().model.org = org.to_string();
        }
    }

    /// Demo: a new working session `name` under the project `repo` in the
    /// sidebar (the prototype's `createSession`), selected. Returns the name
    /// it got (`-2` is added while it is taken).
    pub fn demo_add_session(&self, repo: &str, name: &str) -> String {
        if self.tx.is_some() {
            return name.to_string();
        }
        let mut s = self.shared.lock().unwrap();
        let taken = |m: &Model, n: &str| {
            m.boxes
                .iter()
                .flat_map(|b| &b.projects)
                .flat_map(|p| &p.sessions)
                .any(|r| r.key == n)
        };
        let mut name = name.to_string();
        while taken(&s.model, &name) {
            name.push_str("-2");
        }
        if let Some(p) = s
            .model
            .boxes
            .iter_mut()
            .flat_map(|b| b.projects.iter_mut())
            .find(|p| p.name == repo)
        {
            p.sessions.insert(
                0,
                SessionRow {
                    key: name.clone(),
                    name: name.clone(),
                    dot: Dot::Working,
                    state: "working".into(),
                    chip: false,
                },
            );
        }
        s.model.selected = Some(name.clone());
        s.touch();
        name
    }

    /// Forget the answer stored under `tag`.
    pub fn clear_reply(&self, tag: &str) {
        let mut s = self.shared.lock().unwrap();
        let gone = s.replies.lock().unwrap().remove(tag).is_some();
        // Another pane's connection may have cleared it already.
        if gone || s.model.replies.contains_key(tag) {
            s.model.replies.remove(tag);
            s.touch();
        }
    }

    pub fn send(&self, cmd: Command) {
        match &self.tx {
            Some(tx) => {
                if let Command::Rpc {
                    tag,
                    method,
                    params,
                } = cmd
                {
                    self.rpc(tx.clone(), tag, method, params);
                    return;
                }
                let _ = tx.send(cmd);
            }
            None => {
                // Demo: keep it local.
                let mut s = self.shared.lock().unwrap();
                match cmd {
                    Command::Select(k) => s.model.selected = Some(k),
                    Command::Chat(t) => {
                        if let Some(v) = s.model.session.as_mut() {
                            Arc::make_mut(&mut v.feed).push(FeedItem::User(t.into()));
                        }
                    }
                    Command::Rpc { .. } | Command::Refresh | Command::Connect => {}
                }
                s.touch();
            }
        }
    }

    /// Box commands can take a while (an ssh check has a 15 s connect
    /// timeout, renting waits on Hetzner), so each runs on its own thread and
    /// connection while the status keeps polling.
    fn rpc(&self, tx: Sender<Command>, tag: String, method: String, params: Value) {
        self.shared.lock().unwrap().set_reply(&tag, Reply::Pending);
        let shared = self.shared.clone();
        let tag2 = tag.clone();
        let spawned = std::thread::Builder::new()
            .name("mellifer-rpc".into())
            .spawn(move || {
                let r = Client::connect_default()
                    .and_then(|mut c| c.call::<Value, Value>(&method, params))
                    .map_err(|e| e.plain());
                let reply = match r {
                    Ok(v) => Reply::Ok(v),
                    Err(e) => Reply::Err(e),
                };
                shared.lock().unwrap().set_reply(&tag, reply);
                let _ = tx.send(Command::Refresh);
            });
        if let Err(e) = spawned {
            self.shared
                .lock()
                .unwrap()
                .set_reply(&tag2, Reply::Err(e.to_string()));
        }
    }
}

// ---------------------------------------------------------------- worker

/// How often a chat is read while its agent writes.
const STREAM_EVERY: Duration = Duration::from_millis(40);

struct Worker {
    shared: Arc<Mutex<Shared>>,
    rx: Receiver<Command>,
    paused: Arc<AtomicBool>,
    /// The list of files is on screen.
    show_files: Arc<AtomicBool>,
    client: Option<Client>,
    /// The window doesn't know everything yet.
    changed: bool,
    /// The last answers, to see whether anything is new.
    said: (Arc<Value>, Arc<Value>),
    /// When the window was last given anything.
    told: Instant,
    /// The user did something: what another pane heard before is too old.
    acted: bool,
    selected: Option<String>,
    status: Option<StatusResult>,
    fleet: Option<Fleet>,
    /// What the selected chat or run says.
    events: Reading,
    /// The text the selected chat's agent is writing.
    partial: String,
    /// Only `partial` changed since the last `publish`, if `changed` is false.
    wrote: bool,
    /// See `Model::news`.
    news: u64,
    /// Messages waiting for that answer.
    waiting: Vec<mellifer_protocol::Waiting>,
    /// What the selected chat's agent does.
    now: Option<Now>,
    resumes_at: Option<i64>,
    /// What it left running.
    left: Vec<String>,
    /// It is still answering: read it often.
    streaming: bool,
    /// The selection key `events` belong to.
    events_for: Option<String>,
    checkins: Vec<CheckIn>,
    checkins_for: Option<String>,
    agents: BTreeMap<String, Agent>,
    files: Vec<FileRow>,
    tree: Option<Arc<Tree>>,
    tree_at: Option<Instant>,
    /// Reads them when they are on a box.
    follow: Option<Follow>,
    /// The last event when the files were read.
    files_at: i64,
    error: Option<String>,
    /// Started, or found running: from then on it stays gone until the user
    /// starts it again. They may have stopped it.
    started_daemon: bool,
    /// The process that took a call and never answered.
    stuck: Option<u32>,
}

/// How many events one connection reads of a long chat, and how many read.
const PIECE: i64 = 1000;
const AHEAD: i64 = 8;

/// The events of chat `id` numbered `after + 1` to `after + PIECE`. `None` if
/// not all of them are there yet, or the service didn't answer.
fn read_piece(id: i64, after: i64) -> Option<Vec<EventView>> {
    let ask = json!({"id": id, "after_seq": after, "limit": PIECE});
    let feed: SessionFeed = connect().ok()?.call(method::SESSION_EVENTS, ask).ok()?;
    whole_piece(feed.events, after + PIECE)
}

/// Those up to number `end`, if no more can come before it. Numbers only grow
/// but some may be missing, so a later one has to be there to be sure.
fn whole_piece(mut events: Vec<EventView>, end: i64) -> Option<Vec<EventView>> {
    if events.last()?.seq < end {
        return None;
    }
    events.retain(|e| e.seq <= end);
    Some(events)
}

impl Worker {
    fn new(
        shared: Arc<Mutex<Shared>>,
        rx: Receiver<Command>,
        paused: Arc<AtomicBool>,
        show_files: Arc<AtomicBool>,
    ) -> Worker {
        Worker {
            shared,
            rx,
            paused,
            show_files,
            client: None,
            changed: true,
            said: Default::default(),
            told: Instant::now(),
            acted: true,
            selected: None,
            status: None,
            fleet: None,
            events: Reading::default(),
            partial: String::new(),
            wrote: false,
            news: 0,
            waiting: Vec::new(),
            now: None,
            resumes_at: None,
            left: Vec::new(),
            streaming: false,
            events_for: None,
            checkins: Vec::new(),
            checkins_for: None,
            agents: BTreeMap::new(),
            files: Vec::new(),
            tree: None,
            tree_at: None,
            follow: None,
            files_at: 0,
            error: None,
            started_daemon: false,
            stuck: None,
        }
    }

    fn run(mut self) {
        loop {
            while self.paused.load(Ordering::Relaxed) {
                match self.rx.recv() {
                    // Selecting, or the refresh when a pane shows it again.
                    Ok(cmd) if !self.paused.load(Ordering::Relaxed) => self.handle(cmd),
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
            self.update();
            let next = Instant::now() + Duration::from_millis(1000);
            loop {
                let wait = if self.streaming {
                    STREAM_EVERY
                } else {
                    next.saturating_duration_since(Instant::now())
                };
                match self.rx.recv_timeout(wait) {
                    Ok(cmd) => {
                        self.handle(cmd);
                        break;
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                if self.streaming {
                    self.stream();
                }
                if !self.streaming || Instant::now() >= next {
                    break;
                }
            }
            // Drain anything else queued.
            while let Ok(cmd) = self.rx.try_recv() {
                self.handle(cmd);
            }
        }
    }

    /// The selected chat, while it exists.
    fn selected_chat(&self) -> Option<i64> {
        let id = self
            .selected
            .as_deref()?
            .strip_prefix("chat:")?
            .parse()
            .ok()?;
        let projects = &self.fleet.as_ref()?.projects;
        projects
            .iter()
            .any(|p| p.sessions.iter().any(|s| s.id == id))
            .then_some(id)
    }

    /// Read what is new in chat `id`. True if anything is.
    fn read_chat(&mut self, id: i64) -> Result<bool, String> {
        let mut new = false;
        loop {
            let after = self.events.last_seq;
            let feed: SessionFeed = self.call(
                method::SESSION_EVENTS,
                json!({"id": id, "after_seq": after, "limit": 500}),
            )?;
            let n = feed.events.len();
            let now = (feed.working || feed.resumes_at.is_some()).then_some(Now {
                activity: feed.activity,
                away: feed.away,
                unsent: feed.unsent,
                moving: feed.moving,
                resumes_at: feed.resumes_at,
            });
            let more =
                n > 0 || feed.waiting != self.waiting || now != self.now || feed.left != self.left;
            self.changed |= more;
            self.wrote |= feed.partial != self.partial;
            new |= more || self.wrote;
            self.now = now;
            self.resumes_at = feed.resumes_at;
            self.left = feed.left;
            self.waiting = feed.waiting;
            self.events.extend(&feed.events);
            self.partial = feed.partial;
            self.streaming = feed.working;
            if n < 500 {
                return Ok(new);
            }
            // A long history: most of it at once, and what is left the usual way.
            if after == 0 {
                self.read_ahead(id);
            }
        }
    }

    /// Read on in chat `id` over a few connections at a time. It stops at the
    /// first piece that is missing or may still grow; `read_chat` goes on there.
    fn read_ahead(&mut self, id: i64) {
        loop {
            let from = self.events.last_seq;
            let pieces: Vec<_> = (0..AHEAD)
                .map(|k| from + k * PIECE)
                .map(|after| std::thread::spawn(move || read_piece(id, after)))
                .collect();
            let mut whole = true;
            let mut used = Vec::new();
            for p in pieces {
                // All of them are waited for, so none asks on behind our back.
                let events = p.join().ok().flatten();
                match events.filter(|_| whole) {
                    Some(events) => {
                        self.events.extend(&events);
                        used.push(events);
                    }
                    None => whole = false,
                }
            }
            // Many thousand small pieces of memory: the chat needn't wait.
            std::thread::spawn(move || drop(used));
            if !whole {
                return;
            }
        }
    }

    /// Show the answer as it is written, between two refreshes.
    fn stream(&mut self) {
        match self.selected_chat().map(|id| self.read_chat(id)) {
            Some(Ok(true)) => self.publish(),
            Some(Ok(false)) => {}
            // The next refresh says what is wrong.
            _ => self.streaming = false,
        }
    }

    /// Refresh and publish. A new error also goes out as a notice.
    fn update(&mut self) {
        if let Err(e) = self.refresh() {
            self.client = None;
            // The status bar or the empty window says it, for as long as it is so.
            self.changed |= self.error.as_ref() != Some(&e);
            self.error = Some(e);
        }
        let read = self.stale_files();
        if let Some(t) = self.follow.as_ref().and_then(Follow::take) {
            self.files = tree_rows(&t, &HashMap::new());
            self.tree = Some(Arc::new(t));
            self.changed = true;
        }
        // Also now and then for its own sake: "5 min ago" grows older.
        if self.changed || self.wrote || self.told.elapsed() > Duration::from_secs(30) {
            self.publish();
        }
        // git takes a moment, so the session shows up before its files.
        if let Some(src) = read {
            let t = crate::changes::load(&src);
            self.tree_at = Some(Instant::now());
            if self.tree.as_deref() != Some(&t) {
                self.files = tree_rows(&t, &HashMap::new());
                self.tree = Some(Arc::new(t));
                self.publish();
            }
        }
    }

    fn client(&mut self) -> Result<&mut Client, String> {
        if self.client.is_none() {
            match connect() {
                Ok(c) => {
                    self.started_daemon = true;
                    self.client = Some(c);
                }
                Err(_) if !self.started_daemon => {
                    self.started_daemon = true;
                    start_daemon()?;
                    let until = Instant::now() + Duration::from_secs(5);
                    self.client = Some(loop {
                        match connect() {
                            Ok(c) => break c,
                            Err(e) if Instant::now() > until => return Err(e.plain()),
                            Err(_) => std::thread::sleep(Duration::from_millis(5)),
                        }
                    });
                }
                Err(e) => {
                    self.stuck = None;
                    return Err(e.plain());
                }
            }
        }
        Ok(self.client.as_mut().unwrap())
    }

    fn call<R: serde::de::DeserializeOwned>(&mut self, m: &str, p: Value) -> Result<R, String> {
        let r = self.client()?.call(m, p);
        self.stuck = match &r {
            Err(e) if e.timed_out() => self.status.as_ref().map(|s| s.pid),
            _ => None,
        };
        r.map_err(|e| e.plain())
    }

    fn handle(&mut self, cmd: Command) {
        self.acted = true;
        match cmd {
            Command::Select(k) => {
                self.selected = Some(k);
                // The window waits for an answer, also without anything new.
                self.changed = true;
                self.update();
            }
            // Handled in `Backend::send`.
            Command::Rpc { .. } | Command::Chat(_) => {}
            Command::Refresh => self.update(),
            Command::Connect => {
                self.started_daemon = false;
                self.client = None;
                if let Some(pid) = self.stuck.take()
                    && let Err(e) = mellifer_sys::end_stuck(pid, "melliferd")
                {
                    let said = format!("Couldn’t end the stuck background service: {e}");
                    self.shared.lock().unwrap().notices.push(said);
                }
                // Say it again if it fails again.
                self.error = None;
                self.changed = true;
                self.update();
            }
        }
    }

    fn selected_run(&self) -> Option<i64> {
        self.selected.as_deref()?.strip_prefix("run:")?.parse().ok()
    }

    fn selected_crew(&self) -> Option<String> {
        let status = self.status.as_ref()?;
        if let Some(c) = self
            .selected
            .as_deref()
            .and_then(|k| k.strip_prefix("crew:"))
        {
            return Some(c.to_string());
        }
        if let Some(run) = self.selected_run() {
            for cv in &status.crews {
                if cv.goals.iter().flat_map(|g| &g.runs).any(|r| r.id == run) {
                    return Some(cv.crew.name.clone());
                }
            }
        }
        status.crews.first().map(|c| c.crew.name.clone())
    }

    /// The state of everything, and the crews. Another pane's answer will do
    /// if it is from the last second.
    fn ask_state(&mut self) -> Result<(Arc<Value>, Arc<Value>), String> {
        let asked = self.shared.lock().unwrap().asked.clone();
        // Held while asking, so that the others wait for this answer.
        let mut a = asked.lock().unwrap_or_else(|p| p.into_inner());
        let acted = std::mem::take(&mut self.acted);
        let old =
            a.at.is_none_or(|at| at.elapsed() >= Duration::from_millis(900));
        if old || acted || self.client.is_none() {
            a.at = None;
            a.status = Arc::new(self.call(method::STATUS, json!({}))?);
            a.crews = Arc::new(self.call(method::CREW_LIST, json!({}))?);
            a.at = Some(Instant::now());
        }
        Ok((a.status.clone(), a.crews.clone()))
    }

    fn refresh(&mut self) -> Result<(), String> {
        let (status, crews) = self.ask_state()?;
        let raw = status;
        if self.error.take().is_some() || self.status.is_none() || raw != self.said.0 {
            let (status, fleet) = parse_status((*raw).clone())?;
            self.said.0 = raw;
            let s = self.shared.lock().unwrap();
            let open = fleet.boxes.iter().flat_map(|b| &b.view.forwards);
            let mut ports = s.ports.lock().unwrap();
            ports.see(open);
            if !ports.fresh.is_empty() {
                s.bell.ring();
            }
            drop(ports);
            drop(s);
            self.status = Some(status);
            self.fleet = Some(fleet);
            self.changed = true;
        }
        if crews != self.said.1 {
            let raw = crews;
            let crews: Vec<CrewInfo> =
                serde_json::from_value((*raw).clone()).map_err(|e| e.to_string())?;
            self.said.1 = raw;
            self.agents = crews.into_iter().map(|c| (c.crew.name, c.agent)).collect();
            self.changed = true;
        }
        if self.selected.is_none() {
            let project = self.fleet.as_ref().and_then(|f| f.projects.first());
            let crew = self.status.as_ref().and_then(|s| s.crews.first());
            self.selected = project
                .map(|p| project_key(p.project.id))
                .or_else(|| crew.map(|c| format!("crew:{}", c.crew.name)));
        }

        // A run's events, or a chat's while it exists.
        if self.events_for != self.selected {
            self.events = Reading::default();
            self.changed = true;
            self.partial.clear();
            self.waiting.clear();
            self.now = None;
            self.resumes_at = None;
            self.left.clear();
            self.events_for = self.selected.clone();
        }
        self.streaming = false;
        if let Some(id) = self.selected_chat() {
            self.read_chat(id)?;
        } else if let Some(id) = self.selected_run() {
            loop {
                let after = self.events.last_seq;
                let batch: Vec<EventView> = self.call(
                    method::RUN_EVENTS,
                    json!({"run_id": id, "after_seq": after, "limit": 500}),
                )?;
                let n = batch.len();
                self.events.extend(&batch);
                self.changed |= n > 0;
                if n < 500 {
                    break;
                }
            }
        }

        if let Some(crew) = self.selected_crew() {
            if self.checkins_for.as_deref() != Some(crew.as_str()) {
                self.checkins.clear();
                self.changed = true;
                self.checkins_for = Some(crew.clone());
            }
            let after = self.checkins.last().map(|c| c.id).unwrap_or(0);
            let more: Vec<CheckIn> = self.call(
                method::CHAT_LIST,
                json!({"crew": crew, "after_id": after, "limit": 200}),
            )?;
            self.changed |= !more.is_empty();
            self.checkins.extend(more);
        }

        Ok(())
    }

    /// The files to read now: the selected run's worktree, else the crew's
    /// repo. Drops the tree of the last selection. git reads them, so they are
    /// read again only every 5 seconds while the user sees them or the agent
    /// writes something, else once a minute.
    fn stale_files(&mut self) -> Option<FilesSrc> {
        let src = self.files_src();
        if let Some(on_box @ FilesSrc::Box { .. }) = &src {
            // ssh takes too long to wait for here.
            if self.follow.as_ref().map(|f| &f.src) != Some(on_box) {
                self.files.clear();
                self.tree = None;
                self.changed = true;
                let (shown, paused) = (self.show_files.clone(), self.paused.clone());
                self.follow = Some(Follow::start(on_box.clone(), shown, paused));
            } else if self.files_at != self.events.last_seq
                && let Some(f) = &self.follow
            {
                f.poke();
            }
            self.files_at = self.events.last_seq;
            return None;
        }
        self.follow = None;
        if self.tree.as_ref().map(|t| &t.src) != src.as_ref() {
            self.files.clear();
            self.tree = None;
            self.changed = true;
            self.files_at = self.events.last_seq;
            return src;
        }
        let busy = self.show_files.load(Ordering::Relaxed) || self.files_at != self.events.last_seq;
        let keep = Duration::from_secs(if busy { 5 } else { 60 });
        let old = self.tree_at.is_none_or(|at| at.elapsed() >= keep);
        if old {
            self.files_at = self.events.last_seq;
        }
        src.filter(|_| old)
    }

    fn files_src(&self) -> Option<FilesSrc> {
        let status = self.status.as_ref()?;
        let far = self.fleet.as_ref().is_some_and(|f| f.home.is_some());
        let folder = |repo: &PathBuf| FilesSrc::Dir {
            repo: repo.clone(),
            dir: repo.clone(),
        };
        if let Some(run) = self.selected_run().filter(|_| !far) {
            for cv in &status.crews {
                let repo = &cv.crew.repo;
                for r in cv.goals.iter().flat_map(|g| &g.runs) {
                    if r.id != run {
                        continue;
                    }
                    let on_box = self
                        .fleet
                        .as_ref()
                        .is_some_and(|f| f.run_boxes.contains_key(&r.id));
                    return Some(match (&r.worktree, &r.branch) {
                        (Some(d), _) if !on_box && d.exists() => FilesSrc::Dir {
                            repo: repo.clone(),
                            dir: d.clone(),
                        },
                        (_, Some(b)) => FilesSrc::Branch {
                            repo: repo.clone(),
                            branch: b.clone(),
                        },
                        _ => folder(repo),
                    });
                }
            }
            return None;
        }
        if let Some(p) = self.selected.as_deref().and_then(|sel| {
            self.fleet.as_ref()?.projects.iter().find(|p| {
                sel == project_key(p.project.id)
                    || session_id(sel).is_some_and(|id| p.sessions.iter().any(|s| s.id == id))
            })
        }) {
            let id = self.selected.as_deref().and_then(session_id);
            let s = p.sessions.iter().find(|s| Some(s.id) == id);
            return Some(crate::copies::files_of(&p.project, s));
        }
        let name = self.selected.as_deref()?.strip_prefix("crew:")?;
        let cv = status.crews.iter().find(|c| c.crew.name == name)?;
        if let Some(repo) = crate::home::there(&cv.crew.repo) {
            let all = &self.fleet.as_ref()?.projects;
            let p = all.iter().find(|p| p.project.path == repo)?;
            return Some(crate::copies::files_of(&p.project, None));
        }
        Some(folder(&cv.crew.repo))
    }

    fn publish(&mut self) {
        if std::mem::take(&mut self.changed) || !self.wrote {
            self.news += 1;
        }
        self.wrote = false;
        self.told = Instant::now();
        let mut model = build_model(
            self.status.as_ref().zip(self.fleet.as_ref()),
            self.selected.as_deref(),
            &mut self.events,
            &self.partial,
            &self.checkins,
            &self.agents,
            self.error.clone(),
        );
        model.status.stuck = self.stuck.is_some();
        if let Some(e) = self.error.as_ref().filter(|_| model.status.down) {
            model.status.online = e.clone();
        }
        if let Some(s) = &mut model.session {
            s.waiting = self.waiting.clone();
            s.resumes_at = self.resumes_at;
            s.left = self.left.clone();
            s.now = self.now.clone();
        }
        let mut s = self.shared.lock().unwrap();
        let replies = s.replies.lock().unwrap().clone();
        s.model = Model {
            news: self.news,
            replies,
            files: self.files.clone(),
            files_root: self
                .tree
                .as_deref()
                .map(|t| files_root(&t.src))
                .unwrap_or_default(),
            tree: self.tree.clone(),
            ..model
        };
        s.touch();
    }
}

/// The name next to "Files": the branch, or the folder.
pub fn files_root(src: &FilesSrc) -> String {
    match src {
        FilesSrc::Branch { branch, .. } => branch.clone(),
        FilesSrc::Box { name, dir, .. } => {
            let last = dir.rsplit('/').find(|p| !p.is_empty()).unwrap_or(dir);
            format!("{name}: {last}")
        }
        FilesSrc::Dir { dir, .. } => dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    }
}

/// The `melliferd` to run: the one next to the app.
pub fn daemon_bin() -> PathBuf {
    std::env::var_os("MELLIFERD")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| {
                    p.parent()
                        .map(|d| d.join(format!("melliferd{}", std::env::consts::EXE_SUFFIX)))
                })
                .filter(|p| p.exists())
        })
        .unwrap_or_else(|| PathBuf::from("melliferd"))
}

/// For the status, which takes the service no time.
fn connect() -> Result<Client, mellifer_protocol::ClientError> {
    let c = Client::connect_default()?;
    c.wait_at_most(Duration::from_secs(10))?;
    Ok(c)
}

fn start_daemon() -> Result<(), String> {
    let mut c = Proc::new(daemon_bin());
    // In the window of a home, this computer's own is what is missing.
    c.args(["run", "--detach"])
        .env("MELLIFER_HOME", crate::home::own_folder());
    mellifer_sys::quiet(&mut c)
        .status()
        .map_err(|e| format!("Couldn’t start Mellifer’s background service: {e}"))
        .and_then(|s| {
            s.success()
                .then_some(())
                .ok_or_else(|| "Mellifer’s background service didn’t start".to_string())
        })
}

/// How the user answered an agent's question, as a line in the feed. What
/// the mode or a stop answered isn't theirs.
fn answered(e: &Value) -> Option<FeedItem> {
    let said = match e["means"].as_str()? {
        "once" => "You allowed it".to_string(),
        "always" => match e["choice"].as_str() {
            Some("project") => "You allowed it for good in this project".into(),
            Some("prefix") => format!("You answered: {}", e["name"].as_str()?),
            _ => "You allowed it for this chat".into(),
        },
        "no" | "never" => match e["reason"].as_str() {
            Some(why) => format!("You didn't allow it: {why}"),
            None => "You didn't allow it".into(),
        },
        _ => format!("You answered “{}”", e["name"].as_str()?),
    };
    (e["by"] == "you").then(|| FeedItem::System(said.into()))
}

// ---------------------------------------------------------------- model building

pub fn run_dot(s: RunStatus) -> Dot {
    match s {
        RunStatus::Queued => Dot::Paused,
        RunStatus::Running => Dot::Working,
        RunStatus::Stopped => Dot::Needs,
        RunStatus::Failed => Dot::Red,
        RunStatus::Succeeded => Dot::Done,
    }
}

/// "Claude", "Codex" and so on.
pub fn agent_name(a: Agent) -> &'static str {
    crate::agents::label(a)
}

pub fn run_name(r: &mellifer_core::Run) -> String {
    match r.kind {
        RunKind::Lead => format!("lead-{}", r.goal_id.unwrap_or(r.id)),
        RunKind::Worker => mellifer_core::slug(&r.title, 28),
    }
}

/// Goals shown per crew in the sidebar (newest first).
const GOALS_SHOWN: usize = 4;

/// Read `status`: a [`StatusInfo`] (or a plain [`StatusResult`] from an
/// older daemon), plus the rented-box fields a newer daemon adds to each box.
pub fn parse_status(raw: Value) -> Result<(StatusResult, Fleet), String> {
    let extras: Vec<(Option<i64>, Option<String>)> = raw["boxes"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|b| {
                    (
                        b["hetzner_id"].as_i64(),
                        b["provision"].as_str().map(str::to_string),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let mut info: StatusInfo = serde_json::from_value(raw)
        .map_err(|e| format!("The background service answered something unexpected: {e}"))?;
    let home = crate::home::here();
    if let Some(b) = home {
        far_folders(&mut info.status, b);
    }
    let boxes = info
        .boxes
        .into_iter()
        .enumerate()
        .map(|(i, view)| {
            let (hetzner_id, provision) = extras.get(i).cloned().unwrap_or_default();
            FleetBox {
                view,
                hetzner_id,
                provision,
            }
        })
        .collect();
    Ok((
        info.status,
        Fleet {
            boxes,
            run_boxes: info.run_boxes,
            crew_boxes: info.crew_boxes,
            projects: info.projects,
            library: info.library,
            unread: info.unread,
            chats_now: info.chats_now,
            runs_now: info.runs_now,
            questions: info.questions,
            history: info.history,
            homes: info.homes,
            home: home.map(Into::into),
        },
    ))
}

/// The crews' folders are on box `home`: nothing here may take them for one
/// of this computer's.
fn far_folders(s: &mut StatusResult, home: &str) {
    for c in &mut s.crews {
        c.crew.repo = crate::home::away(home, &c.crew.repo);
        for r in c.goals.iter_mut().flat_map(|g| &mut g.runs) {
            r.worktree = r.worktree.take().map(|w| crate::home::away(home, &w));
        }
    }
}

/// `N boxes online`: this Mac plus every healthy box.
pub fn online_text(fleet: &Fleet) -> String {
    if let Some(b) = &fleet.home {
        return format!("on {b}");
    }
    let n = 1 + fleet.boxes.iter().filter(|b| b.usable()).count();
    if n == 1 {
        "1 box online".into()
    } else {
        format!("{n} boxes online")
    }
}

pub fn build_model(
    status: Option<(&StatusResult, &Fleet)>,
    selected: Option<&str>,
    events: &mut Reading,
    writing: &str,
    checkins: &[CheckIn],
    agents: &BTreeMap<String, Agent>,
    error: Option<String>,
) -> Model {
    let Some((st, fleet_ref)) = status else {
        return Model {
            org: "Mellifer".into(),
            trouble: error.clone(),
            offline: Some(
                error.unwrap_or_else(|| "Starting Mellifer’s background service…".into()),
            ),
            status: StatusBar {
                down: true,
                online: "Mellifer’s background service isn’t running".into(),
                ..StatusBar::default()
            },
            ..Model::default()
        };
    };

    let rb = &fleet_ref.run_boxes;

    // This Mac first: its projects, then every crew (the lead always runs
    // here), with the runs that are not on a box. A crew that works in a
    // project's folder is listed in that project.
    // In the window of a home, everything is on that box.
    let far = fleet_ref.home.as_ref();
    let mut projects = folder_rows(fleet_ref, far);
    for cv in &st.crews {
        let row = project_row(cv, true, |id| far.is_some() || !rb.contains_key(&id));
        let repo = far.and_then(|_| crate::home::there(&cv.crew.repo));
        let repo = repo.map_or_else(|| cv.crew.repo.clone(), PathBuf::from);
        let home = fleet_ref
            .projects
            .iter()
            .find(|p| p.project.box_name.as_ref() == far && same_folder(&p.project.path, &repo));
        let home = home.map(|p| p.project.id);
        match projects.iter_mut().find(|r| home.is_some() && r.id == home) {
            Some(p) => {
                p.sessions.push(SessionRow {
                    key: format!("crew:{}", cv.crew.name),
                    name: cv.crew.name.clone(),
                    dot: Dot::Paused,
                    state: "crew".into(),
                    chip: true,
                });
                p.sessions.extend(row.sessions);
            }
            None => projects.push(row),
        }
    }
    let mut boxes = vec![BoxRow {
        key: Some(far.map_or(HOST_KEY.into(), |b| format!("box:{b}"))),
        name: st.hostname.clone(),
        meta: match far {
            Some(_) => "always on".into(),
            None => mellifer_sys::THIS_MACHINE.into(),
        },
        down: false,
        projects,
    }];
    // Then each box, with the crews that have runs on it.
    for b in fleet_ref.boxes.iter().filter(|_| far.is_none()) {
        let name = &b.view.name;
        let mut projects = folder_rows(fleet_ref, Some(name));
        projects.extend(
            st.crews
                .iter()
                .map(|cv| project_row(cv, false, |id| rb.get(&id) == Some(name)))
                .filter(|p| !p.sessions.is_empty()),
        );
        boxes.push(BoxRow {
            key: Some(format!("box:{name}")),
            name: name.clone(),
            meta: b.meta(),
            down: !b.usable(),
            projects,
        });
    }

    let session = session_view(st, fleet_ref, selected, events, writing, checkins, agents);
    let forwards: usize = fleet_ref.boxes.iter().map(|b| b.view.forwards.len()).sum();
    let mut right: Vec<String> = fleet_ref
        .boxes
        .iter()
        .map(|b| format!("{} {}", b.view.name, b.meta()))
        .collect();
    if st.keeping_awake {
        right.push("keeping awake".into());
    }
    let right = right.join(" · ");
    Model {
        demo: false,
        live: Some(std::sync::Arc::new(st.clone())),
        fleet: Some(std::sync::Arc::new(fleet_ref.clone())),
        replies: BTreeMap::new(),
        news: 0,
        checkins: checkins.to_vec(),
        org: "Mellifer".into(),
        need_count: st.needs_you as usize,
        review_badge: None,
        boxes,
        selected: selected.map(str::to_string),
        session,
        files: Vec::new(),
        files_root: String::new(),
        tree: None,
        crew_agents: agents.clone(),
        trouble: error.clone(),
        status: StatusBar {
            down: error.is_some(),
            stuck: false,
            online: if error.is_some() {
                "Mellifer’s background service isn’t answering".into()
            } else {
                online_text(fleet_ref)
            },
            working: st.running as usize
                + fleet_ref
                    .projects
                    .iter()
                    .flat_map(|p| &p.sessions)
                    .filter(|s| s.state == SessionState::Working)
                    .count(),
            need: st.needs_you as usize,
            ports: (forwards > 0).then_some(forwards),
            // Not every agent says what it costs: nothing, rather than a zero.
            today: match st.today_usd >= 0.005 {
                true => format!("{} today", usd(st.today_usd)),
                false => String::new(),
            },
            right,
        },
        offline: error.or_else(|| {
            (st.crews.is_empty() && fleet_ref.projects.is_empty())
                .then(|| "Open a folder to chat with an agent in it.".into())
        }),
    }
}

/// The projects on box `on` (`None`: this computer).
fn folder_rows(fleet: &Fleet, on: Option<&String>) -> Vec<ProjectRow> {
    let here = |p: &&ProjectView| p.project.box_name.as_ref() == on;
    fleet
        .projects
        .iter()
        .filter(here)
        .map(|p| ProjectRow {
            key: Some(project_key(p.project.id)),
            id: Some(p.project.id),
            name: p.project.name.clone(),
            count: None,
            sessions: p
                .sessions
                .iter()
                .map(|s| SessionRow {
                    key: session_key(s.id, s.kind),
                    name: s.title.clone(),
                    dot: fleet.dot(s),
                    state: match (s.kind, s.state) {
                        (SessionKind::Terminal, _) => String::new(),
                        _ if fleet.asks(s.id) => "needs you".into(),
                        (_, SessionState::Working) => "working".into(),
                        (_, SessionState::Failed) => "failed".into(),
                        (k, SessionState::Idle) => crate::projects::agent_label(k).into(),
                    },
                    chip: false,
                })
                .collect(),
        })
        .collect()
}

pub fn chat_dot(s: SessionState) -> Dot {
    match s {
        SessionState::Working => Dot::Working,
        SessionState::Failed => Dot::Red,
        SessionState::Idle => Dot::Done,
    }
}

fn same_folder(a: &str, b: &std::path::Path) -> bool {
    let b = b.to_string_lossy();
    if cfg!(windows) {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

/// A project (ready for a new chat), a chat or a terminal.
fn folder_view(
    st: &StatusResult,
    fleet: &Fleet,
    sel: &str,
    events: &mut Reading,
    writing: &str,
) -> Option<SessionView> {
    let id = session_id(sel);
    let (p, s) = fleet.projects.iter().find_map(|p| {
        if project_key(p.project.id) == sel {
            return Some((p, None));
        }
        let s = p.sessions.iter().find(|s| Some(s.id) == id)?;
        Some((p, Some(s)))
    })?;
    let copy = s.and_then(|s| s.copy.as_ref()).filter(|c| c.is_ready());
    let path = copy.map_or(&p.project.path, |c| &c.path);
    let host = p
        .project
        .box_name
        .clone()
        .unwrap_or_else(|| st.hostname.clone());
    let remote = p.project.box_name.as_ref().map(|name| RemoteShell {
        box_name: name.clone(),
        destination: fleet
            .find(name)
            .map(|b| b.view.destination.clone())
            .unwrap_or_default(),
        dir: Some(path.clone()),
    });
    let mut view = SessionView {
        title: p.project.name.clone(),
        place: match &p.project.box_name {
            Some(b) => format!("{} on {b}", p.project.name),
            None => p.project.name.clone(),
        },
        subtitle: format!("{host} / {path}"),
        cwd: remote.is_none().then(|| PathBuf::from(path)),
        host,
        remote,
        ..SessionView::default()
    };
    let Some(s) = s else { return Some(view) };
    view.title = s.title.clone();
    view.port = s.port;
    if !s.kind.is_chat() {
        view.run = s.run.clone();
        return Some(view);
    }
    view.dot = Some(fleet.dot(s));
    if s.cost_usd > 0.0 {
        view.place.push_str(&format!(" · {}", usd(s.cost_usd)));
    }
    let working = s.state == SessionState::Working;
    if working {
        view.since = events.asked;
    }
    let (feed, turns) = events.shown(&(
        Vec::new(),
        vec![path.clone()],
        !working,
        s.error.clone(),
        None,
    ));
    view.history = turns.len();
    view.turns = turns;
    view.seqs = events.seqs();
    view.feed = with_writing(feed, writing);
    view.model_label = crate::projects::agent_label(s.kind).into();
    Some(view)
}

/// A crew in the sidebar with the runs `keep` accepts. `count` shows the
/// number of open goals (only under this Mac, so it isn't repeated).
fn project_row(cv: &CrewView, count: bool, keep: impl Fn(i64) -> bool) -> ProjectRow {
    let mut goals: Vec<_> = cv.goals.iter().collect();
    goals.sort_by_key(|g| std::cmp::Reverse(g.goal.id));
    let mut sessions = Vec::new();
    for g in goals.into_iter().take(GOALS_SHOWN) {
        let mut runs: Vec<_> = g.runs.iter().filter(|r| keep(r.id)).collect();
        runs.sort_by_key(|r| r.id);
        for r in runs {
            sessions.push(SessionRow {
                key: format!("run:{}", r.id),
                name: run_name(r),
                dot: run_dot(r.status),
                state: r.status.label().to_string(),
                chip: r.kind == RunKind::Lead,
            });
        }
    }
    let open = cv
        .goals
        .iter()
        .filter(|g| {
            !matches!(
                g.goal.status,
                mellifer_core::GoalStatus::Done | mellifer_core::GoalStatus::Failed
            )
        })
        .count();
    ProjectRow {
        key: Some(format!("crew:{}", cv.crew.name)),
        id: None,
        name: cv.crew.name.clone(),
        count: (count && open > 0).then_some(open),
        sessions,
    }
}

fn session_view(
    st: &StatusResult,
    fleet: &Fleet,
    selected: Option<&str>,
    events: &mut Reading,
    writing: &str,
    checkins: &[CheckIn],
    agents: &BTreeMap<String, Agent>,
) -> Option<SessionView> {
    let sel = selected?;
    if sel.starts_with("project:") || session_id(sel).is_some() {
        return folder_view(st, fleet, sel, events, writing);
    }
    if sel == HOST_KEY {
        return Some(SessionView {
            run: Vec::new(),
            port: None,
            place: String::new(),
            title: st.hostname.clone(),
            subtitle: format!("{} · {}", st.hostname, mellifer_sys::THIS_MACHINE),
            cwd: mellifer_sys::user_home(),
            host: st.hostname.clone(),
            ..SessionView::default()
        });
    }
    if let Some(name) = sel.strip_prefix("box:") {
        let b = fleet.find(name)?;
        return Some(SessionView {
            run: Vec::new(),
            port: None,
            place: String::new(),
            title: name.to_string(),
            subtitle: format!("{} · {}", b.view.destination, b.meta()),
            host: name.to_string(),
            remote: Some(RemoteShell {
                box_name: name.to_string(),
                destination: b.view.destination.clone(),
                dir: None,
            }),
            ..SessionView::default()
        });
    }
    let agent_label = |crew: &mellifer_core::Crew| {
        let agent = agents.get(&crew.name).copied().unwrap_or_default();
        format!(
            "{} · {}",
            agent_name(agent),
            crew.model.as_deref().unwrap_or("default")
        )
    };
    if let Some(name) = sel.strip_prefix("crew:") {
        let cv = st.crews.iter().find(|c| c.crew.name == name)?;
        // The crew chat's checkpoints are its goals, oldest first.
        let mut goals: Vec<_> = cv.goals.iter().collect();
        goals.sort_by_key(|g| g.goal.id);
        let turns: Vec<Turn> = goals
            .iter()
            .map(|g| Turn {
                kind: format!("#{}", g.goal.id),
                target: g.goal.text.lines().next().unwrap_or("").to_string(),
                meta: g.goal.status.as_str().to_string(),
                tone: match g.goal.status {
                    mellifer_core::GoalStatus::Failed => Tone::Bad,
                    mellifer_core::GoalStatus::Paused => Tone::Warn,
                    _ => Tone::Ok,
                },
                said: None,
                diff: Vec::new(),
            })
            .collect();
        let feed = checkins
            .iter()
            .map(|c| {
                let t = c.text.clone().into();
                match c.author {
                    mellifer_core::Author::You => FeedItem::User(t),
                    mellifer_core::Author::Lead => FeedItem::Prose(t),
                    mellifer_core::Author::Crew => FeedItem::System(t),
                }
            })
            .collect::<Vec<_>>()
            .into();
        return Some(SessionView {
            run: Vec::new(),
            port: None,
            place: String::new(),
            title: cv.crew.name.clone(),
            dot: None,
            subtitle: match fleet.home {
                Some(_) => format!("{} · crew chat", cv.crew.repo.display()),
                None => format!("{} / {} · crew chat", st.hostname, cv.crew.repo.display()),
            },
            feed,
            seqs: Default::default(),
            decision: None,
            model_label: agent_label(&cv.crew),
            worktree: format!("repo · {}", cv.crew.repo.display()),
            history: turns.len(),
            pr_url: None,
            cwd: Some(cv.crew.repo.clone()),
            repo: Some(cv.crew.repo.clone()),
            host: st.hostname.clone(),
            asked: String::new(),
            turns: turns.into(),
            ports: Vec::new(),
            remote: crate::home::there(&cv.crew.repo)
                .and_then(|dir| Some(box_shell(fleet, fleet.home.as_ref()?, Some(dir)))),
            waiting: Vec::new(),
            resumes_at: None,
            left: Vec::new(),
            since: None,
            now: None,
        });
    }
    let id: i64 = sel.strip_prefix("run:")?.parse().ok()?;
    for cv in &st.crews {
        for g in &cv.goals {
            let Some(r) = g.runs.iter().find(|r| r.id == id) else {
                continue;
            };
            let remote = remote_shell(fleet, r, &cv.crew);
            let local = r.worktree.as_ref().map(|w| w.display().to_string());
            // That of a home begins at its root.
            let there = remote.as_ref().and_then(|x| x.dir.clone());
            let there = there.map(|d| d.trim_start_matches('/').to_string());
            let asked = match r.kind {
                RunKind::Lead => g.goal.text.clone(),
                RunKind::Worker => r.title.clone(),
            };
            let (feed, turns) = events.shown(&(
                vec![asked.clone()],
                local.into_iter().collect(),
                r.status != RunStatus::Running,
                r.error.clone(),
                there,
            ));
            let feed = with_writing(feed, writing);
            let host = remote
                .as_ref()
                .map(|x| x.box_name.clone())
                .unwrap_or_else(|| st.hostname.clone());
            return Some(SessionView {
                run: Vec::new(),
                port: None,
                place: String::new(),
                title: run_name(r),
                dot: Some(run_dot(r.status)),
                seqs: Default::default(),
                subtitle: crate::agents::with_cost(
                    format!("{} / {} · goal #{}", host, cv.crew.name, g.goal.id),
                    r.agent,
                    r.cost_usd,
                ),
                feed,
                decision: None,
                model_label: agent_label(&cv.crew),
                worktree: match &r.branch {
                    Some(b) => format!("worktree · {b}"),
                    None => format!("repo · {}", cv.crew.repo.display()),
                },
                history: turns.len(),
                pr_url: g.goal.pr_url.clone(),
                cwd: Some(
                    r.worktree
                        .clone()
                        .filter(|p| p.exists())
                        .unwrap_or_else(|| cv.crew.repo.clone()),
                ),
                repo: Some(cv.crew.repo.clone()),
                host,
                asked,
                turns,
                ports: Vec::new(),
                remote,
                waiting: Vec::new(),
                resumes_at: None,
                left: Vec::new(),
                since: r.started_at,
                now: None,
            });
        }
    }
    None
}

/// Where the Terminal tab opens a shell for run `r`, when it runs on a box:
/// the box's destination and the run's worktree there (relative to home).
pub fn remote_shell(
    fleet: &Fleet,
    r: &mellifer_core::Run,
    crew: &mellifer_core::Crew,
) -> Option<RemoteShell> {
    let name = fleet.run_boxes.get(&r.id)?;
    let dir = match fleet.home {
        // The service there keeps its worktrees as one here does.
        Some(_) => crate::home::there(r.worktree.as_ref().unwrap_or(&crew.repo)),
        None => r
            .branch
            .as_deref()
            .map(|b| mellifer_core::remote::remote_worktree(crew.id, &crew.name, b)),
    };
    Some(box_shell(fleet, name, dir))
}

fn box_shell(fleet: &Fleet, name: &str, dir: Option<String>) -> RemoteShell {
    RemoteShell {
        box_name: name.into(),
        destination: fleet
            .find(name)
            .map(|b| b.view.destination.clone())
            .unwrap_or_default(),
        dir,
    }
}

/// `text` with the paths under folder `root` made relative to it. Agents on
/// Windows write them with either slash.
/// `None` when there are none.
fn without_root(text: &str, root: &str) -> Option<String> {
    let slashes = root.replace('\\', "/");
    if !text.contains(root) && !text.contains(&slashes) {
        return None;
    }
    let t = text
        .replace(&format!("{root}/"), "")
        .replace(&format!("{root}\\"), "")
        .replace(&format!("{slashes}/"), "");
    Some(t)
}

/// [`without_root`] for a run on a box, where only the part of the worktree's
/// path under the home folder is known.
fn without_remote_root(text: &str, dir: &str) -> String {
    let needle = format!("/{dir}/");
    let mut out = text.to_string();
    while let Some(at) = out.find(&needle) {
        let from = out[..at]
            .rfind([' ', '"', '\'', '=', '('])
            .map_or(0, |i| i + 1);
        out.replace_range(from..at + needle.len(), "");
    }
    out
}

/// A turn's diff lines, as in [`Turn::diff`].
type DiffLines = Vec<(char, String, String)>;

/// Lines of one turn's diff that are kept; nobody reads past this here.
const DIFF_LINES: usize = 400;

fn cut(mut d: DiffLines) -> DiffLines {
    if d.len() > DIFF_LINES {
        let more = d.len() - DIFF_LINES;
        d.truncate(DIFF_LINES);
        d.push(('c', String::new(), format!("… {more} more lines")));
    }
    d
}

/// What a claude tool call changes, from its input. An edit doesn't say where
/// in the file it is, so only a whole written file has line numbers.
fn claude_diff(name: &str, input: &Value) -> DiffLines {
    let edit = |e: &Value| {
        let side = |k: char, key: &str| -> DiffLines {
            e[key]
                .as_str()
                .unwrap_or("")
                .lines()
                .map(|l| (k, String::new(), l.to_string()))
                .collect()
        };
        let mut d = side('m', "old_string");
        d.extend(side('p', "new_string"));
        d
    };
    cut(match name {
        "Edit" => edit(input),
        "MultiEdit" => input["edits"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(edit)
            .collect(),
        "Write" => input["content"]
            .as_str()
            .unwrap_or("")
            .lines()
            .enumerate()
            .map(|(i, l)| ('p', (i + 1).to_string(), l.to_string()))
            .collect(),
        _ => Vec::new(),
    })
}

/// The lines of a codex file change's diff.
fn codex_diff(diff: &str) -> DiffLines {
    cut(diff
        .lines()
        .filter(|l| !l.starts_with("--- ") && !l.starts_with("+++ "))
        .map(|l| {
            let (k, t) = match l.as_bytes().first() {
                Some(b'+') => ('p', &l[1..]),
                Some(b'-') => ('m', &l[1..]),
                Some(b' ') => ('c', &l[1..]),
                _ => ('c', l),
            };
            (k, String::new(), t.to_string())
        })
        .collect())
}

/// "done", "1 line", "12 lines": what a tool call answered.
fn lines_meta(text: &str) -> String {
    match text.lines().count() {
        0 => "done".into(),
        1 => "1 line".into(),
        n => format!("{n} lines"),
    }
}

/// One finished codex item (`item/completed`) as feed items, with a diff for
/// each tool call.
fn tool_state(ok: bool) -> ToolState {
    if ok { ToolState::Ok } else { ToolState::Failed }
}

/// The agent has stopped, so nothing is running any more.
fn stop_tools(feed: &mut [FeedItem]) {
    for it in feed {
        if let FeedItem::Tool { state, meta, .. } = it
            && *state == ToolState::Running
        {
            *state = ToolState::Stopped;
            *meta = "stopped".into();
        }
    }
}

fn codex_item(item: &Value, out: &mut Vec<FeedItem>, diffs: &mut Vec<DiffLines>) {
    let done = !matches!(item["status"].as_str(), Some("failed" | "declined"));
    match item["type"].as_str() {
        Some("agentMessage") => {
            let t = item["text"].as_str().unwrap_or("").trim();
            if !t.is_empty() {
                out.push(FeedItem::Prose(t.to_string().into()));
            }
        }
        Some("commandExecution") => {
            let cmd = match &item["command"] {
                Value::Array(a) => a
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
                c => c.as_str().unwrap_or("").to_string(),
            };
            let code = item["exitCode"].as_i64();
            let ok = done && code.unwrap_or(0) == 0;
            out.push(FeedItem::Tool {
                state: tool_state(ok),
                name: "Run".into(),
                target: cmd.lines().next().unwrap_or("").to_string().into(),
                meta: match code {
                    Some(n) if n != 0 => format!("exit {n}").into(),
                    _ if !ok => "denied or failed".into(),
                    _ => lines_meta(item["aggregatedOutput"].as_str().unwrap_or("")).into(),
                },
            });
            diffs.push(Vec::new());
        }
        Some("fileChange") => {
            for ch in item["changes"].as_array().into_iter().flatten() {
                // The kind is a word or, in other versions, `{"type": "add"}`.
                let kind = ch["kind"].as_str().or(ch["kind"]["type"].as_str());
                let name = match kind {
                    Some("add") => "Write",
                    Some("delete") => "Delete",
                    _ => "Edit",
                };
                out.push(FeedItem::Tool {
                    state: tool_state(done),
                    name: name.into(),
                    target: ch["path"].as_str().unwrap_or("").to_string().into(),
                    meta: if done { "done" } else { "denied or failed" }.into(),
                });
                diffs.push(codex_diff(ch["diff"].as_str().unwrap_or("")));
            }
        }
        _ => {}
    }
}

/// A run's stored events (claude's stream-json, or codex's app-server
/// messages) as feed items, and one diff per tool call in the same order. Each
/// event is read once and not kept: a long chat's are many megabytes.
#[derive(Default)]
pub struct Reading {
    items: Vec<FeedItem>,
    diffs: Vec<DiffLines>,
    /// The event of each of `items`.
    seqs: Vec<i64>,
    /// Tool calls without a result, by id: where they are in `items`.
    pending: BTreeMap<String, usize>,
    /// What each of the agent's sessions cost so far.
    totals: BTreeMap<String, f64>,
    pub last_seq: i64,
    /// When the user last said something.
    asked: Option<i64>,
    /// The feed as it was last shown, and for what.
    shown: Option<Shown>,
}

/// How a feed is shown: what comes first, the folders whose paths are cut
/// short, whether the agent has stopped, why it did, and the folder on a box.
type How = (
    Vec<String>,
    Vec<String>,
    bool,
    Option<String>,
    Option<String>,
);
type Shown = (How, Arc<Vec<FeedItem>>, Arc<Vec<Turn>>);

impl Reading {
    fn seqs(&self) -> Arc<Vec<i64>> {
        Arc::new(self.seqs.clone())
    }

    fn extend(&mut self, events: &[EventView]) {
        for e in events {
            self.push(e);
            self.last_seq = e.seq;
            self.seqs.resize(self.items.len(), e.seq);
            self.shown = None;
        }
    }

    /// The feed and the turns for the window. Made again only if an event came
    /// or `how` changed.
    fn shown(&mut self, how: &How) -> (Arc<Vec<FeedItem>>, Arc<Vec<Turn>>) {
        if let Some((h, feed, turns)) = &self.shown
            && h == how
        {
            return (feed.clone(), turns.clone());
        }
        let (first, roots, stopped, error, there) = how;
        let mut items = self.items.clone();
        for it in &mut items {
            if let FeedItem::Tool { target, .. } = it {
                for r in roots {
                    if let Some(t) = without_root(target, r) {
                        *target = t.into();
                    }
                }
                if let Some(dir) = there {
                    *target = without_remote_root(target, dir).into();
                }
            }
        }
        if *stopped {
            stop_tools(&mut items);
        }
        let first = first.iter().map(|t| FeedItem::User(t.clone().into()));
        let mut feed: Vec<FeedItem> = first.chain(items).collect();
        if let Some(e) = error {
            feed.push(FeedItem::System(e.clone().into()));
        }
        let mut turns = turns_from_feed(&feed);
        // One turn and one diff per tool call, in the same order.
        for (t, d) in turns.iter_mut().zip(&self.diffs) {
            t.diff = d.clone();
        }
        let (feed, turns) = (Arc::new(feed), Arc::new(turns));
        self.shown = Some((how.clone(), feed.clone(), turns.clone()));
        (feed, turns)
    }

    /// Tool calls get their result summary from the matching `tool_result`.
    fn push(&mut self, ev: &EventView) {
        let Reading {
            items: out,
            diffs,
            pending,
            totals,
            asked,
            ..
        } = self;
        let e = &ev.event;
        match e["method"].as_str() {
            Some("item/completed") => {
                codex_item(&e["params"]["item"], out, diffs);
                return;
            }
            Some("turn/completed") => {
                let how = e["params"]["turn"]["status"].as_str().unwrap_or("stopped");
                out.push(match how {
                    "completed" => ended(None, String::new()),
                    "interrupted" => ended(Some("aborted_streaming"), String::new()),
                    _ => ended(Some(how), String::new()),
                });
                return;
            }
            _ => {}
        }
        match e["type"].as_str() {
            Some(USER_MESSAGE) => {
                *asked = Some(ev.at);
                let files: Vec<String> = e["attachments"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| Some(p.as_str()?.to_string()))
                    .collect();
                if !files.is_empty() {
                    out.push(FeedItem::Files(files));
                }
                let text = e["text"].as_str().unwrap_or("");
                if !text.is_empty() {
                    out.push(FeedItem::User(text.to_string().into()));
                }
            }
            Some(asks::ANSWERED) => out.extend(answered(e)),
            // The card over the message box shows it while it waits.
            Some(asks::ASKED) => {}
            Some(
                mellifer_protocol::MOVED
                | mellifer_protocol::review::LOOKED_OVER
                | mellifer_core::said::BRANCHED
                | mellifer_core::history::IMPORTED
                | asks::NOTE,
            ) => {
                let text = e["text"].as_str().unwrap_or_default();
                out.push(FeedItem::System(text.to_string().into()));
            }
            Some("assistant") => {
                for b in e
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    match b["type"].as_str() {
                        Some("text") => {
                            let t = b["text"].as_str().unwrap_or("").trim();
                            // What a helper says is for the agent that sent it.
                            if !t.is_empty() && e["parent_tool_use_id"].is_null() {
                                out.push(FeedItem::Prose(t.to_string().into()));
                            }
                        }
                        Some("tool_use") => {
                            let input = &b["input"];
                            let target = input["command"]
                                .as_str()
                                .or(input["file_path"].as_str())
                                .or(input["pattern"].as_str())
                                .or(input["path"].as_str())
                                // What a helper is sent to do.
                                .or(input["description"].as_str())
                                .unwrap_or("");
                            // Keep the whole first line: the view clips it, and the
                            // worktree prefix is stripped later.
                            let target = target.lines().next().unwrap_or("").to_string();
                            if let Some(id) = b["id"].as_str() {
                                pending.insert(id.to_string(), out.len());
                            }
                            diffs.push(claude_diff(b["name"].as_str().unwrap_or(""), input));
                            out.push(FeedItem::Tool {
                                state: ToolState::Running,
                                name: b["name"].as_str().unwrap_or("?").to_string().into(),
                                target: target.into(),
                                meta: Default::default(),
                            });
                        }
                        _ => {}
                    }
                }
            }
            Some("user") => {
                for b in e
                    .pointer("/message/content")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if b["type"].as_str() != Some("tool_result") {
                        continue;
                    }
                    let Some(ix) = b["tool_use_id"].as_str().and_then(|id| pending.remove(id))
                    else {
                        continue;
                    };
                    let err = b["is_error"].as_bool() == Some(true);
                    let text = tool_result_text(&b["content"]);
                    if let FeedItem::Tool { state, meta, .. } = &mut out[ix] {
                        *state = tool_state(!err);
                        *meta = if err {
                            "denied or failed".into()
                        } else {
                            lines_meta(&text).into()
                        };
                    }
                }
            }
            Some("result") => {
                stop_tools(out);
                pending.clear();
                let ok = e["is_error"].as_bool() != Some(true);
                let total = e["total_cost_usd"].as_f64().unwrap_or(0.0);
                let before = totals
                    .insert(e["session_id"].as_str().unwrap_or("").to_string(), total)
                    .unwrap_or(0.0);
                let said = e["result"].as_str().unwrap_or("").replace('\u{2019}', "'");
                let limit = said.starts_with("You've hit your ") && said.contains("limit");
                let why = (!ok).then(|| match e["terminal_reason"].as_str() {
                    _ if limit => "limit",
                    r => r.unwrap_or("aborted_streaming"),
                });
                let cost = mellifer_core::turn_cost(total, before);
                out.push(ended(
                    why,
                    if cost < 0.005 {
                        String::new()
                    } else {
                        usd(cost)
                    },
                ));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
fn read_events(events: &[EventView]) -> (Vec<FeedItem>, Vec<DiffLines>) {
    let mut r = Reading::default();
    r.extend(events);
    (r.items, r.diffs)
}

/// What is being written reads like a message that has arrived.
fn with_writing(mut feed: Arc<Vec<FeedItem>>, writing: &str) -> Arc<Vec<FeedItem>> {
    let t = writing.trim();
    if !t.is_empty() {
        Arc::make_mut(&mut feed).push(FeedItem::Prose(t.to_string().into()));
    }
    feed
}

/// The line under an answer. `why` is set when it ended early.
fn ended(why: Option<&str>, cost: String) -> FeedItem {
    let stopped = why == Some("aborted_streaming");
    let said = match why {
        None => "",
        Some("aborted_streaming") => "You stopped this answer",
        Some("max_turns") => "Hit the turn limit",
        Some("limit") => "Cut off by the usage limit",
        Some(_) => "Ended early",
    };
    let text = match (said, cost.as_str()) {
        ("", "") => "Finished".into(),
        (a, "") => a.into(),
        ("", b) => b.to_string().into(),
        (a, b) => format!("{a} · {b}").into(),
    };
    FeedItem::End {
        text,
        stopped,
        code: why.filter(|_| !stopped).map(|w| w.to_string().into()),
    }
}

fn tool_result_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|x| x["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_piece_of_a_chat_is_whole_or_not_used() {
        let events = |seqs: &[i64]| -> Vec<EventView> {
            let one = |seq: &i64| EventView {
                seq: *seq,
                at: 0,
                event: Value::Null,
            };
            seqs.iter().map(one).collect()
        };
        let seqs = |e: Option<Vec<EventView>>| e.map(|e| e.iter().map(|e| e.seq).collect());
        let whole = |s: &[i64], end| -> Option<Vec<i64>> { seqs(whole_piece(events(s), end)) };
        assert_eq!(whole(&[1, 2, 3], 3), Some(vec![1, 2, 3]));
        // Number 3 is missing for good, since 5 is there. 5 is the next one's.
        assert_eq!(whole(&[1, 2, 5], 3), Some(vec![1, 2]));
        assert_eq!(whole(&[7], 3), Some(vec![]));
        // The chat ends here, or its next event is being written.
        assert_eq!(whole(&[1, 2], 3), None);
        assert_eq!(whole(&[], 3), None);
    }

    #[test]
    fn a_port_is_told_once() {
        let vite = ForwardView {
            box_name: "hz1".into(),
            remote_port: 5173,
            local_port: 5174,
            auto: true,
            command: Some("vite".into()),
            pid: Some(10),
            project: Some("shop".into()),
            url: Some("http://shop.localhost:1355/".into()),
        };
        assert_eq!(port_news(&vite), "shop is up: vite on shop.localhost:1355");
        let plain = ForwardView {
            project: None,
            url: None,
            ..vite.clone()
        };
        assert_eq!(port_news(&plain), "vite is up on localhost:5174");

        let db = ForwardView {
            remote_port: 5432,
            ..vite.clone()
        };
        let mine = ForwardView {
            remote_port: 4000,
            auto: false,
            ..vite.clone()
        };
        let restarted = ForwardView {
            pid: Some(11),
            ..vite.clone()
        };
        let mut n = PortNews::default();
        let mut news = |open: &[&ForwardView]| {
            n.see(open.iter().copied());
            std::mem::take(&mut n.fresh)
        };
        assert!(news(&[&plain]).is_empty(), "open before the app was");
        assert!(news(&[&vite]).is_empty(), "the same process");
        assert!(news(&[]).is_empty(), "the connection drops");
        assert!(news(&[&vite, &db, &mine]).is_empty(), "and is back");
        assert_eq!(news(&[&restarted]), std::slice::from_ref(&restarted));
        assert!(news(&[&restarted]).is_empty());
    }

    fn fixture(name: &str) -> Vec<EventView> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/claude")
            .join(name);
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .enumerate()
            .filter_map(|(i, l)| {
                Some(EventView {
                    seq: i as i64 + 1,
                    at: 0,
                    event: serde_json::from_str(l).ok()?,
                })
            })
            .collect()
    }

    #[test]
    fn fixture_feed_has_tools_prose_and_result() {
        let (feed, diffs) = read_events(&fixture("fix-bug.jsonl"));
        assert!(
            feed.iter()
                .any(|f| matches!(f, FeedItem::Tool { meta, .. } if !meta.is_empty()))
        );
        assert!(matches!(
            feed.last(),
            Some(FeedItem::End {
                stopped: false,
                code: None,
                ..
            })
        ));
        // One diff slot per tool call.
        assert_eq!(turns_from_feed(&feed).len(), diffs.len());
    }

    #[test]
    fn claude_edits_show_their_lines() {
        let line = |k, n: &str, t: &str| (k, n.to_string(), t.to_string());
        let e = json!({"file_path": "a", "old_string": "a", "new_string": "b\nc"});
        let edit = [line('m', "", "a"), line('p', "", "b"), line('p', "", "c")];
        assert_eq!(claude_diff("Edit", &e), edit);
        assert_eq!(claude_diff("MultiEdit", &json!({"edits": [e]})), edit);
        let w = claude_diff("Write", &json!({"content": "x\ny"}));
        assert_eq!(w, [line('p', "1", "x"), line('p', "2", "y")]);
        assert!(claude_diff("Bash", &json!({"command": "ls"})).is_empty());
        let long = claude_diff("Write", &json!({"content": "x\n".repeat(DIFF_LINES + 3)}));
        assert_eq!(long.last().unwrap().2, "… 3 more lines");
    }

    #[test]
    fn codex_runs_have_a_feed() {
        let item = |v: Value| json!({"method": "item/completed", "params": {"item": v}});
        let events: Vec<EventView> = [
            item(
                json!({"type": "commandExecution", "command": "cargo test", "exitCode": 101,
                "status": "failed", "aggregatedOutput": "boom\n"}),
            ),
            item(
                json!({"type": "fileChange", "status": "completed", "changes": [
                {"path": "a.rs", "kind": "update", "diff": "@@ -1 +1 @@\n-a\n+b\n"},
                {"path": "b.rs", "kind": {"type": "add"}, "diff": "x"}]}),
            ),
            item(json!({"type": "agentMessage", "text": "Fixed."})),
            json!({"method": "turn/completed", "params": {"turn": {"status": "completed"}}}),
        ]
        .into_iter()
        .map(|event| EventView {
            seq: 1,
            at: 0,
            event,
        })
        .collect();
        let (feed, diffs) = read_events(&events);
        let turns = turns_from_feed(&feed);
        let kinds: Vec<_> = turns.iter().map(|t| t.kind.as_str()).collect();
        assert_eq!(kinds, ["Run", "Edit", "Write"]);
        assert_eq!(turns[0].meta, "exit 101");
        assert_eq!(turns[2].said.as_deref(), Some("Fixed."));
        assert_eq!(diffs.len(), 3);
        assert_eq!(diffs[1][1], ('m', String::new(), "a".into()));
        assert!(matches!(feed.last(), Some(FeedItem::End { text, .. }) if text == "Finished"));
    }

    #[test]
    fn paths_lose_the_worktree() {
        let wt = r"C:\m\wt";
        assert_eq!(without_root(r"C:\m\wt\src\a.rs", wt).unwrap(), r"src\a.rs");
        assert_eq!(without_root("cat C:/m/wt/a.rs", wt).unwrap(), "cat a.rs");
        assert_eq!(without_root("/w/t/a.rs", "/w/t").unwrap(), "a.rs");
        assert_eq!(without_root("ls", wt), None);
        let dir = ".mellifer/worktrees/1-c/b";
        let cmd = "cat /home/me/.mellifer/worktrees/1-c/b/a.rs";
        assert_eq!(without_remote_root(cmd, dir), "cat a.rs");
        assert_eq!(without_remote_root("ls", dir), "ls");
    }

    #[test]
    fn each_answer_shows_its_own_cost() {
        let result = |total: f64, why: Option<&str>| EventView {
            seq: 0,
            at: 0,
            event: json!({"type": "result", "is_error": why.is_some(), "terminal_reason": why,
                "session_id": "s", "num_turns": 1, "total_cost_usd": total}),
        };
        let (feed, _) = read_events(&[
            result(0.5, None),
            result(0.75, None),
            result(1.0, Some("aborted_streaming")),
        ]);
        let lines: Vec<&str> = feed
            .iter()
            .map(|f| match f {
                FeedItem::End { text, .. } => text.as_str(),
                _ => panic!("not the end of an answer"),
            })
            .collect();
        assert_eq!(lines, ["$0.50", "$0.25", "You stopped this answer · $0.25"]);
    }

    #[test]
    fn a_tool_runs_until_its_result_or_the_end_of_the_turn() {
        let call = |id: &str| {
            json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": id, "name": "Bash", "input": {"command": "ls"}}]}})
        };
        let events = |v: Vec<Value>| -> Vec<EventView> {
            let v = v.into_iter().enumerate();
            v.map(|(i, event)| EventView {
                seq: i as i64,
                at: 100 + i as i64,
                event,
            })
            .collect()
        };
        let states = |v: Vec<Value>| -> Vec<ToolState> {
            let (feed, _) = read_events(&events(v));
            feed.iter()
                .filter_map(|f| match f {
                    FeedItem::Tool { state, .. } => Some(*state),
                    _ => None,
                })
                .collect()
        };
        let result = json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "a", "content": "x"}]}});
        let end = json!({"type": "result", "is_error": true, "num_turns": 1});
        let open = vec![call("a"), call("b"), result];
        assert_eq!(states(open.clone()), [ToolState::Ok, ToolState::Running]);
        let ended = [open, vec![end]].concat();
        assert_eq!(states(ended), [ToolState::Ok, ToolState::Stopped]);

        let said = |t: &str| json!({"type": USER_MESSAGE, "text": t});
        let e = events(vec![said("one"), call("a"), said("two"), call("b")]);
        let mut r = Reading::default();
        assert_eq!(r.asked, None);
        r.extend(&e);
        assert_eq!(r.asked, Some(102));
    }

    #[test]
    fn a_feed_is_made_once_and_read_in_pieces_as_in_one() {
        let e = fixture("fix-bug.jsonl");
        let how: How = (vec!["go".into()], vec![], true, None, None);
        let mut whole = Reading::default();
        whole.extend(&e);
        let mut parts = Reading::default();
        for one in e.chunks(1) {
            parts.extend(one);
            parts.shown(&how);
        }
        let (feed, turns) = parts.shown(&how);
        assert_eq!(feed, whole.shown(&how).0);
        assert_eq!(turns.len(), whole.shown(&how).1.len());
        // Nothing new: the same feed again, not a copy.
        assert!(Arc::ptr_eq(&feed, &parts.shown(&how).0));
        let new = with_writing(feed.clone(), "more");
        assert_eq!(new.len(), feed.len() + 1);
        assert!(Arc::ptr_eq(&feed, &with_writing(feed.clone(), " ")));
    }

    #[test]
    fn denied_tool_is_marked() {
        let (feed, _) = read_events(&fixture("denied.jsonl"));
        assert!(feed.iter().any(|f| matches!(
            f,
            FeedItem::Tool {
                state: ToolState::Failed,
                ..
            }
        )));
    }

    fn status_json() -> Value {
        let run = |id: i64, status: &str| {
            json!({
                "id": id, "crew_id": 1, "goal_id": 1, "kind": "worker", "agent": "claude",
                "title": format!("job {id}"), "prompt": "p", "status": status,
                "session_id": null, "worktree": null, "branch": format!("mellifer/{id}-job"),
                "cost_usd": 0.1, "result_text": null, "denials": null, "error": null,
                "attempt": 1, "created_at": 0, "started_at": null, "finished_at": null
            })
        };
        json!({
            "version": "0.1.0", "pid": 7, "hostname": "mac",
            "running": 2, "queued": 0, "needs_you": 0, "today_usd": 0.2, "keeping_awake": false,
            "crews": [{
                "crew": {
                    "id": 1, "name": "stats", "repo": "/tmp/stats", "test_cmd": null,
                    "checkin_minutes": 240, "max_parallel": 2, "default_budget_usd": 5.0,
                    "model": null, "created_at": 0
                },
                "goals": [{
                    "goal": {
                        "id": 1, "crew_id": 1, "text": "g", "done_when": null, "budget_usd": 5.0,
                        "spent_usd": 0.2, "status": "running", "plan_summary": null,
                        "branch": null, "pr_url": null, "note": null,
                        "created_at": 0, "updated_at": 0
                    },
                    "runs": [run(1, "running"), run(2, "running")]
                }]
            }],
            "boxes": [
                {
                    "name": "gpu-box", "destination": "me@gpu", "added_at": 0, "health": "ok",
                    "latency_ms": 41,
                    "check": {"at": 0, "reachable": true, "latency_ms": 41,
                              "git": "git version 2.43.0", "claude": "2.1.353 (Claude Code)",
                              "codex": null, "error": null},
                    "running": 1,
                    "forwards": [{"box": "gpu-box", "remote_port": 3000, "local_port": 3000}]
                },
                {
                    "name": "cloud", "destination": "root@1.2.3.4", "added_at": 0,
                    "health": "unknown", "hetzner_id": 99, "provision": "installing"
                },
                {
                    "name": "old", "destination": "old", "added_at": 0, "health": "failing",
                    "check": {"at": 0, "reachable": false, "latency_ms": null, "git": null,
                              "claude": null, "codex": null, "error": "timed out"}
                }
            ],
            "run_boxes": {"2": "gpu-box"},
            "crew_boxes": {"1": {"boxes": ["gpu-box"], "run_mode": "overflow"}}
        })
    }

    #[test]
    fn parses_status_info_with_rented_fields() {
        let (st, fleet) = parse_status(status_json()).unwrap();
        assert_eq!(st.hostname, "mac");
        assert_eq!(fleet.boxes.len(), 3);
        assert_eq!(fleet.boxes[0].hetzner_id, None);
        assert_eq!(fleet.boxes[1].hetzner_id, Some(99));
        assert!(fleet.boxes[1].installing() && fleet.boxes[1].rented());
        assert_eq!(fleet.boxes[0].meta(), "41 ms");
        assert_eq!(fleet.boxes[1].meta(), "installing");
        assert_eq!(fleet.boxes[2].meta(), "unreachable");
        assert_eq!(fleet.run_boxes.get(&2).map(String::as_str), Some("gpu-box"));
        assert_eq!(fleet.crew_boxes[&1].boxes, vec!["gpu-box".to_string()]);
        assert_eq!(online_text(&fleet), "2 boxes online");
    }

    #[test]
    fn plain_status_from_an_older_daemon_still_parses() {
        let mut v = status_json();
        let o = v.as_object_mut().unwrap();
        o.remove("boxes");
        o.remove("run_boxes");
        o.remove("crew_boxes");
        let (_, fleet) = parse_status(v).unwrap();
        assert!(fleet.boxes.is_empty());
        assert_eq!(online_text(&fleet), "1 box online");
    }

    #[test]
    fn sidebar_puts_runs_under_their_box() {
        let (st, fleet) = parse_status(status_json()).unwrap();
        let m = build_model(
            Some((&st, &fleet)),
            Some("run:2"),
            &mut Reading::default(),
            "",
            &[],
            &BTreeMap::new(),
            None,
        );
        let names: Vec<_> = m.boxes.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, vec!["mac", "gpu-box", "cloud", "old"]);
        let keys = |i: usize| -> Vec<String> {
            m.boxes[i]
                .projects
                .iter()
                .flat_map(|p| p.sessions.iter().map(|s| s.key.clone()))
                .collect()
        };
        assert_eq!(keys(0), vec!["run:1"]);
        assert_eq!(keys(1), vec!["run:2"]);
        assert!(m.boxes[2].projects.is_empty() && m.boxes[2].down);
        assert_eq!(m.boxes[1].meta, "41 ms");
        assert!(!m.boxes[1].down);
        assert_eq!(m.status.online, "2 boxes online");
        assert_eq!(m.status.ports, Some(1));
        assert_eq!(
            m.status.right,
            "gpu-box 41 ms · cloud installing · old unreachable"
        );
        // The selected run is on gpu-box: its terminal is an ssh shell there.
        let s = m.session.unwrap();
        assert_eq!(s.host, "gpu-box");
        let r = s.remote.unwrap();
        assert_eq!(r.destination, "me@gpu");
        assert_eq!(
            r.dir.as_deref(),
            Some(".mellifer/worktrees/1-stats/mellifer-2-job")
        );
    }

    #[test]
    fn a_home_has_its_crews_in_its_own_projects_and_no_folder_here() {
        // As the service hands on what a box says (daemon/src/homes/relay.rs).
        let mut v = status_json();
        v["hostname"] = "gpu-box".into();
        for r in ["1", "2"] {
            v["run_boxes"][r] = "gpu-box".into();
        }
        let repo = "/home/me/stats";
        for c in v["crews"].as_array_mut().unwrap() {
            c["crew"]["repo"] = repo.into();
        }
        v["projects"] = json!([{"id": 3, "name": "stats", "path": repo, "box_name": "gpu-box",
                                "created_at": 1, "sessions": []}]);
        let (mut st, mut fleet) = parse_status(v).unwrap();
        far_folders(&mut st, "gpu-box");
        fleet.home = Some("gpu-box".into());
        let crew = &st.crews[0].crew;
        assert!(crew.repo.is_relative(), "{}", crew.repo.display());
        let of = |sel: String| {
            build_model(
                Some((&st, &fleet)),
                Some(&sel),
                &mut Reading::default(),
                "",
                &[],
                &BTreeMap::new(),
                None,
            )
        };
        let m = of(format!("crew:{}", crew.name));
        assert_eq!(m.boxes.len(), 1);
        assert_eq!(m.boxes[0].key.as_deref(), Some("box:gpu-box"));
        assert_eq!(m.boxes[0].projects.len(), 1);
        assert_eq!(m.boxes[0].projects[0].sessions[0].name, crew.name);
        let shell = m.session.unwrap().remote.unwrap();
        assert_eq!(shell.destination, "me@gpu");
        assert_eq!(shell.dir.as_deref(), Some(repo));
        let shell = of("run:2".into()).session.unwrap().remote.unwrap();
        assert!(shell.dir.unwrap().starts_with('/'));
    }

    fn model(v: Value, sel: &str) -> Model {
        let (st, fleet) = parse_status(v).unwrap();
        let agents = BTreeMap::from([("stats".to_string(), Agent::Codex)]);
        build_model(
            Some((&st, &fleet)),
            Some(sel),
            &mut Reading::default(),
            "",
            &[],
            &agents,
            None,
        )
    }

    #[test]
    fn machines_can_be_selected() {
        let m = model(status_json(), "box:gpu-box");
        assert_eq!(m.cur_box().unwrap().unwrap().view.name, "gpu-box");
        let s = m.session.unwrap();
        assert_eq!(s.remote.unwrap().destination, "me@gpu");
        let m = model(status_json(), HOST_KEY);
        assert!(m.cur_box().unwrap().is_none());
        assert_eq!(m.session.unwrap().title, "mac");
        let m = model(status_json(), "box:gone");
        assert!(m.cur_box().is_none() && m.session.is_none());
    }

    #[test]
    fn selection_knows_its_crew_and_agent() {
        let m = model(status_json(), "run:2");
        assert_eq!(m.cur_run().unwrap().2.id, 2);
        assert_eq!(m.cur_crew().unwrap().crew.name, "stats");
        assert_eq!(m.session.unwrap().model_label, "Codex · default");
        let m = model(status_json(), "crew:stats");
        assert!(m.cur_run().is_none());
        assert_eq!(m.cur_crew().unwrap().crew.name, "stats");
    }

    #[test]
    fn needs_are_paused_goals_and_stopped_runs() {
        assert!(model(status_json(), "crew:stats").need_keys().is_empty());
        let mut v = status_json();
        v["crews"][0]["goals"][0]["runs"][1]["status"] = json!("stopped");
        assert_eq!(model(v, "crew:stats").need_keys(), vec!["run:2"]);
        // A paused goal with no stopped run opens its crew.
        let mut v = status_json();
        v["crews"][0]["goals"][0]["goal"]["status"] = json!("paused");
        assert_eq!(model(v, "crew:stats").need_keys(), vec!["crew:stats"]);
    }

    /// An app nobody touches draws nothing, and its panes ask one question
    /// together (docs/SPEED.md).
    #[test]
    fn nothing_new_wakes_nobody() {
        use std::io::{BufRead, BufReader, Write};
        use std::sync::atomic::AtomicUsize;
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("s");
        let l = mellifer_sys::UnixListener::bind(&sock).unwrap();
        let asked = Arc::new(AtomicUsize::new(0));
        let n = asked.clone();
        std::thread::spawn(move || {
            while let Ok((s, _)) = l.accept() {
                let n = n.clone();
                std::thread::spawn(move || {
                    let mut w = s.try_clone().unwrap();
                    for line in BufReader::new(s).lines().map_while(Result::ok) {
                        let q: Value = serde_json::from_str(&line).unwrap();
                        let answer = if q["method"] == method::STATUS {
                            n.fetch_add(1, Ordering::SeqCst);
                            status_json()
                        } else {
                            json!([])
                        };
                        let a = json!({"jsonrpc": "2.0", "id": q["id"], "result": answer});
                        writeln!(w, "{a}").unwrap();
                    }
                });
            }
        });
        let pane = |shared: Shared| {
            let (_, rx) = mpsc::channel();
            let shared = Arc::new(Mutex::new(shared));
            let mut w = Worker::new(shared, rx, Arc::default(), Arc::default());
            w.client = Some(Client::connect(&sock).unwrap());
            // No git for this: a folder that isn't there.
            w.selected = Some("crew:none".into());
            w
        };
        let mut one = pane(Shared::default());
        let shared = one.shared.lock().unwrap();
        let (bell, all) = (shared.bell.clone(), shared.asked.clone());
        drop(shared);
        let mut two = pane(Shared {
            bell: bell.clone(),
            asked: all.clone(),
            ..Shared::default()
        });
        let mut rings = || {
            one.update();
            two.acted = false;
            two.update();
            bell.1.try_recv().is_ok()
        };
        assert!(rings(), "the first answer");
        for _ in 0..3 {
            let before = asked.load(Ordering::SeqCst);
            // A second goes by.
            all.lock().unwrap().at = None;
            assert!(!rings());
            assert_eq!(asked.load(Ordering::SeqCst), before + 1);
        }
    }

    #[test]
    fn offline_model() {
        let m = build_model(
            None,
            None,
            &mut Reading::default(),
            "",
            &[],
            &BTreeMap::new(),
            Some("down".into()),
        );
        assert_eq!(m.offline.as_deref(), Some("down"));
        assert_eq!(m.trouble.as_deref(), Some("down"));
        assert!(m.status.down);
        assert!(m.boxes.is_empty());
    }
}
