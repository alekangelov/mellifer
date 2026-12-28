//! New versions of Mellifer: looking for one, saying so, and handing the
//! change over to `mellifer-setup` once the user clicks or, if they chose
//! that, when nobody is at work. What a release is, whether it is ours and
//! how it takes the place of this one is in `mellifer-update`.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, Window, div,
};
use mellifer_protocol::{Busy, KeptDb, method};
use mellifer_ui::{BtnKind, button_sm, color::*, px, rd, text};
use mellifer_update::place::{Place, State as Installed, write_whole};
use mellifer_update::{NAME, VERSION, fetch, finish, newer};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::live::Command;
use crate::model::Reply;
use crate::pages::settings::srow;
use crate::view::MainView;
use crate::{prefs, toast};

const FILE: &str = "app-update.json";
const TICK: Duration = Duration::from_millis(500);
/// The start has other things to do.
const FIRST: Duration = Duration::from_secs(30);
const DAY: i64 = 24 * 3600;
/// After a look that failed.
const HOUR: i64 = 3600;
/// Nobody looks at the window for this long: a quiet moment.
const AWAY: Duration = Duration::from_secs(300);

const T_BUSY: &str = "update:busy";
const T_STOP: &str = "update:stop";
const T_KEPT: &str = "update:kept";

/// What is remembered between two starts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// The user was told that we look.
    told: bool,
    /// When we last looked, and when it last worked, in Unix seconds.
    tried: i64,
    looked: i64,
    /// The version that ran last, to say it when it is another one.
    ran: String,
    /// The failed update the user has heard of.
    failed: String,
    /// The version whose chats were put aside, once the user has heard of it.
    kept: String,
    /// From when to when the last note counts, and the youngest there was.
    made: i64,
    until: i64,
    youngest: i64,
}

impl Saved {
    fn stale(&self, now: i64) -> bool {
        mellifer_update::note::stale(self.made, self.until, self.youngest, now)
    }

    /// Somebody may keep us on an old version, but more likely nobody renewed
    /// the list or this computer's date is wrong.
    fn says_stale(&self, now: i64) -> String {
        format!(
            "No newer version found, but the list of versions is {} old and should have been \
             renewed. If the date of this computer is right, look at the download page yourself.",
            crate::away::span(now - self.made)
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
enum Step {
    /// Nothing newer, as far as we know.
    #[default]
    Idle,
    Looking,
    /// Bytes there, and in all.
    Getting(String, u64, u64),
    /// It is here and waits.
    Ready(String),
    Failed(String),
}

/// What a click on "Update" waits for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Go {
    /// Ask who is at work first, and tell the user.
    Ask,
    /// Somebody is at work; the user decides.
    Decide(u32, u32, u32),
    /// As soon as nobody is.
    WhenDone,
}

#[derive(Default)]
struct Shared {
    step: Step,
    /// A look that got an answer.
    answered: bool,
    /// From when to when the note counts that came.
    dates: Option<(i64, i64)>,
}

pub struct State {
    place: Option<Place>,
    installed: Installed,
    saved: Saved,
    file: PathBuf,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    shown: Step,
    go: Option<Go>,
    asked: Option<Instant>,
    begun: Instant,
    /// The app said that it works.
    up: bool,
    /// Going back waits for a second click.
    back: bool,
    /// The service is being replaced by ours since then.
    restarting: Option<Instant>,
    sent: Option<Instant>,
    /// Databases that are kept, as the service said.
    kept: Vec<KeptDb>,
    asked_kept: bool,
    /// Deleting this one waits for a second click.
    drop: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        State {
            place: None,
            installed: Installed::default(),
            saved: Saved::default(),
            file: PathBuf::new(),
            shared: Arc::default(),
            stop: Arc::default(),
            shown: Step::Idle,
            go: None,
            asked: None,
            begun: Instant::now(),
            up: false,
            back: false,
            restarting: None,
            sent: None,
            kept: Vec::new(),
            asked_kept: false,
            drop: None,
        }
    }
}

impl State {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn save(&self) {
        let text = serde_json::to_vec(&self.saved).unwrap_or_default();
        if let Err(e) = write_whole(&self.file, &text) {
            eprintln!("mellifer: {FILE}: {e}");
        }
    }

