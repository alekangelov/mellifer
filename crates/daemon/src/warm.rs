//! Agents that stay ready between two messages of a chat, so that the next
//! answer doesn't wait for a new process. At most a few, for a while, only on
//! this computer, and none when memory is short. Each is used again only for
//! exactly what it was started with; everything else ends it first, so that
//! its session is written before another process goes on with it.
//!
//! One that left something running (`left.rs`) stays for that: on a box too,
//! without counting, however old and big it gets.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mellifer_core::{Id, Project, SessionKind};
use mellifer_runner_claude as claude;
use mellifer_runner_codex as codex;
use mellifer_sys::memory;
use sha2::{Digest, Sha256};

use crate::{Daemon, Stopper, chats, gate, history, left};

/// How many stay.
const MOST: usize = 3;
/// How long one stays after its last answer.
const IDLE: Duration = Duration::from_secs(15 * 60);
/// And how long while its chat is on the screen.
const WATCHED: Duration = Duration::from_secs(2 * 3600);
/// The app asks for the chat on screen much more often than this.
const LOOKS: Duration = Duration::from_secs(60);
/// One that holds more than this is started anew for the next message.
const MOST_MEMORY: u64 = 1536 << 20;
/// With less than this free, or less than a tenth, none stays.
const LEAST_FREE: u64 = 1 << 30;
const EVERY: Duration = Duration::from_secs(10);
/// The same for one with something running, whose chat says so.
const OFTEN: Duration = Duration::from_secs(1);
/// One on a box stays this long after what it had running ended: it may have
/// something to say about that.
const AFTER: Duration = Duration::from_secs(20);
/// How long one may take to end by itself, and then after Ctrl-C.
const PATIENCE: Duration = Duration::from_secs(10);

pub(crate) enum Agent {
    Claude(Box<claude::Run>),
    Codex(Box<codex::Run>),
}

impl Agent {
    fn pid(&self) -> u32 {
        match self {
            Self::Claude(r) => r.pid(),
            Self::Codex(r) => r.pid(),
        }
    }

    async fn quiet(&mut self) -> bool {
        match self {
            Self::Claude(r) => r.quiet().await,
            Self::Codex(r) => r.quiet().await,
        }
    }

    fn left(&self) -> Vec<String> {
        match self {
            Self::Claude(r) => r.left(),
            Self::Codex(r) => r.left(),
        }
    }

    /// It does something nobody asked for.
    fn speaks(&self) -> bool {
        match self {
            Self::Claude(r) => r.speaks(),
            Self::Codex(_) => false,
        }
    }

    fn kind(&self) -> SessionKind {
        match self {
            Self::Claude(_) => SessionKind::Claude,
            Self::Codex(_) => SessionKind::Codex,
        }
    }

    /// Close its stdin and wait until it is gone.
    async fn end(self) {
        let pid = self.pid();
        // With a command in the background it wouldn't end by itself.
        let now = !self.left().is_empty();
        let (stopper, wait): (Stopper, std::pin::Pin<Box<dyn Future<Output = ()> + Send>>) =
            match self {
                Self::Claude(r) => (
                    Stopper::Claude(r.stopper()),
                    Box::pin(async move { drop(r.wait().await) }),
                ),
                Self::Codex(r) => (
                    Stopper::Codex(r.stopper()),
                    Box::pin(async move { drop(r.wait().await) }),
                ),
            };
        let mut wait = wait;
        if now || tokio::time::timeout(PATIENCE, &mut wait).await.is_err() {
            stopper.stop();
            if tokio::time::timeout(PATIENCE, &mut wait).await.is_err() {
                // It did nothing and hears nothing.
                mellifer_sys::end_group(pid);
                let _ = tokio::time::timeout(PATIENCE, &mut wait).await;
            }
        }
        // Whatever it left behind.
        match stopper {
            Stopper::Claude(s) => drop(s.stop_group()),
            Stopper::Codex(s) => drop(s.stop_group()),
            Stopper::Acp(_) => {}
        }
    }
}

