//! Coming back to Mellifer: which chats are unread, what happened while the
//! user was away, and telling them of it when they are in another window.
//!
//! The service knows how each answer ended and which end was seen; this file
//! knows whether the user is here. What it has to remember itself (when they
//! were last here, a panel they haven't dismissed) is in `app-away.json`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Pixels, Point, StatefulInteractiveElement, Styled, Window, div,
    linear_color_stop, linear_gradient, prelude::FluentBuilder,
};
use mellifer_core::attention::{
    self, DEFAULT_DAYS, Group, Item, Kind, attention, clean_line, plain_https_url, with_chats,
};
use mellifer_core::ends::How;
use mellifer_core::{GoalStatus, Id, usd};
use mellifer_protocol::{AwayView, method};
use mellifer_sys::desktop;
use mellifer_ui::{Dot, ca, color::*, display, dot, icon, motion, px, rd, text};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::launcher::hex_of;
use crate::live::Command;
use crate::model::{Model, Reply};
use crate::pages::Page;
use crate::panes::TAB_CHAT;
use crate::view::MainView;

const FILE: &str = "app-away.json";
const TICK: Duration = Duration::from_millis(400);
/// Without a key or the mouse for this long, nobody is looking.
const STILL: Duration = Duration::from_secs(180);
/// Being gone for this many seconds is being away.
const AWAY: i64 = 15 * 60;
/// Rows on the panel; the inbox has the rest.
const ROWS: usize = 7;
/// More news than this at once is one notification.
const AT_ONCE: usize = 3;

const T_AWAY: &str = "away:card";
const T_SEEN: &str = "away:seen:";

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// `40 s`, `5 min`, `3 h 20 min`, `2 days`.
pub fn span(secs: i64) -> String {
    let secs = secs.max(0);
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs / 60),
        3600..86_400 => match secs % 3600 / 60 {
            0 => format!("{} h", secs / 3600),
            m => format!("{} h {m} min", secs / 3600),
        },
        86_400..172_800 => "1 day".into(),
        _ => format!("{} days", secs / 86_400),
    }
}

/// `1 file`, `3 files`.
fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

// ---------------------------------------------------------------- presence

/// What the file holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// When the user was last here, in Unix seconds. 0: never yet.
    here: i64,
    /// Away from, back at: a panel that wasn't dismissed.
    away: Option<(i64, i64)>,
}

impl Saved {
    /// The user is here now. True if they come back from being away.
    fn arrive(&mut self, now: i64) -> bool {
        let gone = self.here > 0 && now - self.here >= AWAY;
        if gone {
            // What they haven't dismissed stays part of it.
            let from = self.away.map_or(self.here, |a| a.0);
            self.away = Some((from, now));
        }
        self.here = now;
        gone
    }
}

// ----------------------------------------------------------- notifications

/// Shows notifications. The tests have one that only writes them down.
trait Notifier {
    fn show(&mut self, n: &Note);
    fn take_back(&mut self, key: &str);
}

/// A notification. A click on it opens `key`.
#[derive(Debug, Clone, PartialEq)]
struct Note {
    key: String,
    title: String,
    text: String,
}

/// Works in a thread of its own: the first notification takes Windows about a
/// second.
struct System(std::sync::mpsc::Sender<Do>);

enum Do {
    Show(Note),
    TakeBack(String),
}

impl System {
    fn new() -> System {
        let (to, jobs) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut registered = false;
            for job in jobs {
                let n: Note = match job {
                    Do::Show(n) => n,
                    Do::TakeBack(key) => {
                        desktop::take_back(&key);
                        continue;
                    }
                };
                if !std::mem::replace(&mut registered, true)
                    && let Err(e) = register()
                {
                    eprintln!("mellifer: notifications: {e}");
                }
                if let Err(e) = desktop::notify(&n.key, &n.title, &n.text) {
                    eprintln!("mellifer: no notification: {e}");
                }
            }
        });
        System(to)
    }
}

impl Notifier for System {
    fn show(&mut self, n: &Note) {
        // Test apps must not call the user; they say it here instead.
        if cfg!(any(debug_assertions, feature = "bench"))
            && std::env::var_os("MELLIFER_NOTIFY").is_none()
        {
            eprintln!("mellifer: would notify: {n:?}");
            return;
        }
        let _ = self.0.send(Do::Show(n.clone()));
    }

    fn take_back(&mut self, key: &str) {
        let _ = self.0.send(Do::TakeBack(key.into()));
    }
}

fn register() -> std::io::Result<()> {
    let picture = mellifer_protocol::home_dir().join("notify.png");
    if !picture.exists() {
        let rgba = include_bytes!("../assets/tray.rgba");
        image::save_buffer(&picture, rgba, 32, 32, image::ColorType::Rgba8)
            .map_err(std::io::Error::other)?;
    }
    desktop::register_notifications("Mellifer", &picture)
}

/// What the user has heard of. `None` until the first status: what waits then
/// is no news.
#[derive(Default)]
struct Told(Option<HashSet<String>>);