    /// Can this one look for others and change to them?
    fn able(&self) -> bool {
        fetch::able() && self.place.as_ref().is_some_and(|p| p.changes().is_ok())
    }

    fn ready(&self) -> Option<&str> {
        match &self.shown {
            Step::Ready(v) => Some(v),
            _ => None,
        }
    }

    /// Is it time to look by itself?
    fn due(&self, now: i64) -> bool {
        let wait = match self.saved.tried == self.saved.looked {
            true => DAY,
            false => HOUR,
        };
        // A clock that was set back must not stop it for good.
        now - self.saved.tried >= wait || now < self.saved.tried
    }

    /// Look for a new version and get it, in a thread of its own.
    /// `by_hand`: also one that failed or that the user went back from.
    fn look(&mut self, by_hand: bool) {
        let Some(place) = self.place.clone() else {
            return;
        };
        self.saved.tried = crate::away::now();
        self.stop.store(false, Ordering::Relaxed);
        self.lock().step = Step::Looking;
        let (shared, stop) = (self.shared.clone(), self.stop.clone());
        let installed = place.state();
        std::thread::spawn(move || {
            let set = |step: Step, answered: bool| {
                let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
                s.step = step;
                s.answered |= answered;
            };
            let n = match fetch::latest() {
                Ok(n) => {
                    let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
                    s.dates = Some((n.made, n.until));
                    n
                }
                Err(e @ mellifer_update::Error::NoRelease) if !by_hand => {
                    eprintln!("mellifer: {e}");
                    return set(Step::Idle, true);
                }
                Err(e) => return set(Step::Failed(e.to_string()), false),
            };
            if !fetch::wanted(&n, VERSION) || (!by_hand && !offers(&installed, &n.version)) {
                return set(Step::Idle, true);
            }
            let size = n.files.get(mellifer_update::TARGET).map_or(0, |f| f.size);
            let at = |have| set(Step::Getting(n.version.clone(), have, size), false);
            at(0);
            match fetch::get(&place, &n, &at, &stop) {
                Ok(()) => set(Step::Ready(n.version.clone()), true),
                Err(_) if stop.load(Ordering::Relaxed) => set(Step::Idle, false),
                Err(e) => set(Step::Failed(e.to_string()), false),
            }
        });
    }
}

/// Is version `v` one to offer without being asked? Not one that didn't work
/// here, nor one the user went back from. We may be started while they still do.
fn offers(s: &Installed, v: &str) -> bool {
    let coming_from = s.pending.as_ref().is_some_and(|p| p.from == v);
    !coming_from && s.left.as_deref() != Some(v) && s.failed.as_ref().is_none_or(|f| f.version != v)
}

fn count(n: u32, one: &str, many: &str) -> Option<String> {
    (n > 0).then(|| format!("{n} {}", if n == 1 { one } else { many }))
}

/// Who is at work, for the user to decide. `shells` are terminals on this
/// computer, which can't go on.
fn at_work((chats, tasks, shells): (u32, u32, u32)) -> String {
    let work = [
        count(chats, "chat is answering", "chats are answering"),
        count(tasks, "task is running", "tasks are running"),
    ];
    let work: Vec<String> = work.into_iter().flatten().collect();
    let mut say = String::new();
    if !work.is_empty() {
        say = format!(
            "{}. Updating now pauses that for a few seconds, then it goes on.",
            work.join(" and ")
        );
    }
    if let Some(s) = count(shells, "open terminal", "open terminals") {
        if !say.is_empty() {
            say.push(' ');
        }
        say.push_str(&format!("{s} will be closed, with what runs in it."));
    }
    say
}

// ------------------------------------------------------------------ the tick

pub fn start(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let u = &mut v.updates;
    u.file = mellifer_protocol::home_dir().join(FILE);
    let read = std::fs::read(&u.file).ok();
    u.saved = read
        .and_then(|t| serde_json::from_slice(&t).ok())
        .unwrap_or_default();
    let place = Place::here();
    u.installed = place.state();
    u.place = Some(place);
    news(v);
    // What an earlier start got.
    let u = &v.updates;
    if let Some(p) = u.place.as_ref().filter(|_| u.able()) {
        let all = std::fs::read_dir(p.versions()).into_iter().flatten();
        let ready = all
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .find(|n| newer(n, VERSION) && offers(&u.installed, n) && p.has(n));
        if let Some(n) = ready {
            u.lock().step = Step::Ready(n);
        }
        let p = p.clone();
        cx.background_executor()
            .spawn(async move { p.tidy() })
            .detach();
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

/// What the user should hear at the start: an update that came or failed, or
/// that we look for them.
fn news(v: &mut MainView) {
    let u = &mut v.updates;
    let was = std::mem::replace(&mut u.saved.ran, VERSION.into());
    let (looks, able) = (prefs::LOOK.on(), u.able());
    let open: toast::Action = Rc::new(|v| v.open_updates());
    if let Some(f) = u.installed.failed.clone()
        && f.version != u.saved.failed
    {
        u.saved.failed = f.version.clone();
        let say = format!(
            "{NAME} {} didn’t work here: {}. You have {VERSION} as before.",
            f.version, f.why
        );
        toast::error(v, say);
    } else if !was.is_empty() && was != VERSION {
        let word = if newer(&was, VERSION) {
            "is back at"
        } else {
            "was updated to"
        };
        toast::push(v, format!("{NAME} {word} {VERSION}"));
    } else if able && looks && !u.saved.told {
        u.saved.told = true;
        let say = "Mellifer looks for new versions once a day. It sends nothing about you.";
        toast::push_act(v, say, "Settings", open);
    } else if was == VERSION {
        return;
    }
    v.updates.save();
}

fn tick(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    if !v.updates.up && v.model.live.is_some() {
        // A window that draws, and a service that answers.
        v.updates.up = true;
        if let Some(p) = &v.updates.place {
            finish::app_is_up(p);
        }
    }
    // We are started before the change to this version is over. Only then it is
    // known what one can go back to.
    if v.updates.up && v.updates.installed.pending.is_some() {
        let now = v.updates.place.as_ref().map(Place::state);
        if let Some(now) = now.filter(|s| s.pending.is_none()) {
            v.updates.installed = now;
            cx.notify();
        }
    }
    replaced(v, cx);
    went_back(v);
    kept_answer(v, cx);
    let step = {
        let u = &mut v.updates;
        let mut s = u.lock();
        let answered = std::mem::take(&mut s.answered);
        let step = s.step.clone();
        let dates = s.dates.take();
        drop(s);
        if let Some((made, until)) = dates {
            (u.saved.made, u.saved.until) = (made, until);
            u.saved.youngest = made.max(u.saved.youngest);
        }
        if answered {
            u.saved.looked = u.saved.tried;
        }
        if answered || (step != u.shown && matches!(step, Step::Looking | Step::Failed(_))) {
            u.save();
        }
        step
    };
    if step != v.updates.shown {
        v.updates.shown = step;
        cx.notify();
    }
    let u = &mut v.updates;
    let idle = matches!(u.shown, Step::Idle | Step::Failed(_));
    if idle
        && prefs::LOOK.on()
        && u.able()
        && u.begun.elapsed() > FIRST
        && u.due(crate::away::now())
    {
        u.look(false);
        return;
    }
    if u.ready().is_none() {
        return;
    }
    answers(v, window, cx);
    // A window that is put away has nobody in it, whatever the system says.
    let gone = crate::shell::is_away(window) || v.away.gone_for(AWAY);
    let by_itself = prefs::INSTALL.is("quiet") && gone;
    let waits = v.updates.go == Some(Go::WhenDone);
    let pause = |t: Instant| t.elapsed() > Duration::from_secs(5);
    if (by_itself || waits) && v.updates.asked.is_none_or(pause) {
        ask_busy(v);
    }
}

/// After going back to a version that can't read the newer chats: say once
/// what is off now, and where they are.
fn went_back(v: &mut MainView) {
    let u = &mut v.updates;
    let i = &u.installed;
    let (Some(left), true) = (&i.left, i.pending.is_none() && i.kept.is_some()) else {
        return;
    };
    if u.saved.kept == *left {
        return;
    }
    u.saved.kept = left.clone();
    u.save();
    let say = "Your chats are as before the update. Schedules, your phone and messages to you are \
               off, and the newer chats are in a file.";
    toast::push_act(v, say, "Show", Rc::new(|v| v.open_updates()));
}

fn kept_answer(v: &mut MainView, cx: &mut Context<MainView>) {
    if v.model.live.is_some() && !std::mem::replace(&mut v.updates.asked_kept, true) {
        v.backend.send(Command::Rpc {
            tag: T_KEPT.into(),
            method: method::KEPT.into(),
            params: json!({}),
        });
    }
    let Some(done) = v.model.replies.get(T_KEPT) else {
        return;
    };
    let say = match done {
        Reply::Ok(l) => {
            v.updates.kept = serde_json::from_value(l.clone()).unwrap_or_default();
            None
        }
        Reply::Err(e) => Some(e.clone()),
        _ => return,
    };
    v.backend.clear_reply(T_KEPT);
    v.model.replies.remove(T_KEPT);
    if let Some(e) = say.filter(|_| v.updates.drop.is_some()) {
        toast::error(v, e.to_string());
    }
    v.updates.drop = None;
    cx.notify();
}

fn ask_busy(v: &mut MainView) {
    v.updates.asked = Some(Instant::now());
    v.backend.clear_reply(T_BUSY);
    v.backend.send(Command::Rpc {
        tag: T_BUSY.into(),
        method: method::BUSY.into(),
        params: json!({}),
    });
}

/// Terminals on this computer that are still open.
fn shells(v: &MainView) -> u32 {
    v.stabs.terms.live_here() as u32
}

/// The service said who is at work.
fn answers(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    if v.updates.asked.is_none() {
        return;
    }
    let busy: Busy = match v.model.replies.get(T_BUSY) {
        Some(Reply::Ok(b)) => serde_json::from_value(b.clone()).unwrap_or_default(),
        // It couldn't say. By itself nothing happens then.
        Some(Reply::Err(_)) if v.updates.go.is_none() => {
            v.backend.clear_reply(T_BUSY);
            v.model.replies.remove(T_BUSY);
            return;
        }
        // Without a service nobody is at work; an older one can't say.
        Some(Reply::Err(_)) => Busy::default(),
        _ => return,
    };
    v.updates.asked = None;
    v.backend.clear_reply(T_BUSY);
    v.model.replies.remove(T_BUSY);
    let shells = shells(v);
    let quiet = busy.quiet() && shells == 0;
    match v.updates.go {
        Some(Go::Ask) if !quiet => {
            let tasks = busy.tasks + busy.other;
            v.updates.go = Some(Go::Decide(busy.chats, tasks, shells));
            v.open_updates();
            cx.notify();
        }
        Some(Go::Decide(..)) => {}
        // Nobody asked for it now: not while something of theirs is open.
        Some(Go::WhenDone) | None if !quiet || v.files.unsaved() > 0 => {}
        _ => change(v, window, cx),
    }
}

/// Hand over and quit. The new version opens the window again.
fn change(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(to) = v.updates.ready().map(str::to_string) else {
        return;
    };
    hand_over(v, &to, window, cx);
}

fn hand_over(v: &mut MainView, to: &str, window: &mut Window, cx: &mut Context<MainView>) {
    v.updates.go = None;
    v.updates.back = false;
    if !crate::editor::may_quit(v, window, cx) {
        return;
    }
    let Some(p) = v.updates.place.clone() else {
        return;
    };
    let pid = std::process::id().to_string();
    let open = match crate::shell::is_away(window) {
        true => "--away",
        false => "--open",
    };
    match finish::hand_over(&p, &["change", "--to", to, "--app", &pid, open]) {
        Ok(()) => crate::shell::quit(cx),
        Err(e) => {
            toast::error(v, e.to_string());
            cx.notify();
        }
    }
}

/// After an update by a package manager, or of a build of one's own, the
/// service that runs can be the old one.
fn replaced(v: &mut MainView, cx: &mut Context<MainView>) {
    let Some(since) = v.updates.restarting else {
        return;
    };
    let same = v.model.live.as_ref().is_some_and(|s| s.version == VERSION);
    if (same && v.model.trouble.is_none()) || since.elapsed() > Duration::from_secs(60) {
        v.updates.restarting = None;
        cx.notify();
    } else if v.model.trouble.is_some()
        && v.updates
            .sent
            .is_none_or(|t| t.elapsed() > Duration::from_secs(3))
    {
        v.updates.sent = Some(Instant::now());
        v.backend.send(Command::Connect);
    }
}

// ----------------------------------------------------------------- on screen

/// In the status bar, while a new version waits.
pub fn pill(v: &MainView, cx: &mut Context<MainView>) -> Option<AnyElement> {
    let to = v.updates.ready()?;
    let says = match v.updates.go {
        Some(Go::WhenDone) => "Updates when all is done".to_string(),
        _ => format!("Update to {to}"),
    };
    Some(
        div()
            .id("update")
            .px(px(7.))
            .rounded(rd(5.))
            .bg(mellifer_ui::selected())
            .hover(|s| s.bg(mellifer_ui::pressed()))
            .cursor_pointer()
            .tooltip(crate::view::tip(
                "Mellifer closes and opens again in a few seconds. Chats go on",
            ))
            .child(text(says, 12., INK).font_weight(FontWeight::MEDIUM))
            .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
                match v.updates.go {
                    Some(_) => v.open_updates(),
                    None => {
                        v.updates.go = Some(Go::Ask);
                        ask_busy(v);
                    }
                }
                cx.notify();
            }))
            .into_any_element(),
    )
}