pub(crate) struct Ready {
    pub agent: Agent,
    /// What it was started with.
    key: String,
    /// The folders it may read besides its own.
    pub folders: Vec<String>,
    pub start: Start,
    since: Instant,
    /// Where it runs, when that isn't this computer.
    box_name: Option<String>,
    /// It had something running after its last answer. What it does without a
    /// message is about that, then.
    side: bool,
    /// What it has running.
    left: Vec<String>,
}

impl Ready {
    pub(crate) fn new(
        agent: Agent,
        key: String,
        folders: Vec<String>,
        start: Start,
        box_name: Option<String>,
    ) -> Self {
        let left = agent.left();
        Self {
            agent,
            key,
            folders,
            start,
            since: Instant::now(),
            box_name,
            side: !left.is_empty(),
            left,
        }
    }

    /// What it was started with, but for its session.
    pub(crate) fn with(&self) -> &str {
        self.key.split_once(' ').map_or("", |(_, with)| with)
    }

    /// Look again what it has running.
    fn look(&mut self, d: &Daemon, id: Id) {
        let left = self.agent.left();
        if left != self.left {
            if left.is_empty() {
                self.since = Instant::now();
            }
            self.left = left;
            left::set(d, id, &self.left, self.box_name.as_deref());
        }
    }
}

/// An agent of chat `id` ends. Nobody else begins in its session until this
/// is dropped.
pub(crate) struct Leaving(Daemon, Id);

impl Leaving {
    pub(crate) fn new(d: &Daemon, id: Id) -> Leaving {
        *d.inner.warm.leaving().entry(id).or_default() += 1;
        Leaving(d.clone(), id)
    }
}

impl Drop for Leaving {
    fn drop(&mut self) {
        let mut all = self.0.inner.warm.leaving();
        let n = all.get(&self.1).copied().unwrap_or(0);
        match n {
            0 | 1 => drop(all.remove(&self.1)),
            n => drop(all.insert(self.1, n - 1)),
        }
    }
}

pub(crate) struct Warm {
    /// Held while one is looked at, so that nobody starts a second one for
    /// the same session meanwhile.
    ready: tokio::sync::Mutex<HashMap<Id, Ready>>,
    /// When a chat was last on somebody's screen.
    looked: Mutex<HashMap<Id, Instant>>,
    most: AtomicUsize,
    idle_ms: AtomicU32,
    /// Agents that end, by chat.
    leaving: Mutex<HashMap<Id, usize>>,
    /// The user's home folder.
    home: Mutex<PathBuf>,
}

impl Default for Warm {
    fn default() -> Self {
        Self {
            ready: Default::default(),
            looked: Default::default(),
            most: AtomicUsize::new(MOST),
            idle_ms: AtomicU32::new(IDLE.as_millis() as u32),
            leaving: Default::default(),
            home: Mutex::new(mellifer_sys::user_home().unwrap_or_default()),
        }
    }
}

impl Warm {
    /// `idle` is also how long one stays whose chat is on the screen, if that
    /// is shorter than usual.
    pub(crate) fn set(&self, most: usize, idle: Duration) {
        self.most.store(most, Ordering::Relaxed);
        self.idle_ms
            .store(idle.as_millis() as u32, Ordering::Relaxed);
    }

    pub(crate) fn set_home(&self, home: PathBuf) {
        *self.home.lock().unwrap_or_else(|p| p.into_inner()) = home;
    }

    pub(crate) fn home(&self) -> PathBuf {
        let home = self.home.lock().unwrap_or_else(|p| p.into_inner());
        home.clone()
    }

    fn leaving(&self) -> MutexGuard<'_, HashMap<Id, usize>> {
        self.leaving.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn looked(&self, id: Id) {
        let mut l = self.looked.lock().unwrap_or_else(|p| p.into_inner());
        l.insert(id, Instant::now());
    }

    fn is_watched(&self, id: Id) -> bool {
        let l = self.looked.lock().unwrap_or_else(|p| p.into_inner());
        l.get(&id).is_some_and(|t| t.elapsed() < LOOKS)
    }

    fn too_old(&self, id: Id, since: Instant) -> bool {
        let idle = Duration::from_millis(self.idle_ms.load(Ordering::Relaxed).into());
        let watched = if idle < IDLE { idle } else { WATCHED };
        let most = if self.is_watched(id) { watched } else { idle };
        since.elapsed() >= most
    }
}