impl Told {
    /// What is new among `all`, the inbox with each item's own mark.
    fn news<'a>(&mut self, all: &'a [(String, Item)]) -> Vec<&'a Item> {
        // Only what still waits is kept: a goal that stops again is news.
        let now: HashSet<String> = all.iter().map(|(k, _)| k.clone()).collect();
        let Some(old) = self.0.replace(now) else {
            return Vec::new();
        };
        let new = all.iter().filter(|(k, _)| !old.contains(k));
        new.map(|(_, i)| i)
            .filter(|i| i.kind.group() != Group::Info)
            .collect()
    }
}

/// How one item is told in a notification or a list: its own words after what
/// happened.
pub fn said(i: &Item) -> String {
    // The agent's own words stay as they are.
    if matches!(i.kind, Kind::ChatAsks | Kind::ChatDone) && !i.reason.is_empty() {
        return i.reason.clone();
    }
    let mut all = i.reason.chars();
    match all.next() {
        Some(f) => f.to_uppercase().chain(all).collect(),
        None if i.kind == Kind::ChatDone => "Finished".into(),
        None => "Needs you".into(),
    }
}

fn note(i: &Item) -> Note {
    Note {
        key: item_key(i),
        title: format!("{} · {}", i.title, i.place),
        text: said(i),
    }
}

/// Notify of `news`, as one if it is a lot.
fn tell(news: &[&Item], to: &mut dyn Notifier) {
    if news.len() <= AT_ONCE {
        for i in news {
            to.show(&note(i));
        }
        return;
    }
    let names: Vec<&str> = news.iter().map(|i| i.title.as_str()).collect();
    to.show(&Note {
        key: "inbox".into(),
        title: format!("{} things are ready for you", news.len()),
        text: clean_line(&names.join(", ")),
    });
}

/// What a notification's key and a row's id are made of.
fn item_key(i: &Item) -> String {
    match i.chat_id {
        Some(id) => format!("chat:{id}"),
        None => format!("goal:{}", i.goal_id),
    }
}

// ------------------------------------------------------------------- state

pub struct State {
    /// `None` in the demo, which remembers nothing.
    file: Option<PathBuf>,
    saved: Saved,
    /// When `here` was last written.
    wrote: Option<Instant>,
    /// When the user last did something in the window, and where the mouse was.
    touched: Option<Instant>,
    mouse: Point<Pixels>,
    active: bool,
    /// Chat → the end on screen, before the service has heard of it.
    seen: HashMap<Id, Id>,
    told: Told,
    notifier: Box<dyn Notifier>,
    /// The number on the taskbar and the tray icon.
    counted: usize,
    card: Option<Card>,
    /// Rows of the panel that were opened.
    opened: HashSet<String>,
    /// "Start it again" was pressed.
    starting: Option<Instant>,
}

impl Default for State {
    fn default() -> State {
        State {
            file: None,
            saved: Saved::default(),
            wrote: None,
            touched: None,
            mouse: Point::default(),
            active: false,
            seen: HashMap::new(),
            told: Told::default(),
            notifier: Box::new(System::new()),
            counted: 0,
            card: None,
            opened: HashSet::new(),
            starting: None,
        }
    }
}

impl State {
    fn write(&mut self) {
        self.wrote = Some(Instant::now());
        if let Some(f) = &self.file
            && let Ok(t) = serde_json::to_string_pretty(&self.saved)
            && let Err(e) = std::fs::write(f, t)
        {
            eprintln!("mellifer: {}: {e}", f.display());
        }
    }

    /// Take the chats that were just looked at off a fresh `m`, and count what
    /// is left.
    pub fn settle(&mut self, m: &mut Model) {
        let (Some(live), Some(fleet)) = (&m.live, &mut m.fleet) else {
            return;
        };
        let read = |e: &mellifer_protocol::ChatEnd| {
            self.seen.get(&e.session_id).is_some_and(|s| e.id <= *s)
        };
        if fleet.unread.iter().any(read) {
            std::sync::Arc::make_mut(fleet).unread.retain(|e| !read(e));
        }
        // A chat counts once, however many questions it has.
        let asking: HashSet<Id> = fleet
            .questions
            .iter()
            // A goal that asks is paused, and counted as that.
            .filter(|q| q.goal.is_none())
            .map(|q| q.session)
            .collect();
        let left = || {
            let all = fleet.unread.iter();
            all.filter(|e| !asking.contains(&e.session_id))
        };
        let goals = live.needs_you as usize + asking.len();
        m.status.need = goals + left().filter(|e| e.how != How::Done).count();
        m.need_count = goals + left().count();
    }
}

/// Everything that needs the user, for the inbox.
pub fn items(m: &Model) -> Vec<Item> {
    let (Some(live), Some(fleet)) = (&m.live, &m.fleet) else {
        return Vec::new();
    };
    let names: BTreeMap<Id, String> = live
        .crews
        .iter()
        .map(|c| (c.crew.id, c.crew.name.clone()))
        .collect();
    let goals = || live.crews.iter().flat_map(|c| &c.goals);
    let at = now();
    let items = attention(
        goals().map(|g| &g.goal),
        goals().flat_map(|g| &g.runs),
        &names,
        at,
        DEFAULT_DAYS,
    );
    let chat = |id| {
        fleet.projects.iter().find_map(|p| {
            let s = p.sessions.iter().find(|s| s.id == id)?;
            Some((&p.project, s))
        })
    };
    let items = with_chats(items, &fleet.unread, chat, at);
    attention::with_questions(items, &fleet.questions, chat, at)
}

