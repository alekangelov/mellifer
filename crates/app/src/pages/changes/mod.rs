//! Reading what an agent changed: in a tab of its chat, or as a page for a
//! goal. The service finds the changes and what stands out in them
//! (`protocol/src/review.rs`); here they are read, marked as seen, commented
//! and taken back.
//!
//! - `rows.rs`: a review as rows, and moving between them (plain data);
//! - `ink.rs`: the colours of the code, made on another thread;
//! - `acts.rs`: what the buttons and keys do;
//! - `draw.rs` one row, `frame.rs` what is around them;
//! - `demo.rs`: sample changes for `--demo`.
//!
//! News comes from a thread that waits at the service. It is worked out when
//! it arrives, so drawing only looks things up.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, Context, Entity, ListAlignment, ListOffset, ListState, Pixels, SharedString, Task,
    UniformListScrollHandle, Window,
};
use gpui_component::ActiveTheme;
use gpui_component::input::{InputState, TextareaState};
use mellifer_core::{SessionKind, SessionState};
use mellifer_protocol::review::{
    ProofLook, Review, ReviewFile, ReviewOf, ReviewParams, Since, method,
};
use mellifer_protocol::{Client, Id};
use mellifer_ui::{cs, dn, px, ts};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::model::FilesSrc;
use crate::pages::Page;
use crate::view::MainView;

mod acts;
pub mod demo;
mod draw;
mod frame;
mod ink;
mod rows;
mod ship;

pub use acts::{Do, open, open_answer, open_at, open_beside, open_goal, press};
pub use draw::quiet;
use ink::{Colours, Ink};
use rows::{Row, Show, Spot};
pub use ship::{open_ship, strip as pr_strip};

/// The tab of a chat with its changes.
pub const TAB_CHANGES: usize = 6;

/// How long the service looks out for news before it says there is none.
const WAIT: u32 = 20;
/// Built above and below what is on screen.
const MORE: f32 = 500.;
/// The height of a line, and what a row counts for until it was on screen.
const LINE_H: f32 = 20.;
/// Narrower than this, in design sizes: no list of files beside the code.
const NARROW: f32 = 860.;
/// Two columns need this much room for the code.
const ROOM_FOR_TWO: f32 = 720.;

#[derive(Default)]
pub struct State {
    looks: HashMap<ReviewOf, Look>,
    /// The goal the page is about.
    goal: Option<Id>,
    /// Go to this file once its changes are here.
    want: Option<String>,
    /// Pull requests, by chat.
    ships: HashMap<Id, ship::Ship>,
    demo: demo::Service,
}