/// The project as it was when an agent was started in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Start {
    project: Id,
    folder: String,
    /// When what an agent reads at its start was changed last.
    files: String,
    /// What the project's files could start then. Put in by whoever starts it.
    pub stamp: gate::Stamp,
}

impl Start {
    /// `bin`: the agent's program. A new version of it is another start too.
    pub(crate) fn now(project: &Project, home: &Path, bin: &Path) -> Start {
        Start {
            project: project.id,
            folder: project.path.clone(),
            files: settings(&project.path, home, bin),
            stamp: gate::Stamp::default(),
        }
    }
}

/// Whether an agent that was started at `start` may answer another message, or
/// has to end and be started the normal way. `project` is where the chat works
/// (`acts::project_of`), so its own copy when it has one. The one place that
/// decides it, for claude and for codex, asked before an agent is kept at all
/// and before each reuse.
///
/// It is about safety, not only about being up to date: the project's files
/// must still be the ones the user allowed for it (`gate.rs`).
async fn may_go_on(d: &Daemon, project: &Project, start: &Start, bin: &Path) -> bool {
    let (d, project, start, bin) = (d.clone(), project.clone(), start.clone(), bin.to_path_buf());
    let look = move || {
        let mut now = Start::now(&project, &d.inner.warm.home(), &bin);
        now.stamp = start.stamp.clone();
        let there = project.box_name.is_some();
        now == start && (there || gate::may_stay(&d, Path::new(&project.path), &start.stamp))
    };
    tokio::task::spawn_blocking(look).await.unwrap_or(false)
}

/// When the files were changed that an agent reads when it starts.
fn settings(project: &str, home: &Path, bin: &Path) -> String {
    const HERE: [&str; 13] = [
        "CLAUDE.md",
        "CLAUDE.local.md",
        "AGENTS.md",
        "AGENTS.override.md",
        ".mcp.json",
        ".claude/CLAUDE.md",
        ".claude/settings.json",
        ".claude/settings.local.json",
        ".claude/skills",
        ".claude/agents",
        ".claude/commands",
        ".claude/rules",
        ".codex/config.toml",
    ];
    const HOME: [&str; 7] = [
        ".claude/CLAUDE.md",
        ".claude/settings.json",
        ".claude/skills",
        ".claude/agents",
        ".claude/commands",
        ".codex/AGENTS.md",
        ".codex/skills",
    ];
    let project = PathBuf::from(project);
    let bin = mellifer_sys::program::installed(bin).and_then(|r| r.ok());
    let all = HERE
        .iter()
        .map(|f| project.join(f))
        .chain(HOME.iter().map(|f| home.join(f)))
        .chain(bin);
    let when = all.map(|f| {
        let at = std::fs::metadata(&f).and_then(|m| m.modified()).ok();
        let at = at.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        format!("{:x}.", at.map_or(0, |t| t.as_nanos()))
    });
    let mut out: String = when.collect();
    // The agents write here by themselves whenever one starts, so when that was
    // says nothing. What is in them stays in no other form than this number.
    let read = |f: &str| std::fs::read(home.join(f)).unwrap_or_default();
    let plugins = read(".claude/plugins/installed_plugins.json");
    let config = read(".codex/config.toml");
    let config = without_trust(&String::from_utf8_lossy(&config));
    for part in [&plugins, config.as_bytes()] {
        let sum = Sha256::digest(part);
        out.extend(sum.iter().map(|b| format!("{b:02x}")));
    }
    out
}