/// Where a click on `i` leads.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Session(String),
    Url(String),
    Review,
    /// The page with the goals, whose questions stand in their cards.
    Goals,
}

pub fn target(m: &Model, i: &Item) -> Target {
    use attention::NextStep::*;
    match &i.next {
        ReadChat { chat_id } => Target::Session(format!("chat:{chat_id}")),
        ReadLogs { run_id } => Target::Session(format!("run:{run_id}")),
        OpenPr { url } => Target::Url(url.clone()),
        ReviewBranch { .. } => Target::Review,
        AllowStart { .. } => Target::Goals,
        Resume { goal_id } | RaiseBudget { goal_id, .. } => {
            Target::Session(goal_place(m, *goal_id))
        }
    }
}

/// The session to look at for goal `id`: the run that stopped, else the crew.
fn goal_place(m: &Model, id: Id) -> String {
    let crews = m.live.iter().flat_map(|l| &l.crews);
    let found = crews
        .flat_map(|c| c.goals.iter().map(move |g| (c, g)))
        .find(|(_, g)| g.goal.id == id);
    let Some((crew, goal)) = found else {
        return String::new();
    };
    let stopped = goal
        .runs
        .iter()
        .rev()
        .find(|r| r.status == mellifer_core::RunStatus::Stopped);
    match stopped {
        Some(r) => format!("run:{}", r.id),
        None => format!("crew:{}", crew.crew.name),
    }
}

pub fn open(v: &mut MainView, t: Target, cx: &mut Context<MainView>) {
    match t {
        Target::Session(key) if !key.is_empty() => {
            v.go(Page::Session, cx);
            v.select(key, cx);
        }
        Target::Session(_) => {}
        // From the service, and in the window of a box from there.
        Target::Url(u) => crate::pages::open_web_url(&u, cx),
        Target::Review => v.go(Page::Review, cx),
        Target::Goals => v.go(Page::Goal, cx),
    }
}

// -------------------------------------------------------------------- loop

/// Start watching whether the user is here. Not for the demo.
pub fn start(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let file = mellifer_protocol::home_dir().join(FILE);
    let saved = std::fs::read_to_string(&file).ok();
    v.away.saved = saved
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    v.away.file = Some(file);
    cx.observe_keystrokes(|v, _, _, _| v.away.touched = Some(Instant::now()))
        .detach();
    if v.away.saved.away.is_some() {
        ask(v);
    }
    cx.spawn_in(window, async move |this, cx| {
        loop {
            cx.background_executor().timer(TICK).await;
            if this.update_in(cx, tick).is_err() {
                break;
            }
        }
    })
    .detach();
}

impl State {
    /// Has the user not been in this window for so long?
    pub fn gone_for(&self, long: Duration) -> bool {
        let still = |t: Instant| t.elapsed() > long;
        !self.active && self.touched.is_none_or(still)
    }
}

/// Ask the service what happened while the user was away.
fn ask(v: &mut MainView) {
    let Some((since, until)) = v.away.saved.away else {
        return;
    };
    v.backend.send(Command::Rpc {
        tag: T_AWAY.into(),
        method: method::AWAY.into(),
        params: json!({"since": since, "until": until}),
    });
}

fn tick(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let active = crate::shell::in_front(window);
    let came = active && !v.away.active;
    let mouse = window.mouse_position();
    if came || (active && mouse != v.away.mouse) {
        v.away.touched = Some(Instant::now());
    }
    v.away.mouse = mouse;
    v.away.active = active;
    let here = active && v.away.touched.is_some_and(|t| t.elapsed() < STILL);

    if here {
        let back = v.away.saved.arrive(now());
        let old = |t: Instant| t.elapsed() > Duration::from_secs(30);
        if back || v.away.wrote.is_none_or(old) {
            v.away.write();
        }
        if back {
            ask(v);
        }
    }
    take_answers(v, cx);
    if here {
        look(v, cx);
    }

    let live = v.model.live.is_some() && v.model.trouble.is_none();
    if live {
        v.away.starting = None;
        // The message is back in its box and can be sent now.
        let old = |e: &mut String| e.starts_with("Mellifer’s background service");
        if v.composer_err.take_if(old).is_some() {
            cx.notify();
        }
        let all = marked(&v.model);
        let a = &mut v.away;
        let news = a.told.news(&all);
        if !active && crate::prefs::NOTIFY.on() && desktop::NOTIFIES {
            tell(&news, a.notifier.as_mut());
        }
        let n = v.model.need_count;
        // A taskbar button is new after the window was hidden.
        if n != a.counted || (came && n > 0) {
            a.counted = n;
            crate::shell::show_count(n, window);
        }
    }
    while let Some(key) = desktop::notification_clicked() {
        crate::shell::show(window);
        if key == "inbox" {
            crate::inbox::open(v, window, cx);
        } else if key.starts_with("chat:") {
            v.close_overlay(window, cx);
            open(v, Target::Session(key), cx);
        } else if let Some(i) = items(&v.model).iter().find(|i| item_key(i) == key) {
            v.close_overlay(window, cx);
            open(v, target(&v.model, i), cx);
        }
    }
}

