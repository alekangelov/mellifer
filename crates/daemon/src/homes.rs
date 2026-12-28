//! The always-on home: a box of the user's on which Mellifer goes on while
//! this computer is off (docs/BOXES.md).
//!
//! A whole service runs there with a database of its own. Nothing is copied
//! back and forth: this side keeps one ssh to it (`wire`), offers a window of
//! it a socket of its own (`relay`), and asks now and then how it is, for the
//! one line the user's own window shows. `setup` brings the service there,
//! `there` is what runs on the box.

pub mod relay;
pub mod setup;
pub mod there;
pub mod wire;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use mellifer_core::attention::{DEFAULT_DAYS, Group, attention, with_chats};
use mellifer_core::ends::How;
use mellifer_core::remote::{printable, validate_box_name};
use mellifer_core::{GoalStatus, Id};
use mellifer_protocol::homes::{
    FILE, HomeFile, HomeNews, HomeParams, HomeState, HomeView, PlaceParams, folder, method as homes,
};
use mellifer_protocol::{APP_ERROR, AwayView, RpcError, StatusInfo, method};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};

use crate::api::{self, R, params};
use crate::{Daemon, Error, Result, server};
use there::Hello;
use wire::{Trouble, Wire};

/// The service's data folder on the box, below the user's own.
const FOLDER: &str = ".mellifer/home";
const LOOK_EVERY: Duration = Duration::from_secs(10);
/// How long a call waits for the connection to come up.
const PATIENCE: Duration = Duration::from_secs(8);
const LONGEST_REST: Duration = Duration::from_secs(60);
const MOST_NEWS: usize = 20;

#[derive(Default)]
pub struct Homes(Mutex<BTreeMap<String, Arc<One>>>);

struct State {
    file: HomeFile,
    view: HomeView,
}

pub struct One {
    pub(crate) name: String,
    dir: PathBuf,
    now: Mutex<State>,
    wire: watch::Sender<Option<Arc<Wire>>>,
    /// Try again now.
    poke: Notify,
    gone: AtomicBool,
    setting_up: AtomicBool,
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn bad(e: impl Into<String>) -> Error {
    Error::Invalid(e.into())
}

fn find(d: &Daemon, name: &str) -> Option<Arc<One>> {
    lock(&d.inner.homes.0).get(name).cloned()
}

/// A home isn't taken off the list of boxes, or nobody could end it.
pub(crate) fn is_home(d: &Daemon, name: &str) -> bool {
    find(d, name).is_some()
}

pub(crate) fn views(d: &Daemon) -> Vec<HomeView> {
    let all = lock(&d.inner.homes.0);
    all.values().map(|o| lock(&o.now).view.clone()).collect()
}

impl One {
    fn new(d: &Daemon, file: HomeFile) -> Arc<One> {
        let dir = folder(&d.inner.cfg.home, &file.box_name);
        Arc::new(One {
            name: file.box_name.clone(),
            now: Mutex::new(State {
                view: HomeView {
                    box_name: file.box_name.clone(),
                    folder: dir.clone(),
                    lasting: file.lasting.clone(),
                    ..Default::default()
                },
                file,
            }),
            dir,
            wire: watch::channel(None).0,
            poke: Notify::new(),
            gone: AtomicBool::new(false),
            setting_up: AtomicBool::new(false),
            tasks: Mutex::default(),
        })
    }

    pub(crate) fn is_gone(&self) -> bool {
        self.gone.load(Ordering::SeqCst)
    }

    fn tell(&self, state: HomeState, note: Option<String>) {
        let mut now = lock(&self.now);
        (now.view.state, now.view.note) = (state, note);
    }

    fn save(&self, change: impl FnOnce(&mut HomeFile)) -> std::io::Result<()> {
        let mut now = lock(&self.now);
        change(&mut now.file);
        let text = serde_json::to_vec_pretty(&now.file)?;
        let new = self.dir.join("home.json.new");
        std::fs::write(&new, text)?;
        std::fs::rename(new, self.dir.join(FILE))
    }

    fn heard(&self, hello: &Hello) {
        let lasting = hello.lasting.as_deref().map(|t| printable(t, 300));
        {
            let v = &mut lock(&self.now).view;
            v.lasting = lasting.clone();
            v.old = setup::is_old(hello);
        }
        let saved = self.save(|f| (f.set_up, f.lasting) = (true, lasting));
        if let Err(e) = saved {
            eprintln!("melliferd: {}: {e}", self.dir.display());
        }
    }