fn act(
    id: &'static str,
    kind: BtnKind,
    says: &str,
    cx: &mut Context<MainView>,
    f: fn(&mut MainView, &mut Window, &mut Context<MainView>),
) -> AnyElement {
    button_sm(kind)
        .child(says.to_string())
        .id(id)
        .flex_none()
        .cursor_pointer()
        .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| {
            f(v, window, cx);
            cx.notify();
        }))
        .into_any_element()
}

/// The first row of the card on the settings page: where we are, and the one
/// thing to do about it.
pub fn row(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let u = &v.updates;
    let title = format!("{NAME} {VERSION}");
    let none = || div().into_any_element();
    if v.model.demo {
        return srow(title, None, none());
    }
    if let Some(Err(why)) = u.place.as_ref().map(Place::changes) {
        return srow(title, Some(why), none());
    }
    if !fetch::able() {
        let why = "This build has no key to check updates with, so it doesn’t look for them.";
        return srow(title, Some(why), none());
    }
    let look = |says: &str, cx: &mut Context<MainView>| {
        act("update-look", BtnKind::Default, says, cx, |v, _, _| {
            v.updates.look(true)
        })
    };
    match &u.shown {
        Step::Idle => {
            let says = match u.saved.looked {
                0 => "Hasn’t looked for a new version yet.".to_string(),
                _ if u.saved.stale(crate::away::now()) => u.saved.says_stale(crate::away::now()),
                at => format!(
                    "You have the newest version. Looked {} ago.",
                    crate::away::span(crate::away::now() - at)
                ),
            };
            srow(title, Some(&says), look("Look now", cx))
        }
        Step::Looking => srow(title, Some("Looking for a new version…"), none()),
        Step::Getting(to, have, size) => srow(
            title,
            Some(&format!(
                "Getting {to}: {} of {} MB",
                have >> 20,
                (size >> 20).max(1)
            )),
            act("update-stop", BtnKind::Default, "Stop", cx, |v, _, _| {
                v.updates.stop.store(true, Ordering::Relaxed)
            }),
        ),
        Step::Failed(why) => srow(title, Some(why), look("Try again", cx)),
        Step::Ready(to) => {
            let cancel = |cx: &mut Context<MainView>| {
                act("update-not", BtnKind::Ghost, "Cancel", cx, |v, _, _| {
                    v.updates.go = None
                })
            };
            let both = |a: AnyElement, b: AnyElement| {
                let d = div().flex().flex_none().gap(px(6.));
                d.child(a).child(b).into_any_element()
            };
            match u.go {
                Some(Go::Decide(c, t, s)) => srow(
                    format!("Update to {to}"),
                    Some(&at_work((c, t, s))),
                    both(
                        act(
                            "update-later",
                            BtnKind::Default,
                            "When they’re done",
                            cx,
                            |v, _, _| v.updates.go = Some(Go::WhenDone),
                        ),
                        act("update-now", BtnKind::Primary, "Update now", cx, change),
                    ),
                ),
                Some(Go::WhenDone) => srow(
                    format!("Update to {to}"),
                    Some("Comes as soon as nobody is at work and no terminal is open."),
                    both(
                        cancel(cx),
                        act("update-now", BtnKind::Default, "Update now", cx, change),
                    ),
                ),
                _ => srow(
                    format!("{NAME} {to} is ready"),
                    Some(&format!(
                        "You have {VERSION}. Mellifer closes and opens again in a few seconds; \
                         chats go on."
                    )),
                    act("update-go", BtnKind::Primary, "Update", cx, |v, _, _| {
                        v.updates.go = Some(Go::Ask);
                        ask_busy(v);
                    }),
                ),
            }
        }
    }
}