/// The inbox, each item with what tells it from an earlier one about the same
/// chat or goal.
fn marked(m: &Model) -> Vec<(String, Item)> {
    let unread = m.fleet.iter().flat_map(|f| &f.unread);
    let ends: HashMap<Id, Id> = unread.map(|e| (e.session_id, e.id)).collect();
    let asks = |c| {
        let q = crate::asks::of(m, c).next()?;
        Some(q.id.as_str())
    };
    items(m)
        .into_iter()
        .map(|i| {
            let end = i.chat_id.and_then(|c| ends.get(&c)).unwrap_or(&0);
            // Every question is news of its own.
            let ask = i.chat_id.and_then(asks).unwrap_or_default();
            let mark = format!("{}:{}:{end}:{ask}", item_key(&i), i.kind.as_str());
            (mark, i)
        })
        .collect()
}

/// The chats on screen have been seen.
fn look(v: &mut MainView, cx: &mut Context<MainView>) {
    if v.page != Page::Session || v.overlay_open() {
        return;
    }
    let mut found = Vec::new();
    for pane in v.panes_on_screen() {
        let of_pane = v.in_pane(pane, |v| {
            let id = v
                .model
                .selected
                .as_deref()
                .filter(|_| v.tab == TAB_CHAT && !v.opening())
                .and_then(crate::projects::session_id)?;
            let fleet = v.model.fleet.as_ref()?;
            let e = fleet.unread.iter().find(|e| e.session_id == id)?;
            Some((id, e.id))
        });
        found.extend(of_pane.flatten());
    }
    for (id, end) in found {
        mark_seen(v, id, end);
        cx.notify();
    }
}

fn mark_seen(v: &mut MainView, id: Id, end: Id) {
    v.away.seen.insert(id, end);
    v.away.opened.insert(format!("chat:{id}"));
    v.away.notifier.take_back(&format!("chat:{id}"));
    v.backend.send(Command::Rpc {
        tag: format!("{T_SEEN}{id}"),
        method: method::SESSION_SEEN.into(),
        params: json!({"id": id, "end": end}),
    });
    v.away.settle(&mut v.model);
}

/// Chat `id` counts as looked at.
pub fn see(v: &mut MainView, id: Id) {
    let unread = v.model.fleet.iter().flat_map(|f| &f.unread);
    let end = unread.filter(|e| e.session_id == id).map(|e| e.id).max();
    if let Some(end) = end {
        mark_seen(v, id, end);
    }
}

/// Every unread chat counts as looked at.
pub fn see_all(v: &mut MainView) {
    let fleet = v.model.fleet.clone();
    for e in fleet.iter().flat_map(|f| &f.unread) {
        mark_seen(v, e.session_id, e.id);
    }
}

fn take_answers(v: &mut MainView, cx: &mut Context<MainView>) {
    let done = |r: &Reply| matches!(r, Reply::Ok(_) | Reply::Err(_));
    let seen: Vec<(String, bool)> = v
        .model
        .replies
        .iter()
        .filter(|(k, r)| k.starts_with(T_SEEN) && done(r))
        .map(|(k, r)| (k.clone(), matches!(r, Reply::Err(_))))
        .collect();
    for (tag, failed) in seen {
        v.backend.clear_reply(&tag);
        v.model.replies.remove(&tag);
        // Not heard: it is unread again, and seen again if it still is.
        if failed && let Ok(id) = tag[T_SEEN.len()..].parse::<Id>() {
            v.away.seen.remove(&id);
        }
    }
    // The answer needs the names of chats, so it waits for the status.
    if v.model.fleet.is_none() || !v.model.replies.get(T_AWAY).is_some_and(done) {
        return;
    }
    v.backend.clear_reply(T_AWAY);
    match v.model.replies.remove(T_AWAY) {
        Some(Reply::Ok(r)) => {
            let news: AwayView = serde_json::from_value(r).unwrap_or_default();
            let gone = v.away.saved.away.map_or(0, |(a, b)| b - a);
            v.away.card = card(&v.model, &news, gone);
            v.away.opened.clear();
            if v.away.card.is_none() {
                dismiss(v);
            }
            cx.notify();
        }
        // The service wasn't there yet.
        _ => ask(v),
    }
}

fn dismiss(v: &mut MainView) {
    v.away.card = None;
    v.away.saved.away = None;
    v.away.write();
}

// -------------------------------------------------------------- the panel

/// One chat or goal on the panel.
#[derive(Debug, Clone, PartialEq)]
struct News {
    key: String,
    dot: Dot,
    title: String,
    text: String,
    /// `3 files · $0.12 · on gpu`
    facts: String,
    to: Target,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    gone: i64,
    rows: Vec<News>,
    files: usize,
    cost: f64,
}