    /// Ask the service there; what it says comes back clean.
    async fn call(
        &self,
        m: &str,
        p: Value,
        most: Duration,
    ) -> std::result::Result<Value, RpcError> {
        let mut now = self.wire.subscribe();
        let up = |w: &Option<Arc<Wire>>| w.as_ref().is_some_and(|w| !w.is_over());
        if !up(&now.borrow()) {
            self.poke.notify_one();
            let _ = tokio::time::timeout(PATIENCE, now.wait_for(up)).await;
        }
        let wire = now.borrow().clone().filter(|w| !w.is_over());
        let Some(wire) = wire else {
            let v = lock(&self.now).view.clone();
            let why = v.note.unwrap_or_else(|| "it doesn't answer".into());
            let what = match v.state {
                HomeState::Down | HomeState::Failed => "Mellifer doesn’t run on",
                HomeState::SettingUp => "Mellifer is being set up on",
                _ => "No connection to",
            };
            return Err(RpcError::new(
                APP_ERROR,
                format!("{what} {}: {why}", self.name),
            ));
        };
        let r = wire.call(m, p, most).await;
        r.map(|mut v| {
            relay::clean(&mut v);
            v
        })
        .map_err(|e| RpcError::new(e.code, printable(&e.message, 600)))
    }
}

// ---- keeping the connection ----

/// Open the homes there are, when the service starts.
pub(crate) fn start(d: &Daemon) {
    let all = std::fs::read_dir(d.inner.cfg.home.join("homes"));
    for e in all.into_iter().flatten().flatten() {
        let Some(f) = HomeFile::read(&e.path()) else {
            continue;
        };
        if e.file_name() != *f.box_name || validate_box_name(&f.box_name).is_err() {
            continue;
        }
        if let Err(e) = open(d, f) {
            eprintln!("melliferd: an always-on box: {e}");
        }
    }
}

pub(crate) fn stop_all(d: &Daemon) {
    for o in lock(&d.inner.homes.0).values() {
        o.end();
    }
}

impl One {
    fn end(&self) {
        self.gone.store(true, Ordering::SeqCst);
        for t in lock(&self.tasks).drain(..) {
            t.abort();
        }
        // Ends its ssh.
        self.wire.send_replace(None);
        let socket = self.dir.join("d.sock");
        // On Windows a thread waits for the next caller.
        let _ = mellifer_sys::UnixStream::connect(&socket);
        let _ = std::fs::remove_file(&socket);
    }
}

fn open(d: &Daemon, file: HomeFile) -> Result<Arc<One>> {
    let one = One::new(d, file);
    std::fs::create_dir_all(&one.dir)?;
    one.save(|_| ())?;
    let listener = server::bind(&one.dir.join("d.sock"))?;
    let to = server::To::Home(relay::Home {
        d: d.clone(),
        one: one.clone(),
    });
    let tasks = [
        tokio::spawn(server::accept_loop(to, listener)),
        tokio::spawn(keep(d.clone(), one.clone())),
    ];
    lock(&one.tasks).extend(tasks);
    lock(&d.inner.homes.0).insert(one.name.clone(), one.clone());
    Ok(one)
}

async fn keep(d: Daemon, one: Arc<One>) {
    let mut rest = Duration::from_secs(2);
    loop {
        // What is set up connects when that is done.
        let ready = !one.setting_up.load(Ordering::SeqCst) && lock(&one.now).file.set_up;
        if ready {
            match d.db(|s| s.box_named(&one.name)) {
                Err(e) => one.tell(HomeState::Failed, Some(e.to_string())),
                Ok(host) => match wire::dial(&d, &host).await {
                    Ok(w) if w.hello.up => {
                        rest = Duration::from_secs(2);
                        stay(&one, Arc::new(w)).await;
                    }
                    Ok(w) => {
                        one.heard(&w.hello);
                        let why = w.hello.why.as_deref().unwrap_or("nobody knows why");
                        one.tell(HomeState::Down, Some(printable(why, 300)));
                    }
                    Err(Trouble::Down(why)) => one.tell(HomeState::Down, Some(why)),
                    Err(Trouble::Away(why)) => one.tell(HomeState::Away, Some(why)),
                },
            }
        }
        // Not more often, however many ask: an sshd shuts out who comes again
        // and again.
        tokio::time::sleep(Duration::from_secs(2)).await;
        tokio::select! {
            _ = tokio::time::sleep(rest) => {}
            _ = one.poke.notified() => {}
        }
        rest = (rest * 2).min(LONGEST_REST);
    }
}

/// While the connection holds.
async fn stay(one: &Arc<One>, w: Arc<Wire>) {
    one.heard(&w.hello);
    one.tell(HomeState::Up, None);
    one.wire.send_replace(Some(w.clone()));
    loop {
        if !look(one).await {
            break;
        }
        tokio::select! {
            _ = w.broken() => break,
            _ = tokio::time::sleep(LOOK_EVERY) => {}
        }
    }
    one.wire.send_replace(None);
    if !one.setting_up.load(Ordering::SeqCst) {
        one.tell(HomeState::Connecting, None);
    }
}

/// How it is there. False once nobody answers.
async fn look(one: &One) -> bool {
    let most = Duration::from_secs(30);
    let seen_at = lock(&one.now).file.seen_at;
    let status = one.call(method::STATUS, json!({}), most).await;
    let status = match status {
        Ok(v) => v,
        Err(e) if e.code == there::DOWN => {
            one.tell(HomeState::Down, Some(e.message));
            return false;
        }
        Err(e) => {
            eprintln!("melliferd: home {}: {}", one.name, e.message);
            return false;
        }
    };
    let away = json!({"since": seen_at + 1});
    let away = one.call(method::AWAY, away, most).await;
    let away: AwayView = away
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    // One of another version may say things we don't know.
    let Ok(s) = serde_json::from_value::<StatusInfo>(status) else {
        return true;
    };
    let told = summary(&s, &away, mellifer_store::now());
    let mut now = lock(&one.now);
    if now.file.seen_at != seen_at {
        // The user read them just now.
        return true;
    }
    let v = &mut now.view;
    v.heard_at = Some(mellifer_store::now());
    (v.needs, v.working) = (told.needs, told.working);
    (v.schedules, v.next_at, v.news) = (told.schedules, told.next_at, told.news);
    true
}

fn summary(s: &StatusInfo, away: &AwayView, now: i64) -> HomeView {
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let chat = |id: Id| {
        let mut all = s.projects.iter();
        all.find_map(|p| Some((&p.project, p.sessions.iter().find(|c| c.id == id)?)))
    };
    let goals = s.status.crews.iter().flat_map(|c| &c.goals);
    let crews: BTreeMap<Id, String> = s
        .status
        .crews
        .iter()
        .map(|c| (c.crew.id, c.crew.name.clone()))
        .collect();
    let items = attention(
        goals.clone().map(|g| &g.goal),
        goals.flat_map(|g| &g.runs),
        &crews,
        now,
        DEFAULT_DAYS,
    );
    let items = with_chats(items, &s.unread, chat, now);
    let asks = s.questions.iter().filter(|q| q.session > 0);
    let blocked = items.iter().filter(|i| i.kind.group() == Group::Blocked);
    let schedules = s
        .library
        .schedules
        .iter()
        .filter(|s| !s.paused && s.next_at.is_some());
    let mut news: Vec<HomeNews> = away
        .chats
        .iter()
        .filter(|e| e.how != How::Stopped)
        .map(|e| HomeNews {
            at: e.at,
            how: e.how,
            title: chat(e.session_id)
                .map(|(_, c)| c.title.clone())
                .unwrap_or_default(),
            text: printable(&e.text, 300),
        })
        .chain(away.goals.iter().map(|g| HomeNews {
            at: g.goal.updated_at,
            how: match g.goal.status {
                GoalStatus::Done => How::Done,
                GoalStatus::Failed => How::Failed,
                _ => How::Asks,
            },
            title: printable(&g.goal.text, 120),
            text: printable(g.goal.note.as_deref().unwrap_or(""), 300),
        }))
        .collect();
    news.sort_by_key(|n| std::cmp::Reverse(n.at));
    news.truncate(MOST_NEWS);
    HomeView {
        needs: count(asks.count() + blocked.count()),
        working: s.status.running
            + count(
                s.chats_now
                    .values()
                    .filter(|n| n.resumes_at.is_none())
                    .count(),
            ),
        schedules: count(schedules.clone().count()),
        next_at: schedules.filter_map(|s| s.next_at).min(),
        news,
        ..Default::default()
    }
}

// ---- calls ----

pub(crate) async fn handle(d: &Daemon, m: &str, p: Value) -> R {
    match m {
        homes::LIST => api::ok(views(d)),
        homes::SET_UP => {
            let p: HomeParams = params(p)?;
            set_up(d, &p.box_name)?;
            api::ok(views(d))
        }
        homes::REMOVE => {
            let p: HomeParams = params(p)?;
            remove(d, &p.box_name, p.anyway).await?;
            api::ok(views(d))
        }
        homes::SEEN => {
            let p: HomeParams = params(p)?;
            let one = named(d, &p.box_name)?;
            one.save(|f| f.seen_at = mellifer_store::now())
                .map_err(Error::from)?;
            lock(&one.now).view.news.clear();
            api::ok(views(d))
        }
        homes::PLACE if d.inner.always_on => {
            let p: PlaceParams = params(p)?;
            let at = d.db(|s| match p.project_id {
                ..0 => s.workplace(-p.project_id),
                n => s.project(n),
            })?;
            api::ok(at.path)
        }
        _ => Err(RpcError::new(
            mellifer_protocol::METHOD_NOT_FOUND,
            format!("unknown method {m:?}"),
        )),
    }
}

fn named(d: &Daemon, name: &str) -> Result<Arc<One>> {
    find(d, name).ok_or_else(|| bad(format!("{name} is no always-on home")))
}

/// Set the box up, or bring the newer service there. It goes on by itself.
fn set_up(d: &Daemon, name: &str) -> Result<()> {
    let host = d.db(|s| s.box_named(name))?;
    let one = match find(d, name) {
        Some(o) => o,
        None => open(
            d,
            HomeFile {
                box_name: host.name.clone(),
                seen_at: mellifer_store::now(),
                ..Default::default()
            },
        )?,
    };
    if one.setting_up.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    one.tell(HomeState::SettingUp, None);
    let d = d.clone();
    let o = one.clone();
    let task = tokio::spawn(async move {
        let tell = |t: &str| o.tell(HomeState::SettingUp, Some(t.into()));
        let r = setup::run(&d, &host, tell).await;
        match r {
            Ok(hello) => {
                o.heard(&hello);
                o.tell(HomeState::Connecting, None);
            }
            Err(e) => {
                eprintln!("melliferd: setting up {} failed: {e}", host.name);
                o.tell(HomeState::Failed, Some(printable(&e, 300)));
            }
        }
        o.setting_up.store(false, Ordering::SeqCst);
        // The connection to the one before is no use, if there was one.
        if o.wire.borrow().as_ref().is_some_and(|w| w.is_over()) {
            o.wire.send_replace(None);
        }
        if lock(&o.now).view.state == HomeState::Connecting {
            o.poke.notify_one();
        }
    });
    lock(&one.tasks).push(task);
    Ok(())
}

async fn remove(d: &Daemon, name: &str, anyway: bool) -> Result<()> {
    let one = named(d, name)?;
    if one.setting_up.load(Ordering::SeqCst) {
        return Err(bad("It is being set up right now."));
    }
    let host = d.db(|s| s.box_named(name))?;
    if let Err(e) = setup::remove(d, &host).await
        && !anyway
    {
        return Err(bad(format!(
            "Mellifer on {name} couldn’t be ended: {}",
            printable(&e, 300)
        )));
    }
    lock(&d.inner.homes.0).remove(name);
    one.end();
    // What a window of it kept: tabs, drafts. The work is on the box.
    if let Err(e) = std::fs::remove_dir_all(&one.dir) {
        eprintln!("melliferd: {}: {e}", one.dir.display());
        let _ = std::fs::remove_file(one.dir.join(FILE));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_for_what_happens_there() {
        let v = json!({
            "version": "1", "pid": 1, "hostname": "h", "running": 1, "queued": 0,
            "needs_you": 0, "today_usd": 0.0, "keeping_awake": false, "crews": [],
            "projects": [{"id": 1, "name": "shop", "path": "/shop", "sessions": [
                {"id": 7, "project_id": 1, "kind": "claude", "title": "Nightly check",
                 "state": "idle", "created_at": 1, "updated_at": 1}]}],
            "unread": [{"id": 1, "session_id": 7, "at": 90, "how": "asks", "text": "Which one?"}],
        });
        let s: StatusInfo = serde_json::from_value(v).unwrap();
        let away: AwayView = serde_json::from_value(json!({"chats": [
            {"id": 1, "session_id": 7, "at": 90, "how": "asks", "text": "Which one?"},
            {"id": 2, "session_id": 7, "at": 95, "how": "stopped", "text": ""},
            {"id": 3, "session_id": 7, "at": 99, "how": "done", "text": "All fine."}]}))
        .unwrap();
        let h = summary(&s, &away, 100);
        assert_eq!((h.needs, h.working), (1, 1));
        let news: Vec<_> = h.news.iter().map(|n| (n.at, &*n.title, &*n.text)).collect();
        assert_eq!(
            news,
            [
                (99, "Nightly check", "All fine."),
                (90, "Nightly check", "Which one?")
            ]
        );
    }
}