/// Under the settings of updates: the version before, and an old service.
pub fn more(v: &MainView, cx: &mut Context<MainView>) -> Vec<Div> {
    let u = &v.updates;
    let mut out = Vec::new();
    if let Some(f) = &u.installed.failed {
        out.push(srow(
            format!("{} didn’t work here", f.version),
            Some(&format!("It said: {}. It isn’t offered again.", f.why)),
            div(),
        ));
    }
    if let (Some(left), Some(file)) = (&u.installed.left, &u.installed.kept) {
        let go =
            |id, says: &str, cx: &mut Context<MainView>, f| act(id, BtnKind::Default, says, cx, f);
        out.push(srow(
            format!("You went back from {left}"),
            Some(&format!(
                "Your chats are as they were before that update; the newer ones are in {file}. \
                 Schedules, your phone and messages to you were switched off, because that may \
                 have been long ago."
            )),
            div()
                .flex()
                .flex_none()
                .gap(px(6.))
                .child(go("back-schedules", "Schedules", cx, |v, _, _| {
                    v.page = crate::pages::Page::Schedules
                }))
                .child(go("back-phone", "Phone and messages", cx, |v, _, _| {
                    crate::pages::settings::open_away(v)
                }))
                .child(go("back-file", "Show the file", cx, |v, _, cx| {
                    if let Some(f) = &v.updates.installed.kept {
                        cx.reveal_path(&mellifer_protocol::home_dir().join(f));
                    }
                })),
        ));
    }
    let may = u.place.as_ref().filter(|p| p.changes().is_ok());
    if let (Some(p), Some(old)) = (may, &u.installed.previous)
        && p.has(&old.version)
    {
        // The service made one only if it had to change the database.
        let says = match (u.back, old.copy.is_some()) {
            (false, _) => "The version before is still here.".to_string(),
            (true, false) => "Your chats stay as they are. Sure?".into(),
            (true, true) => format!(
                "{} can’t read chats of {VERSION}: you get them as they were {} ago. What came \
                 since is kept in a file, but not shown. Schedules, your phone and messages to \
                 you are off until you switch them on again. Sure?",
                old.version,
                crate::away::span(crate::away::now() - old.at)
            ),
        };
        let word = if u.back { "Yes, go back" } else { "Go back" };
        out.push(srow(
            format!("Go back to {}", old.version),
            Some(&says),
            act("update-back", BtnKind::Default, word, cx, |v, w, cx| {
                if !std::mem::replace(&mut v.updates.back, true) {
                    return;
                }
                if let Some(o) = v.updates.installed.previous.clone() {
                    hand_over(v, &o.version, w, cx);
                }
            }),
        ));
    }
    for (i, k) in u.kept.iter().enumerate() {
        let sure = u.drop.as_ref() == Some(&k.name);
        let says = match sure {
            true => "It may hold chats that are nowhere else. Delete it for good?".to_string(),
            false => format!(
                "Chats that updating or going back put aside {} ago: {}. A copy goes by itself \
                 after a month if everything in it is here too.",
                crate::away::span(crate::away::now() - k.at),
                crate::copies::size(k.size)
            ),
        };
        let name = k.name.clone();
        let word = if sure { "Yes, delete it" } else { "Delete" };
        let click = cx.listener(move |v, _: &ClickEvent, _, cx| {
            if v.updates.drop.replace(name.clone()).as_ref() == Some(&name) {
                v.backend.send(Command::Rpc {
                    tag: T_KEPT.into(),
                    method: method::KEPT_DROP.into(),
                    params: json!(name),
                });
            }
            cx.notify();
        });
        out.push(srow(
            k.name.clone(),
            Some(&says),
            button_sm(BtnKind::Default)
                .child(word)
                .id(("kept", i))
                .flex_none()
                .cursor_pointer()
                .on_click(click),
        ));
    }
    if let Some(s) = v.model.live.as_deref().filter(|s| s.version != VERSION) {
        out.push(match newer(VERSION, &s.version) {
            true if u.restarting.is_some() => {
                srow("Background service", Some("Starting the new one…"), div())
            }
            true => srow(
                "Background service",
                Some(&format!(
                    "Still runs version {}. Whoever is at work goes on after a restart.",
                    s.version
                )),
                act(
                    "service-new",
                    BtnKind::Default,
                    "Restart it",
                    cx,
                    |v, _, _| {
                        v.updates.restarting = Some(Instant::now());
                        v.backend.send(Command::Rpc {
                            tag: T_STOP.into(),
                            method: method::SHUTDOWN.into(),
                            params: json!({"go_on": true}),
                        });
                    },
                ),
            ),
            false => srow(
                "Background service",
                Some(&format!(
                    "Runs version {} already. Quit Mellifer and open it again to have it too.",
                    s.version
                )),
                div(),
            ),
        });
    }
    out
}