/// Waiting first, then what failed, then what is done.
fn rank(d: Dot) -> u8 {
    match d {
        Dot::Needs => 0,
        Dot::Red => 1,
        _ => 2,
    }
}

fn dot_of(h: How) -> Dot {
    match h {
        How::Asks => Dot::Needs,
        How::Failed => Dot::Red,
        How::Done | How::Stopped => Dot::Done,
    }
}

fn facts(files: usize, cost: f64, boxes: &[String]) -> String {
    let mut all = Vec::new();
    if files > 0 {
        all.push(count(files, "file"));
    }
    if cost > 0. {
        all.push(usd(cost));
    }
    if !boxes.is_empty() {
        all.push(format!("on {}", boxes.join(", ")));
    }
    all.join(" · ")
}

/// The panel for `news`; none if nothing is left of it.
fn card(m: &Model, news: &AwayView, gone: i64) -> Option<Card> {
    let projects = || m.fleet.iter().flat_map(|f| &f.projects);
    let mut rows = Vec::new();
    let mut files = HashSet::new();
    let mut cost = 0.;
    // One row for each chat, as it stood in the end.
    let mut chats: BTreeMap<Id, Vec<&mellifer_protocol::ChatEnd>> = BTreeMap::new();
    for e in &news.chats {
        chats.entry(e.session_id).or_default().push(e);
    }
    for (id, ends) in chats {
        let found = projects().find_map(|p| {
            let s = p.sessions.iter().find(|s| s.id == id)?;
            Some((&p.project, s))
        });
        // A chat that was deleted since is no news.
        let (Some((project, chat)), Some(last)) = (found, ends.last()) else {
            continue;
        };
        let own: HashSet<&String> = ends.iter().flat_map(|e| &e.files).collect();
        let own_cost: f64 = ends.iter().map(|e| e.cost_usd).sum();
        cost += own_cost;
        files.extend(own.iter().map(|f| (project.id, (*f).clone())));
        let on: Vec<String> = last.box_name.iter().map(|b| clean_line(b)).collect();
        rows.push(News {
            key: format!("chat:{id}"),
            dot: dot_of(last.how),
            title: clean_line(&chat.title),
            text: match clean_line(&last.text) {
                t if t.is_empty() && last.how == How::Failed => "It failed without a reason".into(),
                t => t,
            },
            facts: facts(own.len(), own_cost, &on),
            to: Target::Session(format!("chat:{id}")),
        });
    }
    for g in &news.goals {
        cost += g.cost_usd;
        let note = clean_line(g.goal.note.as_deref().unwrap_or_default());
        let pr = g.goal.pr_url.as_deref().and_then(plain_https_url);
        let (dot, text, to) = match g.goal.status {
            GoalStatus::Done => match pr {
                Some(u) => (
                    Dot::Done,
                    "The pull request is ready".into(),
                    Target::Url(u.into()),
                ),
                None => (Dot::Done, "Goal finished".into(), Target::Review),
            },
            GoalStatus::Failed => (Dot::Red, note, Target::Session(format!("crew:{}", g.crew))),
            _ => (
                Dot::Needs,
                format!("Paused: {note}"),
                Target::Session(goal_place(m, g.goal.id)),
            ),
        };
        rows.push(News {
            key: format!("goal:{}", g.goal.id),
            dot,
            title: clean_line(&g.goal.text),
            text,
            facts: facts(0, g.cost_usd, &g.boxes),
            to,
        });
    }
    rows.sort_by_key(|r| rank(r.dot));
    (!rows.is_empty()).then_some(Card {
        gone,
        rows,
        files: files.len(),
        cost,
    })
}

impl Card {
    /// `2 finished · 1 failed · 1 waits for you`, and what it took.
    fn sums(&self) -> (String, String) {
        let n = |d| self.rows.iter().filter(|r| r.dot == d).count();
        let mut all = Vec::new();
        match n(Dot::Needs) {
            0 => {}
            1 => all.push("1 waits for you".to_string()),
            k => all.push(format!("{k} wait for you")),
        }
        for (d, what) in [(Dot::Red, "failed"), (Dot::Done, "finished")] {
            if n(d) > 0 {
                all.push(format!("{} {what}", n(d)));
            }
        }
        let mut took = vec![span(self.gone)];
        if self.files > 0 {
            took.push(format!("{} changed", count(self.files, "file")));
        }
        if self.cost > 0. {
            took.push(usd(self.cost));
        }
        (all.join(" · "), took.join(" · "))
    }
}

/// The mark of an unread chat: a full cell of the comb, brighter if it waits.
pub fn mark(d: Dot) -> AnyElement {
    match d {
        Dot::Done => div()
            .relative()
            .size(px(10.))
            .flex_none()
            .child(hex_of(4.5, Some(SAGE), SAGE))
            .into_any_element(),
        d => dot(d),
    }
}