/// One review that was opened, and where the user is in it.
pub struct Look {
    of: ReviewOf,
    since: Since,
    review: Option<Arc<Review>>,
    /// Why the last question got no answer.
    failed: Option<String>,
    /// Another `since` was picked and isn't here yet.
    stale: bool,
    rows: Arc<Vec<Row>>,
    /// Where something stands out or was said, for the scrollbar.
    marks: Vec<rows::Mark>,
    show: Show,
    list: ListState,
    files: UniformListScrollHandle,
    /// By part. What is missing is drawn without colours.
    ink: HashMap<String, Ink>,
    colours: Option<Colours>,
    /// What the colours and heights were made for.
    looks_like: (u32, u32, [Pixels; 4]),
    /// The part the keys are about: its file and id.
    cur: Option<(String, Option<String>)>,
    /// The lines being picked, by row, and whether the side before is meant.
    sel: Option<Sel>,
    /// The mouse is still picking them.
    drag: bool,
    draft: Option<Draft>,
    /// What was written in a comment that was closed without adding it.
    kept: Option<(Spot, String)>,
    /// Marked here, and the service hasn't said so yet.
    marking: HashMap<String, bool>,
    /// Parts and files that are being taken back.
    going: HashSet<String>,
    /// "Put back" was pressed.
    redo: Rc<Cell<Option<Id>>>,
    panel: Panel,
    /// Not to be committed: ids of parts, and paths of files without any.
    skip: HashSet<String>,
    /// What of the files git was told to ignore was unticked already. If it is
    /// ticked now, the user did that.
    kept_out: HashSet<String>,
    job: Option<Job>,
    /// So many comments went out, and this shows what changed since.
    sent: usize,
    /// How wide it is, in design sizes, and how far lines are scrolled.
    width: Rc<Cell<f32>>,
    x: f32,
    /// The longest line, in letters, and how many figures a number needs.
    longest: usize,
    figures: usize,
    /// The scripts that held a commit back, and what stands for them when it
    /// is to go ahead anyway.
    hooks: Option<(String, String)>,
    /// The files are listed though there is little room.
    list_open: bool,
    follow: Option<Task<()>>,
    colouring: Option<Task<()>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sel {
    from: usize,
    to: usize,
    removed: bool,
}

struct Draft {
    /// 0 for a new one.
    id: Id,
    input: Entity<TextareaState>,
}

/// What is open under the bar.
#[derive(Default)]
enum Panel {
    #[default]
    None,
    /// "Do the tests notice?", with the command.
    Tests(Entity<InputState>),
    /// "Ask … to look".
    Ask(mellifer_core::Agent),
    /// With the message.
    Commit(Entity<InputState>),
    /// What goes out, on to a pull request.
    Ship(Box<ship::Form>),
}

/// Something that takes a while and was asked for: the check of the tests, or
/// another agent's look.
struct Job {
    asks: Option<mellifer_core::Agent>,
    look: ProofLook,
    /// What it printed is shown.
    open: bool,
    follow: Option<Task<()>>,
}

impl Look {
    fn new(of: ReviewOf) -> Look {
        Look {
            of,
            since: Since::Base,
            review: None,
            failed: None,
            stale: false,
            rows: Arc::new(vec![Row::Top]),
            marks: Vec::new(),
            show: Show::default(),
            list: ListState::new(1, ListAlignment::Top, px(MORE)),
            files: UniformListScrollHandle::new(),
            ink: HashMap::new(),
            colours: None,
            looks_like: Default::default(),
            cur: None,
            sel: None,
            drag: false,
            draft: None,
            kept: None,
            marking: HashMap::new(),
            going: HashSet::new(),
            redo: Default::default(),
            panel: Panel::None,
            skip: HashSet::new(),
            kept_out: HashSet::new(),
            job: None,
            sent: 0,
            width: Rc::new(Cell::new(1000.)),
            x: 0.,
            longest: 0,
            figures: 2,
            hooks: None,
            list_open: false,
            follow: None,
            colouring: None,
        }
    }

    fn all_files(&self) -> &[ReviewFile] {
        self.review.as_ref().map_or(&[], |r| &r.files)
    }

    fn narrow(&self) -> bool {
        self.width.get() < NARROW
    }

    /// Side by side is wanted, and there is room.
    fn fits_two(&self) -> bool {
        let list = if self.narrow() { 0. } else { frame::LIST_W };
        crate::prefs::DIFF.is("two") && self.width.get() - list >= ROOM_FOR_TWO
    }

    /// Commits are made of the review as git sees it.
    fn ignores_space(&self) -> bool {
        crate::prefs::DIFF_SPACE.on() && !self.picks()
    }

    /// What goes into a commit is being picked.
    fn picks(&self) -> bool {
        matches!(self.panel, Panel::Commit(_) | Panel::Ship(_))
    }

    /// The row of the part the keys are about.
    fn cur_row(&self) -> Option<usize> {
        let (f, n) = self.cur_place()?;
        rows::find(&self.rows, f, n)
    }

    fn cur_place(&self) -> Option<(usize, Option<usize>)> {
        let (path, id) = self.cur.as_ref()?;
        let files = self.all_files();
        let f = files.iter().position(|f| f.path == *path)?;
        let id = id.as_ref();
        let n = id.and_then(|id| files[f].hunks.iter().position(|h| h.id == *id));
        Some((f, n))
    }