/// Which app Windows should start when the user signs in.
pub fn opener() -> PathBuf {
    Place::here().opener()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_update::place::{Failed, Pending};

    #[test]
    fn what_goes_on_and_what_closes_is_said() {
        assert_eq!(
            at_work((2, 0, 0)),
            "2 chats are answering. Updating now pauses that for a few seconds, then it goes on."
        );
        assert_eq!(
            at_work((1, 3, 1)),
            "1 chat is answering and 3 tasks are running. Updating now pauses that for a few \
             seconds, then it goes on. 1 open terminal will be closed, with what runs in it."
        );
        assert_eq!(
            at_work((0, 0, 2)),
            "2 open terminals will be closed, with what runs in it."
        );
    }

    #[test]
    fn a_version_that_failed_or_was_left_is_not_offered() {
        let mut s = Installed::default();
        assert!(offers(&s, "0.2.0"));
        s.left = Some("0.2.0".into());
        assert!(!offers(&s, "0.2.0") && offers(&s, "0.2.1"));
        s.left = None;
        s.pending = Some(Pending {
            from: "0.2.0".into(),
            to: "0.1.0".into(),
            schema: 1,
            copies: Vec::new(),
            aside: String::new(),
        });
        assert!(!offers(&s, "0.2.0"), "on the way back from it");
        s.pending = None;
        s.failed = Some(Failed {
            version: "0.2.0".into(),
            why: String::new(),
        });
        assert!(!offers(&s, "0.2.0") && offers(&s, "0.2.1"));
    }

    #[test]
    fn an_old_list_is_said_and_no_more() {
        let mut s = Saved {
            made: 100 * DAY,
            until: 280 * DAY,
            youngest: 100 * DAY,
            ..Saved::default()
        };
        assert!(!s.stale(101 * DAY) && !s.stale(0));
        assert!(s.stale(300 * DAY));
        let say = s.says_stale(300 * DAY);
        assert!(
            say.contains("200 days old") && say.contains("If the date"),
            "{say}"
        );
        s.youngest += DAY;
        assert!(s.stale(102 * DAY), "a newer one was there already");
        assert!(!Saved::default().stale(300 * DAY));
    }

    #[test]
    fn it_looks_once_a_day() {
        let mut u = State::default();
        assert!(u.due(1_000_000), "never yet");
        (u.saved.tried, u.saved.looked) = (1_000_000, 1_000_000);
        assert!(!u.due(1_000_000 + DAY - 1) && u.due(1_000_000 + DAY));
        assert!(u.due(5), "the clock was wrong");
        u.saved.looked = 0;
        assert!(!u.due(1_000_000 + HOUR - 1) && u.due(1_000_000 + HOUR));
    }

    #[test]
    fn a_build_of_ones_own_never_looks() {
        // Tests run from the build folder.
        let u = State {
            place: Some(Place::here()),
            ..Default::default()
        };
        assert!(!u.able());
    }
}