/// "While you were away", over the page's top right corner.
pub fn render(v: &MainView, window: &Window, cx: &mut Context<MainView>) -> Option<AnyElement> {
    let card = v.away.card.as_ref()?;
    let (sums, took) = card.sums();
    let vp = window.viewport_size();
    // One cell for each thing that happened.
    let cells = card.rows.iter().take(16).enumerate().map(|(i, r)| {
        let (fill, line) = match r.dot {
            Dot::Needs => (INK, INK),
            Dot::Red => (RED, RED),
            _ => (SAGE, SAGE),
        };
        let cell = div()
            .relative()
            .size(px(13.))
            // Every other one sits lower, as in a comb.
            .mt(px(if i % 2 == 0 { 0. } else { 10. }))
            .child(hex_of(6.5, Some(fill), line));
        motion::fade(cell, ("away-cell", i))
    });
    let head = div()
        .px(px(20.))
        .pt(px(18.))
        .pb(px(14.))
        .flex()
        .flex_col()
        .gap(px(4.))
        .rounded_t(rd(14.))
        .bg(linear_gradient(
            180.,
            linear_color_stop(ca(SAGE, 0.13), 0.),
            linear_color_stop(ca(SAGE, 0.), 1.),
        ))
        .child(
            div()
                .flex()
                .items_start()
                .child(div().flex().h(px(30.)).flex_1().children(cells))
                .child(
                    div()
                        .id("away-close")
                        .size(px(26.))
                        .mt(px(-4.))
                        .mr(px(-6.))
                        .rounded(rd(7.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(mellifer_ui::hover()))
                        .active(|s| s.bg(mellifer_ui::pressed()))
                        .tooltip(crate::view::tip("Dismiss"))
                        .child(icon("close", 13., MUTE))
                        .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
                            dismiss(v);
                            cx.notify();
                        })),
                ),
        )
        .child(
            text("While you were away", 19., INK)
                .font_family(display())
                .font_weight(FontWeight::SEMIBOLD),
        )
        .child(text(sums, 13., INK2))
        .child(text(took, 12.5, MUTE));

    let mut list = div()
        .id("away-list")
        .px(px(8.))
        .pb(px(8.))
        .flex()
        .flex_col()
        .max_h(vp.height - px(260.))
        .overflow_y_scroll();
    for (ix, r) in card.rows.iter().take(ROWS).enumerate() {
        let read = v.away.opened.contains(&r.key);
        let (key, to) = (r.key.clone(), r.to.clone());
        list = list.child(
            row(("away", ix), r.dot, read)
                .child(lines(
                    &r.title,
                    &r.text,
                    &r.facts,
                    read,
                    if r.dot == Dot::Done { 1 } else { 2 },
                ))
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    v.away.opened.insert(key.clone());
                    open(v, to.clone(), cx);
                    // Nothing is left to open.
                    let a = &v.away;
                    let read = |r: &News| a.opened.contains(&r.key);
                    if a.card.as_ref().is_some_and(|c| c.rows.iter().all(read)) {
                        dismiss(v);
                    }
                    cx.notify();
                })),
        );
    }
    let more = card.rows.len().saturating_sub(ROWS);
    if more > 0 {
        list = list.child(
            div()
                .id("away-more")
                .px(px(12.))
                .py(px(8.))
                .rounded(rd(8.))
                .cursor_pointer()
                .hover(|s| s.bg(mellifer_ui::hover()))
                .child(text(format!("{more} more in the inbox"), 13., MUTE))
                .on_click(cx.listener(|v, _: &ClickEvent, window, cx| {
                    crate::inbox::open(v, window, cx);
                })),
        );
    }
    let panel = mellifer_ui::float()
        .id("away-panel")
        .absolute()
        .right(px(12.))
        .top(px(crate::shell::TITLE_BAR_H + 40.))
        // Beside the message box in a window of the usual size.
        .w(px(326.))
        .rounded(rd(14.))
        .occlude()
        .flex()
        .flex_col()
        .child(head)
        .child(list);
    Some(motion::pop(panel, "away-in", 18.).into_any_element())
}

/// A row of the panel or the inbox, with its mark.
pub fn row(id: impl Into<gpui::ElementId>, d: Dot, read: bool) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(12.))
        .py(px(9.))
        .gap(px(12.))
        .rounded(rd(9.))
        .flex()
        .cursor_pointer()
        .hover(|s| s.bg(mellifer_ui::hover()))
        .active(|s| s.bg(mellifer_ui::pressed()))
        .child(
            div()
                .w(px(14.))
                .h(px(20.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .child(mark(if read { Dot::Paused } else { d })),
        )
}

/// `at_most`: how many lines of what it said.
pub fn lines(title: &str, said: &str, facts: &str, read: bool, at_most: usize) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            text(title.to_string(), 13.5, if read { MUTE } else { INK })
                .line_height(px(20.))
                .font_weight(FontWeight::MEDIUM)
                .truncate(),
        )
        .when(!said.is_empty(), |d| {
            d.child(
                text(said.to_string(), 13., if read { DIM } else { INK2 })
                    .line_height(px(19.))
                    .map(|d| match at_most {
                        1 => d.truncate(),
                        n => d.line_clamp(n),
                    }),
            )
        })
        .when(!facts.is_empty(), |d| {
            d.child(text(facts.to_string(), 12., DIM).line_height(px(17.)))
        })
}

// -------------------------------------------------- the window's own parts