    fn set_cur(&mut self, f: usize, n: Option<usize>) {
        let Some(file) = self.all_files().get(f) else {
            return;
        };
        let id = n.and_then(|n| file.hunks.get(n)).map(|h| h.id.clone());
        self.cur = Some((file.path.clone(), id));
    }

    /// Lay the rows out again after something folded, or a comment came.
    fn relay(&mut self) {
        let Some(r) = self.review.clone() else { return };
        self.show.two = self.fits_two();
        let now = rows::rows(&r, &self.show);
        // Only what is new is measured again, and the rest stays in place.
        let (same, was, new) = rows::between(&self.rows, &now);
        if was + new > 0 {
            let top = self.list.logical_scroll_top();
            let going = (same..same + was).contains(&top.item_ix);
            let to = going.then(|| rows::same_place((&self.rows, &r), (&now, &r), top.item_ix));
            self.list.splice(same..same + was, new);
            if let Some(item_ix) = to.flatten() {
                self.list.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item: px(0.),
                });
            }
            self.take_rows(now);
        }
    }

    fn take_rows(&mut self, now: Vec<Row>) {
        // Row numbers mean something else now.
        self.sel = None;
        self.drag = false;
        self.marks = rows::marks(&now);
        self.rows = Arc::new(now);
    }

    fn swap_rows(&mut self, now: Vec<Row>, old: &Review, new: &Review) {
        let top = self.list.logical_scroll_top();
        let to = rows::same_place((&self.rows, old), (&now, new), top.item_ix);
        self.list.reset_with_uniform_height(now.len(), cs(LINE_H));
        self.list.scroll_to(ListOffset {
            item_ix: to.unwrap_or_default(),
            offset_in_item: match to {
                Some(_) => top.offset_in_item,
                None => px(0.),
            },
        });
        self.take_rows(now);
    }

    /// Take what the service said.
    fn arrive(&mut self, r: Result<Review, String>) {
        let mut r = match r {
            Ok(r) => r,
            Err(e) => {
                self.failed = Some(e);
                return;
            }
        };
        self.failed = None;
        if r.same {
            self.stale = false;
            return;
        }
        for h in r.files.iter_mut().flat_map(|f| &mut f.hunks) {
            match self.marking.get(&h.id) {
                // The service knows by now.
                Some(seen) if h.seen == *seen => {
                    self.marking.remove(&h.id);
                }
                Some(seen) => h.seen = *seen,
                None => {}
            }
        }
        let lines = || r.files.iter().flat_map(|f| &f.hunks).flat_map(|h| &h.lines);
        self.longest = lines().map(|l| l.text.len()).max().unwrap_or_default();
        let most = lines().filter_map(|l| l.new.max(l.old)).max();
        self.figures = most.unwrap_or_default().to_string().len();
        let (was, near) = (self.rows.clone(), self.cur_row());
        // The text of a file that changed is another one.
        let old = self.review.take();
        let ids = |r: &Review, path: &str| {
            let f = r.files.iter().find(|f| f.path == path)?;
            Some(f.hunks.iter().map(|h| h.id.clone()).collect::<Vec<_>>())
        };
        let same = |p: &str| old.as_ref().and_then(|o| ids(o, p)) == ids(&r, p);
        self.show.opened.retain(|p, _| same(p));
        self.going.clear();
        let r = Arc::new(r);
        acts::keep_out(&r, &mut self.kept_out, &mut self.skip);
        self.review = Some(r.clone());
        self.show.two = self.fits_two();
        let now = rows::rows(&r, &self.show);
        let none = Review::default();
        let first = old.is_none() || self.stale;
        if first {
            self.list.reset_with_uniform_height(now.len(), cs(LINE_H));
            self.take_rows(now);
            self.cur = None;
        } else {
            self.swap_rows(now, old.as_deref().unwrap_or(&none), &r);
        }
        self.stale = false;
        let part_gone = self.cur.as_ref().is_some_and(|c| c.1.is_some())
            && self.cur_place().is_some_and(|p| p.1.is_none());
        if part_gone || self.cur_place().is_none() {
            let after = match (near, &old) {
                (Some(i), Some(old)) if !first => rows::next_left((&was, old), (&self.rows, &r), i),
                _ => None,
            };
            let to = after.or_else(|| rows::step(&self.rows, &r.files, None, true, true));
            if let Some((f, n)) = to.and_then(|i| rows::place(&self.rows[i])) {
                self.set_cur(f, n);
            }
        }
        let known: HashSet<&String> = r
            .files
            .iter()
            .flat_map(|f| &f.hunks)
            .map(|h| &h.id)
            .collect();
        self.ink.retain(|id, _| known.contains(id));
        self.show.again.retain(|id| known.contains(id));
    }

    /// Put row `ix` on screen, at the top unless it can be seen well.
    fn reveal(&self, ix: usize) {
        let room = self.list.viewport_bounds();
        let seen = self.list.bounds_for_item(ix).is_some_and(|b| {
            let y = b.top() - room.top();
            y >= px(0.) && y < room.size.height * 0.55
        });
        if !seen {
            // The file's name lies over the first rows.
            let own = matches!(self.rows.get(ix), Some(Row::File(_)));
            self.list.scroll_to(ListOffset {
                item_ix: if own { ix } else { ix.saturating_sub(2) },
                offset_in_item: px(0.),
            });
        }
    }

    /// Comments that wait to be sent.
    fn unsent(&self) -> usize {
        let all = self.review.iter().flat_map(|r| &r.comments);
        all.filter(|c| !c.sent && !c.done).count()
    }
}