/// codex's config without the folders it trusts: it adds the one it is started
/// in. A folder with anything else about it stays.
fn without_trust(config: &str) -> String {
    let mut parts: Vec<Vec<&str>> = vec![Vec::new()];
    for l in config.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if l.starts_with('[') {
            parts.push(Vec::new());
        }
        if let Some(p) = parts.last_mut() {
            p.push(l);
        }
    }
    let trust = |p: &Vec<&str>| matches!(p[..], [head, r#"trust_level = "trusted""#] if head.starts_with("[projects."));
    parts.retain(|p| !trust(p));
    parts.concat().join("\n")
}

/// The agent that is ready for chat `id`, if it was started like `want` and
/// may read its folders. One that wasn't is gone when this returns.
pub(crate) async fn take(d: &Daemon, id: Id, project: &Project, want: &Want<'_>) -> Option<Ready> {
    gone(d, id).await;
    let mut r = {
        let mut all = d.inner.warm.ready.lock().await;
        all.remove(&id)?
    };
    let here = r.box_name == project.box_name;
    let why = if r.key != want.key || !here {
        "how this chat works was changed"
    } else if !want.folders.iter().all(|f| r.folders.contains(f)) {
        "it has to read another folder now"
    } else if !may_go_on(d, project, &r.start, want.bin).await {
        "what it reads when it starts was changed"
    } else {
        ""
    };
    // A codex that is told of its earlier messages again has no way to say
    // which came after which.
    let again = r.box_name.is_none() || matches!(r.agent, Agent::Claude(_));
    let old = r.left.is_empty() && d.inner.warm.too_old(id, r.since);
    if why.is_empty() && again && !old && (r.agent.quiet().await || (r.side && r.agent.speaks())) {
        return Some(r);
    }
    let name = left::name(r.agent.kind());
    let why = match why {
        "" => format!("{name} had to start anew for your message."),
        why => format!("{name} had to start anew for your message: {why}."),
    };
    left::ended(d, id, &why);
    leave(d, id, r.agent);
    gone(d, id).await;
    None
}

/// What the next message needs.
pub(crate) struct Want<'a> {
    pub key: String,
    pub folders: &'a [String],
    pub bin: &'a Path,
}

/// Keep `r`, whose agent just ended its answer, for the next message.
pub(crate) async fn keep(d: &Daemon, id: Id, project: &Project, r: Ready, bin: &Path) {
    left::set(d, id, &r.left, r.box_name.as_deref());
    let there = r.box_name.is_some();
    if there {
        left::rests(d, id, true);
    }
    if *d.shutdown_requested().borrow() {
        return end_with_us(d, id, r);
    }
    if r.left.is_empty() {
        let most = d.inner.warm.most.load(Ordering::Relaxed);
        // The agent itself may have changed what the next one has to read.
        if there || most == 0 || !has_room() || !may_go_on(d, project, &r.start, bin).await {
            return leave(d, id, r.agent);
        }
    } else if !there {
        let claude = matches!(r.agent, Agent::Claude(_));
        if claude && gate::is_open(d, Path::new(&project.path)).await {
            let why = "Claude had to end with its answer: hooks are switched off or their settings \
                       can't be read, and without them this project could give it new commands \
                       while it waits.";
            left::ended(d, id, why);
            return leave(d, id, r.agent);
        }
        left::stays(d, id, r.agent.pid());
    }
    let mut over = Vec::new();
    {
        let mut all = d.inner.warm.ready.lock().await;
        all.insert(id, r);
        let idle = |all: &HashMap<Id, Ready>| {
            let idle = all.iter().filter(|(_, r)| r.left.is_empty());
            let idle: Vec<(Instant, Id)> = idle.map(|(id, r)| (r.since, *id)).collect();
            (idle.len(), idle.into_iter().min())
        };
        while let (n, Some((_, oldest))) = idle(&all)
            && n > d.inner.warm.most.load(Ordering::Relaxed)
        {
            over.extend(all.remove(&oldest).map(|r| (oldest, r)));
        }
    }
    for (id, r) in over {
        leave(d, id, r.agent);
    }
}

fn has_room() -> bool {
    memory::memory().is_none_or(|m| m.free >= LEAST_FREE.max(m.total / 10))
}

/// End `agent`, whose answer is over. Nobody waits for it but the chat's next
/// message ([`gone`]).
pub(crate) fn leave(d: &Daemon, id: Id, agent: Agent) {
    let leaving = Leaving::new(d, id);
    let d = d.clone();
    tokio::spawn(async move {
        agent.end().await;
        left::forget(&d, id);
        drop(leaving);
        // What it still wrote into its session is its own.
        if !chats::live(&d).contains_key(&id) {
            history::after_turn(&d, id);
        }
    });
}