impl MainView {
    /// How chat `key` ended, if nobody has looked at it since.
    pub(crate) fn unread(&self, key: &str) -> Option<Dot> {
        let id = key.strip_prefix("chat:")?.parse::<Id>().ok()?;
        let fleet = self.model.fleet.as_ref()?;
        if fleet.asks(id) {
            return Some(Dot::Needs);
        }
        let all = &fleet.unread;
        all.iter()
            .find(|e| e.session_id == id)
            .map(|e| dot_of(e.how))
    }

    /// The mark of a folded project: the most urgent of its chats'.
    pub(crate) fn unread_in(&self, keys: impl Iterator<Item = String>) -> Option<Dot> {
        keys.filter_map(|k| self.unread(&k))
            .min_by_key(|d| rank(*d))
    }
}

/// `2 need you · 1 finished`, over the sidebar.
pub fn need_label(m: &Model) -> String {
    let done = m.need_count.saturating_sub(m.status.need);
    let mut all = Vec::new();
    match m.status.need {
        0 => {}
        1 => all.push("1 needs you".to_string()),
        n => all.push(format!("{n} need you")),
    }
    if done > 0 {
        all.push(format!("{done} finished"));
    }
    all.join(" · ")
}

/// The button in the status bar while the service is gone or stuck.
pub fn service_button(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let recent = |t: Instant| t.elapsed() < Duration::from_secs(12);
    if v.away.starting.is_some_and(recent) {
        return text("Starting…", 12., MUTE).into_any_element();
    }
    let stuck = v.model.status.stuck;
    div()
        .id("service-start")
        .px(px(7.))
        .rounded(rd(5.))
        .bg(mellifer_ui::selected())
        .hover(|s| s.bg(mellifer_ui::pressed()))
        .cursor_pointer()
        .tooltip(crate::view::tip(match crate::home::here() {
            // It may well be fine there, and this computer offline.
            Some(_) => "What works there goes on",
            None if stuck => "Ends the stuck one. Agents that work on this computer stop",
            None => "Your chats and what you typed stay",
        }))
        .child(
            text(
                match crate::home::here() {
                    Some(_) => "Try again",
                    None if stuck => "Restart it",
                    None => "Start it again",
                },
                12.,
                INK,
            )
            .font_weight(FontWeight::MEDIUM),
        )
        .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
            v.away.starting = Some(Instant::now());
            v.backend.send(Command::Connect);
            cx.notify();
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Fleet;
    use std::sync::Arc;

    #[derive(Default)]
    struct Fake(Vec<Note>);

    impl Notifier for Fake {
        fn show(&mut self, n: &Note) {
            self.0.push(n.clone());
        }

        fn take_back(&mut self, key: &str) {
            self.0.retain(|n| n.key != key);
        }
    }

    fn model(unread: serde_json::Value) -> Model {
        let chat = |id: i64, title: &str| {
            json!({"id": id, "project_id": 1, "kind": "claude", "title": title, "state": "idle",
                "created_at": 0, "updated_at": 0})
        };
        let projects = json!([{"id": 1, "name": "shop", "path": "/shop", "sessions": [
            chat(7, "fix login"), chat(8, "add tests"), chat(9, "docs"), chat(10, "ci")]}]);
        let live = json!({"version": "x", "pid": 1, "hostname": "pc", "crews": [], "running": 0,
            "queued": 0, "needs_you": 1, "today_usd": 0.0, "keeping_awake": false});
        Model {
            live: Some(Arc::new(serde_json::from_value(live).unwrap())),
            fleet: Some(Arc::new(Fleet {
                projects: serde_json::from_value(projects).unwrap(),
                unread: serde_json::from_value(unread).unwrap(),
                ..Default::default()
            })),
            ..Model::default()
        }
    }

    fn end(id: i64, chat: i64, how: &str, text: &str) -> serde_json::Value {
        json!({"id": id, "session_id": chat, "at": 100, "how": how, "text": text,
            "files": ["a.rs", format!("{id}.rs")], "cost_usd": 0.5})
    }

    #[test]
    fn only_a_long_absence_is_being_away() {
        let mut s = Saved::default();
        assert!(!s.arrive(1_000_000), "the first start");
        assert!(!s.arrive(1_000_000 + AWAY - 1));
        let left = s.here;
        assert!(s.arrive(left + AWAY));
        assert_eq!(s.away, Some((left, left + AWAY)));
        assert!(!s.arrive(left + AWAY + 1));
        // Away again before the panel was dismissed: it covers both.
        assert!(s.arrive(left + 5 * AWAY));
        assert_eq!(s.away, Some((left, left + 5 * AWAY)));
    }

    #[test]
    fn what_was_seen_is_not_counted_until_it_ends_again() {
        let mut a = State::default();
        let mut m = model(json!([
            end(3, 7, "asks", "Commit?"),
            end(4, 8, "done", "Done.")
        ]));
        a.settle(&mut m);
        assert_eq!((m.need_count, m.status.need), (3, 2));
        assert_eq!(need_label(&m), "2 need you · 1 finished");
        a.seen.insert(7, 3);
        a.settle(&mut m);
        assert_eq!((m.need_count, m.status.need), (2, 1));
        let mut m = model(json!([end(5, 7, "failed", "no space")]));
        a.settle(&mut m);
        assert_eq!(m.need_count, 2);
    }

    #[test]
    fn a_question_needs_the_user_and_each_one_is_news() {
        let ask = |all: &[(&str, i64)]| {
            let mut m = model(json!([end(3, 7, "asks", "Commit?")]));
            let all: Vec<_> = all
                .iter()
                .map(|(q, chat)| {
                    json!({"id": q, "session": chat, "agent": "gemini", "kind": "command",
                        "command": "npm test", "at": 5,
                        "choices": [{"id": "y", "name": "Yes", "means": "once"}]})
                })
                .collect();
            let f = Arc::make_mut(m.fleet.as_mut().unwrap());
            f.questions = serde_json::from_value(json!(all)).unwrap();
            m
        };
        let mut a = State::default();
        // Two of one chat, and one of a chat that is unread as well.
        let mut m = ask(&[("q1", 8), ("q2", 8), ("q3", 7)]);
        a.settle(&mut m);
        assert_eq!((m.need_count, m.status.need), (3, 3));
        assert_eq!(m.need_keys(), ["chat:8", "chat:7"]);
        assert!(m.fleet.as_ref().unwrap().asks(8));

        let mut told = Told::default();
        let mut to = Fake::default();
        told.news(&marked(&ask(&[])));
        tell(&told.news(&marked(&ask(&[("q1", 8)]))), &mut to);
        assert_eq!(to.0[0].key, "chat:8");
        assert!(to.0[0].text.contains("npm test"), "{:?}", to.0);
        // Still the same one, then the next.
        assert!(told.news(&marked(&ask(&[("q1", 8)]))).is_empty());
        assert_eq!(told.news(&marked(&ask(&[("q2", 8)]))).len(), 1);
    }

    #[test]
    fn news_is_told_once_and_not_what_was_there_before() {
        let mut told = Told::default();
        let mut to = Fake::default();
        let old = marked(&model(json!([end(1, 7, "done", "x")])));
        assert!(told.news(&old).is_empty(), "the first status");
        let both = marked(&model(json!([
            end(1, 7, "done", "x"),
            end(2, 8, "asks", "Shall I commit?")
        ])));
        tell(&told.news(&both), &mut to);
        assert_eq!(
            to.0,
            [Note {
                key: "chat:8".into(),
                title: "add tests · shop".into(),
                text: "Shall I commit?".into()
            }]
        );
        assert!(told.news(&both).is_empty());
        // The same chat, another end.
        let again = marked(&model(json!([end(3, 8, "failed", "no space")])));
        let news = told.news(&again);
        assert_eq!(said(news[0]), "Failed: no space");
        to.take_back("chat:8");
        assert!(to.0.is_empty());
        // Many at once are one.
        let all: Vec<_> = (7..=10).map(|c| end(c + 10, c, "done", "")).collect();
        let all = marked(&model(json!(all)));
        tell(&told.news(&all), &mut to);
        assert_eq!((to.0.len(), to.0[0].key.as_str()), (1, "inbox"));
        assert!(to.0[0].text.contains("fix login"));
    }

    #[test]
    fn the_panel_has_one_row_for_each_chat() {
        let news: AwayView = serde_json::from_value(json!({
            "chats": [end(1, 7, "done", "x"), end(2, 8, "failed", "no space"),
                end(3, 7, "asks", "Commit?"), end(4, 99, "done", "deleted")],
            "goals": [{"crew": "web", "cost_usd": 1.0, "boxes": ["gpu"], "goal": {
                "id": 5, "crew_id": 1, "text": "Dark mode", "status": "done", "lead_session": null,
                "budget_usd": 5.0, "spent_usd": 1.0, "branch": "b",
                "pr_url": "https://github.com/a/b/pull/1", "created_at": 0, "updated_at": 0,
                "note": null}}]
        }))
        .unwrap();
        let c = card(&model(json!([])), &news, 3 * 3600).unwrap();
        let rows: Vec<_> = c.rows.iter().map(|r| (r.dot, r.title.as_str())).collect();
        assert_eq!(
            rows,
            [
                (Dot::Needs, "fix login"),
                (Dot::Red, "add tests"),
                (Dot::Done, "Dark mode")
            ]
        );
        assert_eq!(c.rows[0].facts, "3 files · $1.00");
        assert_eq!(c.rows[2].facts, "$1.00 · on gpu");
        assert_eq!(
            c.rows[2].to,
            Target::Url("https://github.com/a/b/pull/1".into())
        );
        assert_eq!(
            c.sums(),
            (
                "1 waits for you · 1 failed · 1 finished".into(),
                "3 h · 4 files changed · $2.50".into()
            )
        );
        assert_eq!(card(&model(json!([])), &AwayView::default(), 9999), None);
    }

    #[test]
    fn spans_read_like_a_person_says_them() {
        let all = [(40, "40 s"), (300, "5 min"), (12_000, "3 h 20 min")];
        for (s, t) in all.into_iter().chain([(7200, "2 h"), (90_000, "1 day")]) {
            assert_eq!(span(s), t);
        }
    }
}