// ----------------------------------------------------------------- asking

/// The review of the tab or page the user is in.
pub fn front(v: &MainView) -> Option<ReviewOf> {
    match v.page {
        Page::Changes => page_of(v),
        Page::Session if v.tab == TAB_CHANGES => of_key(v, v.model.selected.as_deref()?),
        _ => None,
    }
}

/// Is there something whose changes can be read?
pub fn here(v: &MainView) -> bool {
    let key = v.model.selected.as_deref();
    v.model.demo || key.is_some_and(|k| of_key(v, k).is_some())
}

fn page_of(v: &MainView) -> Option<ReviewOf> {
    if v.model.demo {
        return Some(ReviewOf::Session(0));
    }
    v.pages.changes.goal.map(ReviewOf::Goal)
}

/// What a tab about the session `key` reviews.
pub fn of_key(v: &MainView, key: &str) -> Option<ReviewOf> {
    if v.model.demo {
        return Some(ReviewOf::Session(0));
    }
    if key.starts_with("chat:") {
        return crate::projects::session_id(key).map(ReviewOf::Session);
    }
    let run: Id = key.strip_prefix("run:")?.parse().ok()?;
    let live = v.model.live.as_deref()?;
    let mut goals = live.crews.iter().flat_map(|c| &c.goals);
    let g = goals.find(|g| g.runs.iter().any(|r| r.id == run))?;
    // Its branch is made when the work is put together.
    g.goal.branch.as_ref()?;
    Some(ReviewOf::Goal(g.goal.id))
}

/// Before a frame: the reviews on screen are kept up to date, the others are
/// left alone.
pub fn settle(v: &mut MainView, cx: &mut Context<MainView>) {
    ship::settle(v, cx);
    let mut on: Vec<ReviewOf> = Vec::new();
    if v.page == Page::Changes {
        on.extend(page_of(v));
    } else if v.page == Page::Session {
        for pane in v.panes_with(TAB_CHANGES) {
            let key = v.key_in(pane);
            on.extend(key.and_then(|k| of_key(v, &k)));
        }
    }
    if on.is_empty() && v.pages.changes.looks.is_empty() {
        return;
    }
    for of in &on {
        let looks = &mut v.pages.changes.looks;
        let l = looks.entry(*of).or_insert_with(|| Look::new(*of));
        if let Some(id) = l.redo.take() {
            acts::put_back(v, *of, id, cx);
        }
        find_wanted(v, *of);
        dress(v, *of, cx);
        if v.pages.changes.looks[of].follow.is_none() {
            follow(v, *of, cx);
        }
    }
    for (of, l) in &mut v.pages.changes.looks {
        if !on.contains(of) {
            l.follow = None;
        }
    }
}