/// Wait until every agent of chat `id` is gone that was told to end.
pub(crate) async fn gone(d: &Daemon, id: Id) {
    while d.inner.warm.leaving().contains_key(&id) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// End the one of chat `id` and wait until it is gone: its folder may be
/// moved or deleted after that.
pub(crate) async fn end_of(d: &Daemon, id: Id) {
    let r = d.inner.warm.ready.lock().await.remove(&id);
    if let Some(r) = r {
        let name = left::name(r.agent.kind());
        left::ended(d, id, &format!("{name} had to end here."));
        leave(d, id, r.agent);
    }
    gone(d, id).await;
}

/// The same without waiting.
pub(crate) fn forget(d: &Daemon, id: Id) {
    let d = d.clone();
    tokio::spawn(async move { end_of(&d, id).await });
}

/// The user stops what chat `id` has running.
pub(crate) fn stop_left(d: &Daemon, id: Id) {
    if left::of(d, id).is_empty() {
        return;
    }
    let d = d.clone();
    tokio::spawn(async move {
        let r = d.inner.warm.ready.lock().await.remove(&id);
        if let Some(r) = r {
            left::set(&d, id, &[], None);
            leave(&d, id, r.agent);
        }
    });
}

/// Whether one is ready for chat `id`, or was a moment ago.
pub(crate) async fn is_ready(d: &Daemon, id: Id) -> bool {
    let ready = d.inner.warm.ready.lock().await.contains_key(&id);
    ready || d.inner.warm.leaving().contains_key(&id)
}

/// How many are ready now, for tests and for the status.
pub(crate) async fn count(d: &Daemon) -> usize {
    d.inner.warm.ready.lock().await.len()
}

/// The service ends. One on a box goes on there, and the next service finds
/// it.
fn end_with_us(d: &Daemon, id: Id, r: Ready) {
    if r.box_name.is_some() {
        return;
    }
    let name = left::name(r.agent.kind());
    left::ended(d, id, &format!("{name} ended with Mellifer."));
    leave(d, id, r.agent);
}

/// The service ends: all of them end by themselves, so that what they cost
/// and said is written.
pub(crate) async fn end_all(d: &Daemon, at_most: Duration) {
    let all: Vec<(Id, Ready)> = {
        let mut all = d.inner.warm.ready.lock().await;
        all.drain().collect()
    };
    for (id, r) in all {
        end_with_us(d, id, r);
    }
    let until = Instant::now() + at_most;
    while !d.inner.warm.leaving().is_empty() && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// End the ones that nobody uses any more, that fell over, or that take
/// memory somebody else needs. `running`: only look at those with something
/// running, and hear what they say.
pub(crate) async fn look(d: &Daemon, running: bool) {
    let mut over = Vec::new();
    {
        let mut all = d.inner.warm.ready.lock().await;
        let ids = all.iter().filter(|(_, r)| r.side || !running);
        let ids: Vec<Id> = ids.map(|(id, _)| *id).collect();
        if ids.is_empty() {
            return;
        }
        let pids: Vec<u32> = ids.iter().map(|id| all[id].agent.pid()).collect();
        let (room, held) = match running {
            true => (true, Vec::new()),
            false => {
                let held =
                    tokio::task::spawn_blocking(move || (has_room(), memory::held_by(&pids)));
                held.await.unwrap_or((true, Vec::new()))
            }
        };
        for (n, id) in ids.into_iter().enumerate() {
            let Some(mut r) = all.remove(&id) else {
                continue;
            };
            let quiet = r.agent.quiet().await;
            let before = r.left.is_empty();
            r.look(d, id);
            if r.side && r.agent.speaks() {
                // It goes on by itself: the chat hears it like any answer.
                if let Err(r) = chats::goes_on(d, id, r) {
                    // A message is on its way, and takes it.
                    all.insert(id, *r);
                }
                continue;
            }
            let ends = match r.left.is_empty() {
                false => !quiet,
                true => {
                    let big = held.get(n).is_some_and(|b| *b > MOST_MEMORY);
                    let old = match r.box_name {
                        Some(_) => r.since.elapsed() > AFTER,
                        None => d.inner.warm.too_old(id, r.since),
                    };
                    !room || big || old || !quiet
                }
            };
            if !ends {
                if !before && r.left.is_empty() && r.box_name.is_none() {
                    left::forget(d, id);
                }
                all.insert(id, r);
                continue;
            }
            let name = left::name(r.agent.kind());
            left::ended(d, id, &format!("{name} ended, and that with it."));
            over.push((id, r));
        }
    }
    for (id, r) in over {
        leave(d, id, r.agent);
    }
}

pub(crate) async fn watch(d: Daemon) {
    let mut last = Instant::now();
    loop {
        tokio::time::sleep(OFTEN).await;
        let all = last.elapsed() >= EVERY;
        if all {
            last = Instant::now();
        }
        look(&d, !all).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_codex_trusts_changes_nothing() {
        let was = "model = \"x\"\n\n[projects.'c:\\a']\ntrust_level = \"trusted\"\n[tui]\na = 1\n";
        let now = format!("{was}\n[projects.'c:\\b']\ntrust_level = \"trusted\"\n");
        assert_eq!(without_trust(was), "model = \"x\"\n[tui]\na = 1");
        assert_eq!(without_trust(was), without_trust(&now));
        for more in [
            "[projects.'c:\\b']\ntrust_level = \"untrusted\"",
            "[projects.'c:\\b']\ntrust_level = \"trusted\"\nmodel = \"y\"",
            "[mcp_servers.x]\ncommand = \"y\"",
            "[projects.'c:\\b']",
        ] {
            assert_ne!(without_trust(was), without_trust(&format!("{was}{more}")));
        }
    }

    #[tokio::test]
    async fn an_agent_goes_on_only_where_nothing_changed() {
        let (t, d) = crate::exec::tests::daemon();
        let folder = t.path().join("web");
        let dir = folder.join(".claude");
        std::fs::create_dir_all(&dir).unwrap();
        let p = Project {
            id: 1,
            name: "web".into(),
            path: folder.to_string_lossy().into_owned(),
            box_name: None,
        };
        let home = t.path().join("me");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        d.inner.warm.set_home(home.clone());
        let bin = Path::new("no-such-agent");
        // As after a start with everything allowed.
        let start = || {
            let mut s = Start::now(&p, &home, bin);
            s.stamp = gate::tests::allow(&d, &folder);
            s
        };
        let now = start();
        assert!(may_go_on(&d, &p, &now, bin).await);
        let mut other = p.clone();
        other.id = 2;
        assert!(!may_go_on(&d, &other, &now, bin).await);

        for f in ["settings.json", "settings.local.json"] {
            let before = start();
            std::fs::write(dir.join(f), r#"{"hooks": {}}"#).unwrap();
            assert!(!may_go_on(&d, &p, &before, bin).await, "{f} is new");
            // Allowed since, but not what this one was started with.
            let now = start();
            assert!(!may_go_on(&d, &p, &before, bin).await, "{f} is new");
            assert!(may_go_on(&d, &p, &now, bin).await);
            for off in [
                r#"{"disableAllHooks": true}"#,
                r#"{"disable\u0041llHooks": true}"#,
                r#"{"disableAllHooks": "yes"}"#,
                "{ no json",
            ] {
                std::fs::write(dir.join(f), off).unwrap();
                assert!(!may_go_on(&d, &p, &start(), bin).await, "{off}");
            }
            std::fs::write(dir.join(f), r#"{"disableAllHooks": false}"#).unwrap();
            assert!(may_go_on(&d, &p, &start(), bin).await);
        }
        // The user's own count too.
        let own = home.join(".claude/settings.json");
        std::fs::write(&own, r#"{"disableAllHooks": true}"#).unwrap();
        assert!(!may_go_on(&d, &p, &start(), bin).await);
        std::fs::write(&own, "{}").unwrap();
        // A yes that was taken back.
        let now = start();
        assert!(may_go_on(&d, &p, &now, bin).await);
        assert!(gate::forget(&d, &folder).unwrap());
        assert!(!may_go_on(&d, &p, &now, bin).await);
    }
}