fn find_wanted(v: &mut MainView, of: ReviewOf) {
    let s = &mut v.pages.changes;
    let Some(l) = s.looks.get_mut(&of).filter(|l| !l.stale) else {
        return;
    };
    if l.review.is_none() {
        return;
    }
    let Some(path) = s.want.take() else { return };
    let f = l.all_files().iter().position(|f| f.path == path);
    if let Some(f) = f {
        acts::show(l, f, None);
    }
}

/// The theme, the text size or the room changed.
fn dress(v: &mut MainView, of: ReviewOf, cx: &mut Context<MainView>) {
    let Some(l) = v.pages.changes.looks.get_mut(&of) else {
        return;
    };
    let base = mellifer_ui::theme::resolve(mellifer_ui::color::BG);
    let sizes = [cs(100.), ts(100.), dn(100.), px(100.)];
    let now = (base, mellifer_ui::theme::accent(), sizes);
    if l.colours.is_none() || l.looks_like != now {
        if l.looks_like.2 != now.2 {
            l.list.remeasure();
        }
        l.looks_like = now;
        l.colours = Some(Colours::new(cx.theme().highlight_theme.clone()));
        l.ink.clear();
        colour(v, of, cx);
    }
    let Some(l) = v.pages.changes.looks.get_mut(&of) else {
        return;
    };
    if l.review.is_some() && l.show.two != l.fits_two() {
        l.relay();
    }
}

/// Colour the parts that have no colours yet.
fn colour(v: &mut MainView, of: ReviewOf, cx: &mut Context<MainView>) {
    let Some(l) = v.pages.changes.looks.get_mut(&of) else {
        return;
    };
    let (Some(r), Some(c)) = (&l.review, &l.colours) else {
        return;
    };
    let ids = || r.files.iter().flat_map(|f| &f.hunks);
    if ids().all(|h| l.ink.contains_key(&h.id)) {
        l.colouring = None;
        return;
    }
    let rx = ink::start(r.clone(), l.ink.keys().cloned().collect(), c.clone());
    l.colouring = Some(cx.spawn(async move |this, cx| {
        while let Ok(more) = rx.recv().await {
            let go = this.update(cx, |v, cx| {
                if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                    l.ink.extend(more);
                    cx.notify();
                }
            });
            if go.is_err() {
                break;
            }
        }
    }));
}

/// Ask for the changes, and again as soon as there are others.
fn follow(v: &mut MainView, of: ReviewOf, cx: &mut Context<MainView>) {
    let demo = v.model.demo;
    let Some(l) = v.pages.changes.looks.get_mut(&of) else {
        return;
    };
    let seen = l.review.as_ref().filter(|_| !l.stale);
    let mut p = ReviewParams {
        of,
        since: l.since,
        ignore_space: l.ignores_space(),
        seen: seen.map(|r| r.version.clone()),
        wait: 0,
    };
    if demo {
        l.follow = Some(Task::ready(()));
        let r = v.pages.changes.demo.look(&p);
        return arrived(v, of, Ok(r), cx);
    }
    let (tx, rx) = async_channel::bounded(1);
    let started = std::thread::Builder::new()
        .name("mellifer-review".into())
        .spawn(move || {
            let mut failed = 0u32;
            loop {
                let r: Result<Review, String> = call(method::LOOK, &p);
                match &r {
                    Ok(r) => {
                        failed = 0;
                        if !r.same {
                            p.seen = Some(r.version.clone());
                        }
                        p.wait = WAIT;
                    }
                    Err(_) => failed += 1,
                }
                // Nobody waits any more: another question, or not on screen.
                if tx.send_blocking(r).is_err() {
                    return;
                }
                let rest = match failed {
                    // An answer at once, without waiting, is no reason to spin.
                    0 => Duration::from_millis(150),
                    n => Duration::from_secs(1 << n.min(4)),
                };
                std::thread::sleep(rest);
                if tx.is_closed() {
                    return;
                }
            }
        });
    if let Err(e) = started {
        return arrived(v, of, Err(e.to_string()), cx);
    }
    let Some(l) = v.pages.changes.looks.get_mut(&of) else {
        return;
    };
    l.follow = Some(cx.spawn(async move |this, cx| {
        while let Ok(r) = rx.recv().await {
            if this.update(cx, |v, cx| arrived(v, of, r, cx)).is_err() {
                break;
            }
        }
    }));
}

fn arrived(v: &mut MainView, of: ReviewOf, r: Result<Review, String>, cx: &mut Context<MainView>) {
    let Some(l) = v.pages.changes.looks.get_mut(&of) else {
        return;
    };
    let nothing = matches!(&r, Ok(r) if r.same) && l.failed.is_none() && !l.stale;
    l.arrive(r);
    if !nothing {
        colour(v, of, cx);
        cx.notify();
    }
}

/// Call the service and wait. Not on the window's thread.
fn call<T: DeserializeOwned>(method: &str, params: &impl Serialize) -> Result<T, String> {
    let r = Client::connect_default().and_then(|mut c| c.call(method, params));
    r.map_err(|e| {
        let e = e.plain();
        match e.contains("unknown method") {
            true => {
                "The background service is an older version. Restart it to see changes here.".into()
            }
            false => e,
        }
    })
}

/// Call the service, then go on with its answer.
fn ask<T: DeserializeOwned + Send + 'static>(
    v: &mut MainView,
    of: ReviewOf,
    method: &'static str,
    params: impl Serialize + Send + 'static,
    then: impl FnOnce(&mut MainView, Result<T, String>, &mut Context<MainView>) + 'static,
    cx: &mut Context<MainView>,
) {
    if v.model.demo {
        let json = serde_json::to_value(&params).unwrap_or_default();
        let r = v.pages.changes.demo.answer(method, json);
        let r = r.and_then(|a| serde_json::from_value(a).map_err(|e| e.to_string()));
        then(v, r, cx);
        if let Some(l) = v.pages.changes.looks.get_mut(&of) {
            l.follow = None;
        }
        return cx.notify();
    }
    let (tx, rx) = async_channel::bounded(1);
    let started = std::thread::Builder::new()
        .name("mellifer-review-act".into())
        .spawn(move || {
            let _ = tx.send_blocking(call::<T>(method, &params));
        });
    if let Err(e) = started {
        return then(v, Err(e.to_string()), cx);
    }
    cx.spawn(async move |this, cx| {
        let r = rx.recv().await;
        let r = r.unwrap_or_else(|_| Err("The background service didn’t answer.".into()));
        let _ = this.update(cx, |v, cx| {
            then(v, r, cx);
            cx.notify();
        });
    })
    .detach();
}

// ------------------------------------------------------------ who and where

/// The chat a review is about.
struct Chat {
    key: String,
    project: Id,
    kind: SessionKind,
    title: String,
    working: bool,
}

fn chat(v: &MainView, of: ReviewOf) -> Option<Chat> {
    let ReviewOf::Session(id) = of else {
        return None;
    };
    if v.model.demo {
        return Some(Chat {
            key: String::new(),
            project: 0,
            kind: SessionKind::Claude,
            title: "Fix the token check".into(),
            working: false,
        });
    }
    let all = &v.model.fleet.as_deref()?.projects;
    let (p, s) = all
        .iter()
        .find_map(|p| Some((p, p.sessions.iter().find(|s| s.id == id)?)))?;
    Some(Chat {
        key: crate::projects::session_key(id, s.kind),
        project: p.project.id,
        kind: s.kind,
        title: s.title.clone(),
        working: s.state == SessionState::Working,
    })
}

/// Who wrote it, for sentences.
fn writer(v: &MainView, of: ReviewOf) -> &'static str {
    match chat(v, of) {
        Some(c) => crate::projects::agent_label(c.kind),
        None => "The crew",
    }
}

/// Where the files are.
fn src(v: &MainView, of: ReviewOf) -> Option<FilesSrc> {
    match of {
        ReviewOf::Session(_) => {
            let p = chat(v, of)?.project;
            let all = &v.model.fleet.as_deref()?.projects;
            let p = all.iter().find(|x| x.project.id == p)?;
            let s = p.sessions.iter().find(|s| of == ReviewOf::Session(s.id));
            Some(crate::copies::files_of(&p.project, s))
        }
        ReviewOf::Goal(id) => {
            let (crew, g) = goal(v, id)?;
            Some(FilesSrc::Branch {
                repo: crew.repo.clone(),
                branch: g.branch.clone()?,
            })
        }
    }
}

fn goal(v: &MainView, id: Id) -> Option<(&mellifer_core::Crew, &mellifer_core::Goal)> {
    let all = &v.model.live.as_deref()?.crews;
    all.iter().find_map(|c| {
        let g = c.goals.iter().find(|g| g.goal.id == id)?;
        Some((&c.crew, &g.goal))
    })
}

/// The box it is on, for what is said when it doesn't answer.
fn on_box(v: &MainView, of: ReviewOf) -> Option<String> {
    match src(v, of)? {
        FilesSrc::Box { name, .. } => Some(name),
        _ => None,
    }
}

/// Show the demo a `git diff` of the size to measure.
#[cfg(feature = "bench")]
pub fn load(v: &mut MainView, diff: &str, cx: &mut Context<MainView>) {
    v.pages.changes.looks.clear();
    v.pages.changes.demo = demo::Service::load(diff);
    v.go(Page::Changes, cx);
}

/// What the bench scrolls.
#[cfg(feature = "bench")]
pub fn list_of(v: &MainView) -> Option<ListState> {
    let l = v.pages.changes.looks.get(&front(v)?)?;
    Some(l.list.clone())
}

/// The page of a goal, or the demo's.
pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    match page_of(v) {
        Some(of) => frame::render(v, of, cx),
        None => frame::nothing(
            "Nothing to read here",
            "Open the changes from a chat, or from a goal that has a branch.",
        ),
    }
}

/// The tab of a chat.
pub fn tab(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let key = v.model.selected.as_deref();
    match key.and_then(|k| of_key(v, k)) {
        Some(of) => frame::render(v, of, cx),
        None => frame::nothing(
            "No changes to read yet",
            "They are shown for a chat, and for a crew’s goal once its work is put together.",
        ),
    }
}

/// What the page is about, for its title.
fn title(v: &MainView, of: ReviewOf) -> SharedString {
    match of {
        ReviewOf::Goal(id) => goal(v, id).map_or("Goal".into(), |(_, g)| {
            g.text.lines().next().unwrap_or_default().to_string().into()
        }),
        ReviewOf::Session(_) => chat(v, of).map(|c| c.title).unwrap_or_default().into(),
    }
}

/// For the demo service: any value as it goes over the wire.
fn wire(v: impl Serialize) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

/// Give the window's own things to a new text box: not used in a frame.
fn text_input(
    say: &str,
    text: String,
    window: &mut Window,
    cx: &mut Context<MainView>,
) -> Entity<InputState> {
    use gpui::AppContext;
    let say = say.to_string();
    let i = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(say)
            .default_value(text)
    });
    i.update(cx, |i, cx| i.focus(window, cx));
    i
}
