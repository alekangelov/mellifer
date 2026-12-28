//! The session page's tabs and split panes. Every project (or crew, or
//! machine) keeps its own; layout.rs holds them as data.
//!
//! Most of the app works on "the selected session": `MainView.model`, `input`,
//! `tab` and so on. Those fields always hold one pane's state, the *loaded*
//! one, and the other panes on screen wait in a [`Slot`]. `in_pane` loads
//! another pane for as long as a closure runs; between events the loaded pane
//! is the focused one. So code that knows nothing of panes still acts on the
//! right one.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::rc::Rc;

use gpui::{
    AnyElement, AppContext, Bounds, ClickEvent, Context, Div, DragMoveEvent, Empty, Entity,
    Focusable, InteractiveElement, IntoElement, MouseButton, MouseMoveEvent, ParentElement, Pixels,
    Render, SharedString, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, Window,
    canvas, div, prelude::FluentBuilder, relative,
};
use gpui_component::input::TextareaState;
use mellifer_core::SessionKind;
use serde::{Deserialize, Serialize};

use mellifer_ui::{Dot, c, ca, color::*, icon, px, rd, text};

use crate::context::{Item, RightClick, item};
use crate::editor::TAB_EDITOR;
use crate::layout::{MAX_PANES, Node, Pane, Space, Tab, Zone};
use crate::live::Backend;
use crate::model::{HOST_KEY, Model, SessionRow, SessionView};
use crate::pages::changes::TAB_CHANGES;
use crate::pages::{self, Page};
use crate::parts::What;
use crate::tabs::{TAB_BROWSER, TAB_HISTORY, TAB_TERMINAL};
use crate::term::Held;
use crate::view::{Act, MainView};

pub const TAB_CHAT: usize = 0;
/// An empty tab, which asks what to open.
pub const TAB_NEW: usize = 5;

/// What a pane on screen keeps while another one is loaded.
pub struct Slot {
    model: Model,
    backend: Backend,
    input: Entity<TextareaState>,
    comp: crate::composer::State,
    chat_agent: SessionKind,
    feed_scroll: crate::feed::Feed,
    motion: crate::motion::State,
    insp: crate::inspect::State,
    want: Option<String>,
    acts: Vec<Act>,
    composer_err: Option<String>,
    placeholder: String,
    tab: usize,
    view: crate::tabs::PaneTabs,
    shown: Option<u64>,
}

#[derive(Default)]
pub struct State {
    /// By project key. The one on screen is `scope`.
    spaces: HashMap<String, Space>,
    /// Empty until the first selection arrives.
    scope: String,
    /// The loaded pane.
    pub(crate) cur: u64,
    /// The tab the loaded state shows.
    shown: Option<u64>,
    /// The other panes on screen.
    slots: HashMap<u64, Slot>,
    /// Slots no pane uses, for the next one.
    spare: Vec<Slot>,
    /// Inside `in_pane`.
    depth: usize,
    last_id: u64,
    /// The divider being dragged, and the room its two parts share.
    drag: Option<(u64, bool, Bounds<Pixels>)>,
    /// Where the dragged tab would land.
    over: Option<(u64, Zone)>,
    /// The inspector, once the user said so. Otherwise it makes room for panes
    /// side by side.
    inspector: Option<bool>,
    /// What the sessions looked like when they were last on screen.
    seen: Vec<(String, Seen)>,
    /// What the file says, to write it only when something changed.
    saved: Option<Saved>,
    /// Read from the file, and not yet compared with what still exists.
    unchecked: bool,
    /// Tabs of what was deleted, while that can be undone.
    hidden: Vec<Hidden>,
}

/// The tabs before and after something was deleted.
struct Hidden {
    seq: u64,
    keys: Vec<String>,
    before: HashMap<String, Space>,
    after: HashMap<String, Space>,
}

/// Undo of a deletion. A project nobody touched since looks as it did before;
/// in the others the tabs go back to their pane, or the focused one.
fn bring_back(now: &mut HashMap<String, Space>, h: Hidden) {
    let ours = |t: &Tab| t.key.as_ref().is_some_and(|k| h.keys.contains(k));
    for (scope, old) in h.before {
        if !old.tabs().any(ours) {
            continue;
        }
        match now.get_mut(&scope) {
            Some(s) if h.after.get(&scope) != Some(&*s) => {
                for t in old.tabs().filter(|t| ours(t)) {
                    let was = old.pane_of(t.id).filter(|p| s.pane(*p).is_some());
                    let pane = was.unwrap_or(s.focus);
                    s.open(pane, t.clone(), false);
                }
            }
            _ => {
                now.insert(scope, old);
            }
        }
    }
}

/// A session as it was last drawn, so that going back to it doesn't start
/// with an empty pane.
#[derive(Default)]
struct Seen {
    session: Option<SessionView>,
    tree: Option<std::sync::Arc<crate::model::Tree>>,
    files: Vec<crate::model::FileRow>,
    files_root: String,
}
const SEEN: usize = 12;

/// The tabs file, in Mellifer's home.
const FILE: &str = "app-tabs.json";

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
struct Saved {
    scope: String,
    spaces: HashMap<String, Space>,
    /// The shells that go on on a box, by their key in `Terms`.
    #[serde(default)]
    shells: BTreeMap<String, Held>,
}

impl Saved {
    fn read(path: &Path) -> Option<Saved> {
        let t = std::fs::read_to_string(path).ok()?;
        let mut s: Saved = serde_json::from_str(&t).ok()?;
        s.spaces.retain(|_, s| s.is_sound());
        s.spaces.contains_key(&s.scope).then_some(s)
    }
}

/// Whether the session `key` still exists. Only asked with a full status.
fn exists(m: &Model, key: &str) -> bool {
    let (Some(live), Some(fleet)) = (m.live.as_deref(), m.fleet.as_deref()) else {
        return true;
    };
    if key == HOST_KEY {
        return true;
    }
    if let Some(n) = key.strip_prefix("box:") {
        return fleet.find(n).is_some();
    }
    if let Some(n) = key.strip_prefix("crew:") {
        return live.crews.iter().any(|c| c.crew.name == n);
    }
    let of_project = |p: &mellifer_protocol::ProjectView| {
        crate::projects::project_key(p.project.id) == key
            || p.sessions
                .iter()
                .any(|s| crate::projects::session_key(s.id, s.kind) == key)
    };
    fleet.projects.iter().any(of_project) || scope_of(m, key).is_some_and(|s| s != key)
}

/// A tab being dragged.
struct Dragged {
    tab: u64,
    label: SharedString,
}

struct DragLabel(SharedString);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .h(px(32.))
            .px(px(12.))
            .flex()
            .items_center()
            .rounded(rd(8.))
            .bg(c(HI))
            .border_1()
            .border_color(c(BORDER_STRONG))
            .child(text(self.0.clone(), 13., INK).whitespace_nowrap())
    }
}

/// The tab a click on `key` in the sidebar opens.
fn home(key: &str) -> usize {
    if key.starts_with("term:") {
        TAB_TERMINAL
    } else {
        TAB_CHAT
    }
}

fn is_machine(key: &str) -> bool {
    key == HOST_KEY || key.starts_with("box:")
}

/// Which project's tabs the session `key` belongs to: the project, crew or
/// machine. `None` when it isn't known (yet).
fn scope_of(m: &Model, key: &str) -> Option<String> {
    if ["project:", "crew:", "box:"]
        .iter()
        .any(|p| key.starts_with(p))
        || key == HOST_KEY
    {
        return Some(key.to_string());
    }
    let rows = m.boxes.iter().flat_map(|b| &b.projects);
    for p in rows {
        if p.sessions.iter().any(|s| s.key == key) {
            // The demo's projects have no key.
            return Some(p.key.clone().unwrap_or_else(|| format!("demo:{}", p.name)));
        }
    }
    // An older run the sidebar no longer lists.
    let id: i64 = key.strip_prefix("run:")?.parse().ok()?;
    let crews = &m.live.as_deref()?.crews;
    let cv = crews
        .iter()
        .find(|cv| cv.goals.iter().any(|g| g.runs.iter().any(|r| r.id == id)))?;
    Some(format!("crew:{}", cv.crew.name))
}

fn row<'a>(m: &'a Model, key: &str) -> Option<&'a SessionRow> {
    let rows = m.boxes.iter().flat_map(|b| &b.projects);
    rows.flat_map(|p| &p.sessions).find(|s| s.key == key)
}

fn swap(v: &mut MainView, s: &mut Slot) {
    use std::mem::swap;
    swap(&mut v.model, &mut s.model);
    swap(&mut v.backend, &mut s.backend);
    swap(&mut v.input, &mut s.input);
    swap(&mut v.comp, &mut s.comp);
    // Drafts and what the agents offer belong to the window.
    v.comp.trade_shared(&mut s.comp);
    swap(&mut v.chat_agent, &mut s.chat_agent);
    swap(&mut v.feed_scroll, &mut s.feed_scroll);
    swap(&mut v.motion, &mut s.motion);
    swap(&mut v.insp, &mut s.insp);
    swap(&mut v.want, &mut s.want);
    swap(&mut v.acts, &mut s.acts);
    swap(&mut v.composer_err, &mut s.composer_err);
    swap(&mut v.placeholder, &mut s.placeholder);
    swap(&mut v.tab, &mut s.tab);
    swap(&mut v.stabs.pane, &mut s.view);
    swap(&mut v.panes.shown, &mut s.shown);
}

// ------------------------------------------------------------------ state

impl MainView {
    fn space(&self) -> Option<&Space> {
        self.panes.spaces.get(&self.panes.scope)
    }

    fn space_mut(&mut self) -> Option<&mut Space> {
        self.panes.spaces.get_mut(&self.panes.scope)
    }

    fn next_id(&mut self) -> u64 {
        self.panes.last_id += 1;
        self.panes.last_id
    }

    fn front(&self) -> Option<&Tab> {
        self.space()?.pane(self.panes.cur).map(Pane::front)
    }

    /// The loaded pane.
    pub(crate) fn pane_id(&self) -> u64 {
        self.panes.cur
    }

    /// The loaded pane is the one the user is in.
    pub(crate) fn pane_focused(&self) -> bool {
        self.space().is_none_or(|s| s.focus == self.panes.cur)
    }

    /// A tab of this kind is on screen, in any pane.
    pub(crate) fn tab_visible(&self, kind: usize) -> bool {
        self.page == Page::Session
            && self
                .space()
                .is_some_and(|s| s.panes.iter().any(|p| p.front().kind == kind))
    }

    /// The panes on screen, the one drawn longest ago first.
    pub(crate) fn next_first(&mut self) -> Vec<u64> {
        let mut all = self.panes_on_screen();
        all.sort_by_cached_key(|p| self.in_pane(*p, |v| v.motion.drawn()).flatten());
        all
    }

    /// The panes with a tab of this kind in front.
    pub(crate) fn panes_with(&self, kind: usize) -> Vec<u64> {
        let all = self.space().into_iter().flat_map(|s| &s.panes);
        all.filter(|p| p.front().kind == kind)
            .map(|p| p.id)
            .collect()
    }

    /// The first tab, before anything is selected.
    pub(crate) fn start_panes(&mut self) {
        let file = mellifer_protocol::home_dir().join(FILE);
        if let Some(s) = (!self.model.demo).then(|| Saved::read(&file)).flatten() {
            let ids = s.spaces.values().map(Space::last_id);
            self.panes.last_id = ids.max().unwrap_or_default();
            self.panes.cur = s.spaces[&s.scope].focus;
            self.panes.scope = s.scope.clone();
            self.panes.spaces = s.spaces.clone();
            self.stabs.terms.held = s.shells.clone();
            self.panes.saved = Some(s);
            self.panes.unchecked = true;
            return;
        }
        let (pane, id) = (self.next_id(), self.next_id());
        let tab = Tab {
            id,
            ..Tab::default()
        };
        self.panes.cur = pane;
        self.panes
            .spaces
            .insert(String::new(), Space::new(pane, tab));
        self.adopt();
    }

    /// Give the first tabs to the session the backend picked at the start.
    pub(crate) fn adopt(&mut self) {
        if !self.panes.scope.is_empty() || self.want.is_some() {
            return;
        }
        let Some(key) = self.model.selected.clone() else {
            return;
        };
        let Some(scope) = scope_of(&self.model, &key) else {
            return;
        };
        let Some(mut space) = self.panes.spaces.remove("") else {
            return;
        };
        for t in space.panes.iter_mut().flat_map(|p| &mut p.tabs) {
            t.key = Some(key.clone());
            if t.kind == TAB_CHAT {
                t.kind = home(&key);
            }
        }
        self.panes.spaces.insert(scope.clone(), space);
        self.panes.scope = scope;
        self.panes.shown = None;
    }

    /// Close the tabs from last time whose session was deleted meanwhile.
    fn check_saved(&mut self, cx: &mut Context<Self>) {
        if !self.panes.unchecked || self.model.live.is_none() || self.model.fleet.is_none() {
            return;
        }
        self.panes.unchecked = false;
        let m = &self.model;
        let keys = self.panes.spaces.values().flat_map(Space::tabs);
        let gone: std::collections::HashSet<String> = keys
            .filter_map(|t| t.key.clone())
            .filter(|k| !exists(m, k))
            .collect();
        let scope = self.panes.scope.clone();
        let here = exists(m, &scope);
        let lost: Vec<String> = self.panes.spaces.keys().cloned().collect();
        let lost = lost.into_iter().filter(|s| *s != scope && !exists(m, s));
        for s in lost.collect::<Vec<_>>() {
            self.panes.spaces.remove(&s);
        }
        if !here {
            self.enter(HOST_KEY.into(), HOST_KEY, cx);
            self.panes.spaces.remove(&scope);
        }
        self.close_where(|t| t.key.as_ref().is_some_and(|k| gone.contains(k)), cx);
        // Their shells on a box don't end by themselves.
        let held = self.stabs.terms.held.keys();
        let left: Vec<String> = held
            .filter(|k| !exists(&self.model, crate::term::session_of(k)))
            .cloned()
            .collect();
        for k in left {
            self.stabs.terms.close(&k);
        }
    }

    /// Keep the tabs for the next start.
    fn save_panes(&mut self) {
        // A divider on the move changes every frame.
        if self.model.demo || self.panes.scope.is_empty() || self.panes.drag.is_some() {
            return;
        }
        let same = self.panes.saved.as_ref().is_some_and(|s| {
            s.scope == self.panes.scope
                && s.spaces == self.panes.spaces
                && s.shells == self.stabs.terms.held
        });
        if same {
            return;
        }
        let now = Saved {
            scope: self.panes.scope.clone(),
            spaces: self.panes.spaces.clone(),
            shells: self.stabs.terms.held.clone(),
        };
        // Files aren't reopened, so neither is their tab.
        let mut file = now.clone();
        for s in file.spaces.values_mut() {
            while let Some(id) = s.find(s.focus, |t| t.kind == TAB_EDITOR) {
                if !s.close(id)
                    && let Some(t) = s.tab_mut(id)
                {
                    t.kind = TAB_NEW;
                }
            }
        }
        self.panes.saved = Some(now);
        let path = mellifer_protocol::home_dir().join(FILE);
        let text = serde_json::to_string(&file).unwrap_or_default();
        if let Err(e) = std::fs::write(&path, text) {
            eprintln!("mellifer: couldn't save the open tabs: {e}");
        }
    }

    /// Put the session on screen aside and show what is known of `key`.
    pub(crate) fn recall(&mut self, key: &str) {
        let m = &mut self.model;
        let old = Seen {
            session: m.session.take(),
            tree: m.tree.take(),
            files: std::mem::take(&mut m.files),
            files_root: std::mem::take(&mut m.files_root),
        };
        let seen = &mut self.panes.seen;
        if let Some(k) = m.selected.clone().filter(|_| old.session.is_some()) {
            seen.retain(|(s, _)| *s != k);
            seen.push((k, old));
            if seen.len() > SEEN {
                seen.remove(0);
            }
        }
        if let Some(i) = seen.iter().position(|(s, _)| s == key) {
            let s = seen.remove(i).1;
            m.session = s.session;
            m.tree = s.tree;
            m.files = s.files;
            m.files_root = s.files_root;
        }
    }

    fn load(&mut self, pane: u64) -> bool {
        if pane == self.panes.cur {
            return true;
        }
        let Some(mut s) = self.panes.slots.remove(&pane) else {
            return false;
        };
        swap(self, &mut s);
        let old = std::mem::replace(&mut self.panes.cur, pane);
        self.panes.slots.insert(old, s);
        true
    }

    /// Run `f` with `pane` loaded. `None` if it isn't on screen.
    pub(crate) fn in_pane<R>(&mut self, pane: u64, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        let before = self.panes.cur;
        if !self.load(pane) {
            return None;
        }
        self.panes.depth += 1;
        let r = f(self);
        self.panes.depth -= 1;
        let back = match self.space() {
            // `f` may have moved the focus.
            Some(s) if self.panes.depth == 0 => s.focus,
            _ => before,
        };
        self.load(back);
        Some(r)
    }

    /// The pane whose message box is `input`.
    pub(crate) fn pane_of_input(&self, input: &Entity<TextareaState>) -> Option<u64> {
        if self.input == *input {
            return Some(self.panes.cur);
        }
        let mut all = self.panes.slots.iter();
        all.find(|(_, s)| s.input == *input).map(|(id, _)| *id)
    }

    /// The session in front in `pane`.
    pub(crate) fn key_in(&self, pane: u64) -> Option<String> {
        self.space()?.pane(pane)?.front().key.clone()
    }

    pub(crate) fn panes_on_screen(&self) -> Vec<u64> {
        self.space().map(|s| s.root.leaves()).unwrap_or_default()
    }

    pub(crate) fn focus_pane(&mut self, pane: u64) {
        if let Some(s) = self.space_mut()
            && s.pane(pane).is_some()
        {
            s.focus = pane;
        }
        self.load(pane);
    }

    /// Remember where the user was in the tab that goes to the back.
    fn store(&mut self) {
        let Some(id) = self.panes.shown else { return };
        let (served, turn) = (self.stabs.browser.sel, self.stabs.hist_sel);
        if let Some(t) = self.panes.spaces.values_mut().find_map(|s| s.tab_mut(id)) {
            t.served = served;
            t.turn = turn;
        }
    }

    /// Make the loaded state show the tab in front of its pane.
    fn follow(&mut self, cx: &mut Context<Self>) {
        // The pane was closed: go to the one that has the focus now.
        if self
            .space()
            .is_some_and(|s| s.pane(self.panes.cur).is_none())
        {
            let focus = self.space().map_or(0, |s| s.focus);
            if !self.load(focus) {
                self.store();
                self.panes.cur = focus;
                self.panes.shown = None;
            }
        }
        let Some(t) = self.front().cloned() else {
            return;
        };
        cx.notify();
        if self.panes.shown == Some(t.id) {
            return;
        }
        self.store();
        self.panes.shown = Some(t.id);
        self.tab = t.kind;
        if let Some(k) = t.key.filter(|k| self.model.selected.as_ref() != Some(k)) {
            self.show_key(k, cx);
        }
        crate::tabs::settle_selection(self);
        self.stabs.box_term = t.on_box;
        self.stabs.shell = t.shell;
        self.stabs.browser.sel = t.served;
        self.stabs.hist_sel = t.turn;
        self.stabs.focus_term = t.kind == TAB_TERMINAL && self.pane_focused();
    }

    /// Put a slot away. Its draft and unanswered commands stay.
    fn shelve(&mut self, mut s: Slot, cx: &mut Context<Self>) {
        s.backend.set_paused(true);
        let text = s.input.read(cx).value().to_string();
        self.comp.keep_draft(&mut s.comp, text);
        self.acts.append(&mut s.acts);
        s.shown = None;
        self.panes.spare.push(s);
    }

    fn new_slot(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Slot {
        let backend = self.backend.beside();
        Slot {
            model: backend.snapshot(),
            backend,
            input: Self::message_input(window, cx),
            comp: crate::composer::State::beside(),
            chat_agent: self.chat_agent,
            feed_scroll: Default::default(),
            motion: Default::default(),
            insp: Default::default(),
            want: None,
            acts: Vec::new(),
            composer_err: None,
            placeholder: String::new(),
            tab: TAB_CHAT,
            view: Default::default(),
            shown: None,
        }
    }

    /// Start of a frame: every pane of the layout gets its state, and shows
    /// its front tab.
    pub(crate) fn settle_panes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.check_saved(cx);
        self.follow(cx);
        let on = self.panes_on_screen();
        let gone: Vec<u64> = self.panes.slots.keys().copied().collect();
        for id in gone.into_iter().filter(|id| !on.contains(id)) {
            if let Some(s) = self.panes.slots.remove(&id) {
                self.shelve(s, cx);
            }
        }
        for id in on {
            if id != self.panes.cur && !self.panes.slots.contains_key(&id) {
                let s = match self.panes.spare.pop() {
                    Some(s) => s,
                    None => self.new_slot(window, cx),
                };
                s.backend.set_paused(false);
                self.panes.slots.insert(id, s);
            }
            self.in_pane(id, |v| v.follow(cx));
        }
        if let Some(f) = self.space().map(|s| s.focus) {
            self.load(f);
        }
        self.save_panes();
    }

    /// Go to the tabs of `scope`, with one for `key` if it has none yet.
    fn enter(&mut self, scope: String, key: &str, cx: &mut Context<Self>) {
        self.store();
        for s in std::mem::take(&mut self.panes.slots).into_values() {
            self.shelve(s, cx);
        }
        if !self.panes.spaces.contains_key(&scope) {
            let (pane, id) = (self.next_id(), self.next_id());
            let tab = Tab {
                id,
                kind: home(key),
                key: Some(key.to_string()),
                ..Tab::default()
            };
            self.panes
                .spaces
                .insert(scope.clone(), Space::new(pane, tab));
        }
        self.panes.scope = scope;
        self.panes.spaces.remove("");
        self.panes.cur = self.space().map_or(0, |s| s.focus);
        self.panes.shown = None;
    }

    /// Show the session `key`: the tab that has it, else a new one.
    pub(crate) fn select(&mut self, key: String, cx: &mut Context<Self>) {
        // A session made a moment ago isn't listed yet: it belongs here.
        let scope = scope_of(&self.model, &key).filter(|s| *s != self.panes.scope);
        if let Some(scope) = scope {
            self.enter(scope, &key, cx);
        }
        let kind = home(&key);
        self.open_tab(
            Tab {
                kind,
                key: Some(key),
                ..Tab::default()
            },
            cx,
        );
        self.feed_scroll.scroll_to_bottom();
    }

    /// A click on a project in the sidebar: back to its tabs as they were.
    /// `false` if it has none, or is already on screen.
    pub(crate) fn back_to_project(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if self.panes.scope == key || !self.panes.spaces.contains_key(key) {
            return false;
        }
        self.enter(key.to_string(), key, cx);
        self.follow(cx);
        true
    }

    /// Show another view of the selected session.
    pub(crate) fn set_tab(&mut self, kind: usize, cx: &mut Context<Self>) {
        self.open_tab(
            Tab {
                kind,
                key: self.model.selected.clone(),
                turn: self.stabs.hist_sel,
                ..Tab::default()
            },
            cx,
        );
    }

    /// Bring the tab like `tab` to the front, or open it.
    pub(crate) fn open_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        let cur = self.panes.cur;
        // The editor holds every open file, so one is enough.
        let same = |t: &Tab| {
            t.kind == tab.kind
                && (t.kind == TAB_EDITOR || (t.key == tab.key && t.on_box == tab.on_box))
        };
        self.store();
        if let Some(space) = self.space_mut()
            && let Some(id) = space.find(cur, same)
        {
            space.show(id);
            let focus = space.focus;
            if tab.kind == TAB_HISTORY
                && let Some(t) = space.tab_mut(id)
            {
                t.turn = tab.turn;
            }
            if self.load(focus) {
                self.follow(cx);
                if tab.kind == TAB_HISTORY {
                    self.stabs.hist_sel = tab.turn;
                }
            }
            self.stabs.focus_term = tab.kind == TAB_TERMINAL;
            cx.notify();
            return;
        }
        self.add_tab(tab, cx);
    }

    /// Open `tab` in the loaded pane even if there is one like it.
    fn add_tab(&mut self, mut tab: Tab, cx: &mut Context<Self>) {
        tab.id = self.next_id();
        // A chat takes the place of the empty one it was written in.
        let replace = self.front().is_some_and(|t| {
            let blank = t.key.as_deref().is_some_and(|k| k.starts_with("project:"));
            t.kind == TAB_NEW || (t.kind == TAB_CHAT && blank && tab.kind == TAB_CHAT)
        });
        let cur = self.panes.cur;
        if let Some(s) = self.space_mut() {
            s.open(cur, tab, replace);
        }
        self.follow(cx);
    }

    /// An empty chat in the loaded pane, even if another pane has one too.
    fn blank_chat_here(&mut self, project: i64, cx: &mut Context<Self>) {
        self.add_tab(
            Tab {
                kind: TAB_CHAT,
                key: Some(crate::projects::project_key(project)),
                ..Tab::default()
            },
            cx,
        );
    }

    /// An empty tab in `pane`, about the session it shows.
    fn blank_tab(&mut self, pane: u64, cx: &mut Context<Self>) {
        self.focus_pane(pane);
        let key = self.model.selected.clone();
        self.add_tab(
            Tab {
                kind: TAB_NEW,
                key,
                ..Tab::default()
            },
            cx,
        );
    }

    /// Before the panes change size: conversations that show their end keep
    /// showing it.
    fn hold_ends(&mut self) {
        for pane in self.panes_on_screen() {
            self.in_pane(pane, |v| {
                let f = &v.feed_scroll;
                if f.max_offset().y + f.offset().y < px(60.) {
                    f.scroll_to_bottom();
                }
            });
        }
    }

    /// Divide the pane the user is in.
    pub(crate) fn split_pane(&mut self, zone: Zone, cx: &mut Context<Self>) {
        let (id, pane, split) = (self.next_id(), self.next_id(), self.next_id());
        let cur = self.panes.cur;
        let tab = Tab {
            id,
            kind: TAB_NEW,
            key: self.model.selected.clone(),
            ..Tab::default()
        };
        self.hold_ends();
        let done = self
            .space_mut()
            .is_some_and(|s| s.split(cur, pane, split, zone, tab));
        if !done {
            self.no_room();
        }
        // The new pane gets its state, and is loaded, before the next frame.
        cx.notify();
    }

    /// What the first part of the newest split keeps.
    #[cfg(feature = "bench")]
    pub(crate) fn share_last(&mut self, share: f32) {
        if let Some(s) = self.space_mut() {
            s.resize(s.last_id(), share);
        }
    }

    /// `--split`: `n` panes more, each with another view.
    pub(crate) fn start_split(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        for i in 0..n {
            let zone = if i % 2 == 0 {
                Zone::Right
            } else {
                Zone::Bottom
            };
            self.split_pane(zone, cx);
            self.settle_panes(window, cx);
            if let Some(kind) = [TAB_TERMINAL, TAB_BROWSER, TAB_HISTORY].get(i) {
                self.another(*kind, cx);
            }
        }
    }

    fn no_room(&mut self) {
        crate::toast::push(
            self,
            format!("{MAX_PANES} panes is the most there is room for"),
        );
    }

    fn show_tab(&mut self, tab: u64, cx: &mut Context<Self>) {
        self.store();
        let Some(space) = self.space_mut() else {
            return;
        };
        space.show(tab);
        let focus = space.focus;
        self.load(focus);
        self.follow(cx);
    }

    /// Give the keyboard to the tab in front.
    fn focus_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == TAB_TERMINAL {
            self.stabs.focus_term = true;
        } else {
            self.focus_page(window, cx);
        }
    }

    pub(crate) fn close_tab(&mut self, tab: u64, cx: &mut Context<Self>) {
        self.take_tab(tab, false, cx);
    }

    /// `keep` its shell running: the tab may come back.
    fn take_tab(&mut self, tab: u64, keep: bool, cx: &mut Context<Self>) {
        self.store();
        let Some(t) = self.space().and_then(|s| s.tabs().find(|t| t.id == tab)) else {
            return;
        };
        let t = t.clone();
        // Shells opened with a tab end with it: nothing else leads to them.
        // The session's first one, and terminals in the sidebar, live on.
        if !keep && t.kind == TAB_TERMINAL && t.shell > 0 {
            self.stabs.terms.close(&crate::tabs::tab_key(&t));
        }
        let closed = self.space_mut().is_some_and(|s| s.close(tab));
        if !closed {
            // The last one: an empty chat, or the crew's, stays.
            let scope = self.panes.scope.clone();
            let key = if scope.starts_with("demo:") {
                t.key.clone()
            } else {
                Some(scope)
            };
            if t.kind == TAB_CHAT && (t.key.is_none() || t.key == key) {
                return;
            }
            let new = Tab {
                id: self.next_id(),
                key,
                ..Tab::default()
            };
            if let Some(s) = self.space_mut() {
                let pane = s.focus;
                s.open(pane, new, true);
            }
        }
        self.follow(cx);
    }

    /// End the shell `key`, and close the tabs that show it.
    pub(crate) fn end_terminal(&mut self, key: &str, cx: &mut Context<Self>) {
        self.stabs.terms.close(key);
        self.close_where(
            |t| t.kind == TAB_TERMINAL && crate::tabs::tab_key(t) == key,
            cx,
        );
    }

    /// Close every tab `gone` accepts, in every project.
    fn close_where(&mut self, gone: impl Fn(&Tab) -> bool, cx: &mut Context<Self>) {
        let here = self.panes.scope.clone();
        let scopes: Vec<String> = self.panes.spaces.keys().cloned().collect();
        for scope in scopes {
            let ids: Vec<u64> = self.panes.spaces[&scope]
                .tabs()
                .filter(|t| gone(t))
                .map(|t| t.id)
                .collect();
            for id in ids {
                if scope == here {
                    self.take_tab(id, true, cx);
                } else if let Some(s) = self.panes.spaces.get_mut(&scope)
                    && !s.close(id)
                {
                    // Nothing left there: it starts over when it is opened.
                    self.panes.spaces.remove(&scope);
                    break;
                }
            }
        }
    }

    /// Every tab of the project on screen is of the session `key`.
    pub(crate) fn only_tabs_of(&self, key: &str) -> bool {
        self.space()
            .is_some_and(|s| s.tabs().all(|t| t.key.as_deref() == Some(key)))
    }

    /// `keys` were deleted, and that can still be undone (`seq`).
    pub(crate) fn hide_tabs(&mut self, seq: u64, keys: Vec<String>, cx: &mut Context<Self>) {
        self.store();
        let before = self.panes.spaces.clone();
        self.drop_tabs(&keys, cx);
        self.panes.hidden.push(Hidden {
            seq,
            keys,
            before,
            after: self.panes.spaces.clone(),
        });
    }

    pub(crate) fn bring_back_tabs(&mut self, seq: u64) {
        let Some(ix) = self.panes.hidden.iter().position(|h| h.seq == seq) else {
            return;
        };
        self.store();
        let h = self.panes.hidden.remove(ix);
        bring_back(&mut self.panes.spaces, h);
    }

    /// It can't be undone any more.
    pub(crate) fn keep_hidden(&mut self, seq: u64) {
        self.panes.hidden.retain(|h| h.seq != seq);
    }

    /// `keys` are gone for good, and their shells with them.
    pub(crate) fn forget_tabs(&mut self, keys: &[String], cx: &mut Context<Self>) {
        for k in keys {
            self.stabs.terms.close_all(k);
        }
        self.drop_tabs(keys, cx);
    }

    fn drop_tabs(&mut self, keys: &[String], cx: &mut Context<Self>) {
        // A project takes all its tabs along.
        if keys.contains(&self.panes.scope) {
            self.select(HOST_KEY.into(), cx);
        }
        self.panes.spaces.retain(|scope, _| !keys.contains(scope));
        self.close_where(|t| t.key.as_ref().is_some_and(|k| keys.contains(k)), cx);
    }

    /// The last file was closed.
    pub(crate) fn close_editor(&mut self, cx: &mut Context<Self>) {
        self.close_where(|t| t.kind == TAB_EDITOR, cx);
    }

    fn drop_tab(&mut self, tab: u64, pane: u64, zone: Zone, cx: &mut Context<Self>) {
        self.panes.over = None;
        self.hold_ends();
        self.store();
        let (new, split) = (self.next_id(), self.next_id());
        let full = self.space().is_some_and(|s| s.panes.len() >= MAX_PANES);
        let Some(s) = self.space_mut() else { return };
        if zone == Zone::Center {
            s.move_to(tab, pane, None);
        } else if !s.move_beside(tab, pane, new, split, zone) && full {
            self.no_room();
        }
        self.after_move(cx);
    }

    /// Move the tab in front to a pane beside this one.
    pub(crate) fn front_beside(&mut self, zone: Zone, cx: &mut Context<Self>) {
        let s = self.space();
        let at = s.and_then(|s| Some((s.pane(s.focus)?.front().id, s.focus)));
        if let Some((tab, pane)) = at {
            self.drop_tab(tab, pane, zone, cx);
        }
    }

    fn after_move(&mut self, cx: &mut Context<Self>) {
        if let Some(f) = self.space().map(|s| s.focus) {
            self.load(f);
        }
        self.follow(cx);
    }

    // What the keys for tabs and panes do (keys.rs).

    pub(crate) fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.blank_tab(self.panes.cur, cx);
        self.focus_tab(window, cx);
    }

    pub(crate) fn close_front(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.front().map(|t| t.id) {
            self.close_tab(id, cx);
            self.focus_tab(window, cx);
        }
    }

    /// The tab after the one in front, or before it with -1.
    pub(crate) fn step_tab(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let cur = self.panes.cur;
        let Some(p) = self.space().and_then(|s| s.pane(cur)) else {
            return;
        };
        let to = (p.on as isize + by).rem_euclid(p.tabs.len() as isize);
        self.nth_tab(to as usize + 1, window, cx);
    }

    /// Counted from 1.
    pub(crate) fn nth_tab(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.space().and_then(|s| s.pane(self.panes.cur));
        let tab = pane.and_then(|p| p.tabs.get(n.checked_sub(1)?));
        if let Some(id) = tab.map(|t| t.id) {
            self.show_tab(id, cx);
            self.focus_tab(window, cx);
        }
    }

    pub(crate) fn step_pane(&mut self, side: Zone, window: &mut Window, cx: &mut Context<Self>) {
        let to = self
            .space()
            .and_then(|s| s.root.beside(self.panes.cur, side));
        if let Some(pane) = to {
            self.focus_pane(pane);
            self.follow(cx);
            self.focus_tab(window, cx);
        }
    }

    /// Another chat or terminal is on screen: the keyboard goes along if the
    /// user was typing.
    pub(crate) fn keep_typing(&mut self, typed: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == TAB_TERMINAL {
            self.stabs.focus_term = typed;
        }
        if typed && self.tab != TAB_TERMINAL {
            self.focus_input(window, cx);
        } else {
            self.focus_page(window, cx);
        }
    }
}

// ---------------------------------------------------------------- drawing

impl MainView {
    fn tab_label(&self, t: &Tab) -> String {
        let key = t.key.as_deref().unwrap_or_default();
        let name = || {
            if let Some(r) = row(&self.model, key) {
                return r.name.clone();
            }
            if key.starts_with("project:") {
                return "New chat".into();
            }
            if let Some(n) = key
                .strip_prefix("crew:")
                .or_else(|| key.strip_prefix("box:"))
            {
                return n.to_string();
            }
            let s = self.model.session.as_ref();
            s.filter(|_| self.model.selected.as_deref() == Some(key) && key != HOST_KEY)
                .map(|s| s.title.clone())
                .unwrap_or_else(|| "Overview".into())
        };
        match t.kind {
            TAB_CHAT => name(),
            TAB_TERMINAL => {
                if let Some(b) = &t.on_box {
                    format!("Shell on {}", b.name)
                } else if key.starts_with("term:") {
                    name()
                } else if t.shell > 0 {
                    format!("Terminal {}", t.shell + 1)
                } else {
                    "Terminal".into()
                }
            }
            TAB_BROWSER => "Browser".into(),
            TAB_HISTORY => "History".into(),
            TAB_EDITOR => "Editor".into(),
            TAB_CHANGES => "Changes".into(),
            _ => "New tab".into(),
        }
    }

    fn tab_menu(&self, pane: u64, tab: u64) -> Vec<Item> {
        let Some(space) = self.space() else {
            return Vec::new();
        };
        let Some(t) = space.tabs().find(|t| t.id == tab) else {
            return Vec::new();
        };
        let mut out = vec![item("Close tab", move |v, _, cx| v.close_tab(tab, cx))];
        let others: Vec<u64> = space
            .pane(pane)
            .map(|p| p.tabs.iter().map(|t| t.id).filter(|i| *i != tab).collect())
            .unwrap_or_default();
        if !others.is_empty() {
            for (label, zone) in [
                ("Move to a pane on the right", Zone::Right),
                ("Move to a pane below", Zone::Bottom),
            ] {
                out.push(item(label, move |v, _, cx| v.drop_tab(tab, pane, zone, cx)));
            }
            out.push(item("Close the other tabs", move |v, _, cx| {
                for id in &others {
                    v.close_tab(*id, cx);
                }
            }));
        }
        let key = t.key.as_deref().unwrap_or_default();
        if t.kind == home(key) && crate::projects::session_id(key).is_some() {
            out.extend(crate::context::session(self, key, &self.tab_label(t), true));
        }
        out
    }

    /// The tabs of `pane`. In the top bar while there is one pane, else at the
    /// top of each.
    pub(crate) fn tab_strip(&self, pane: u64, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut strip = div()
            .id(("strip", pane as usize))
            .flex()
            .items_center()
            .gap(px(4.))
            .min_w_0()
            .overflow_x_scroll();
        let Some(space) = self.space() else {
            return strip;
        };
        let Some(p) = space.pane(pane) else {
            return strip;
        };
        let focused = space.focus == pane;
        for (ix, t) in p.tabs.iter().enumerate() {
            let on = ix == p.on;
            let id = t.id;
            let label = SharedString::from(self.tab_label(t));
            let glyph = match t.kind {
                TAB_TERMINAL => Some("terminal"),
                TAB_BROWSER => Some("globe"),
                TAB_HISTORY => Some("clock"),
                TAB_EDITOR => Some("file"),
                TAB_CHANGES => Some("diff"),
                _ => None,
            };
            let ink = match (on, focused) {
                (true, true) => INK,
                (true, false) => INK2,
                _ => MUTE,
            };
            let state = t.key.as_deref().and_then(|k| row(&self.model, k));
            // An empty tab is nobody's yet.
            let state = state.filter(|_| t.kind != TAB_NEW);
            // Only a tab with a mark can do without its name.
            let marked = glyph.is_some() || state.is_some();
            let bare = !on && marked && crate::prefs::TABS.is("compact");
            let unsaved = t.kind == TAB_EDITOR && self.files.unsaved() > 0;
            let drag = label.clone();
            strip = strip.child(
                div()
                    .id(("tab", id as usize))
                    .group("tab")
                    .relative()
                    .menu(cx, move |v| v.tab_menu(pane, id))
                    .h(px(28.))
                    .flex_shrink(1.)
                    .min_w(px(if bare { 34. } else { 88. }))
                    .when(bare, |d| {
                        let name = label.clone();
                        d.justify_center().tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(name.clone()).build(window, cx)
                        })
                    })
                    .max_w(px(200.))
                    .rounded(rd(8.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .pl(px(10.))
                    .pr(px(if on { 5. } else { 10. }))
                    .cursor_pointer()
                    .when(on, |d| d.bg(c(HI)))
                    .when(!on, |d| d.hover(|s| s.bg(c(RAI))))
                    .map(|d| match (glyph, state) {
                        (Some(g), _) => d.child(icon(g, 13., ink)),
                        (None, Some(r)) if self.unread(&r.key).is_some() => {
                            d.children(self.unread(&r.key).map(crate::away::mark))
                        }
                        // A mark only for what goes on; else whose chat it is.
                        (None, Some(r)) => match self.agent_of(&r.key) {
                            // A failed chat is marked until it has been seen.
                            Some(a) if !self.model.row_look(r).0.moves() => {
                                d.child(crate::view::agent_mark(a))
                            }
                            _ => {
                                let (mood, n) = self.model.row_look(r);
                                let id = ("tab", self.pane_id() as usize, &r.key);
                                d.child(mellifer_ui::fx::mark(id, mood, n, 10.))
                            }
                        },
                        _ => d,
                    })
                    .when(!bare, |d| {
                        d.child(
                            text(label.clone(), 13., ink)
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis(),
                        )
                    })
                    .when(unsaved, |d| {
                        d.child(div().size(px(7.)).flex_none().rounded_full().bg(c(INK2)))
                    })
                    .child(
                        div()
                            .id("close")
                            .size(px(18.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(rd(5.))
                            // Over the end of the name, only under the mouse.
                            .when(!on, |d| {
                                d.absolute()
                                    .right(px(5.))
                                    .top(px(5.))
                                    .bg(c(RAI))
                                    .opacity(0.)
                                    .group_hover("tab", |s| s.opacity(1.))
                            })
                            .hover(|s| s.bg(c(LINE2)))
                            .tooltip(crate::view::tip("Close tab. Chats stay in the sidebar"))
                            .child(icon("close", 11., DIM))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(id, cx);
                                this.focus_tab(window, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.show_tab(id, cx);
                        this.focus_tab(window, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, _, cx| this.close_tab(id, cx)),
                    )
                    .on_drag(
                        Dragged {
                            tab: id,
                            label: drag,
                        },
                        |d, _, _, cx| cx.new(|_| DragLabel(d.label.clone())),
                    )
                    .drag_over::<Dragged>(|s, _, _, _| s.bg(c(LINE2)))
                    .on_drop(cx.listener(move |this, d: &Dragged, _, cx| {
                        cx.stop_propagation();
                        this.panes.over = None;
                        this.store();
                        if let Some(s) = this.space_mut() {
                            s.move_to(d.tab, pane, Some(id));
                        }
                        this.after_move(cx);
                    })),
            );
        }
        strip
            .on_drop(cx.listener(move |this, d: &Dragged, _, cx| {
                this.drop_tab(d.tab, pane, Zone::Center, cx);
            }))
            .child(small("tab-new", "plus", "New tab").on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| {
                    this.blank_tab(pane, cx);
                    this.focus_tab(window, cx);
                },
            )))
    }

    /// The top bar's part: the tabs, unless there are several panes.
    pub(crate) fn bar_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        match self.space() {
            Some(s) if s.panes.len() == 1 => self.tab_strip(s.focus, cx).into_any_element(),
            // Each pane has its own row of tabs then.
            _ => div().into_any_element(),
        }
    }

    /// Split right, split down, and the inspector's switch.
    pub(crate) fn pane_buttons(&self, cx: &mut Context<Self>) -> Div {
        let shown = self.inspector_shown();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .child(
                small("split-right", "split", "Split right").on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.split_pane(Zone::Right, cx);
                    },
                )),
            )
            .child(
                small("split-down", "split-down", "Split down").on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.split_pane(Zone::Bottom, cx);
                    },
                )),
            )
            .when(self.has_inspector() && !self.panel_optional(), |d| {
                d.child(
                    small("side", "sidebar-right", "Show or hide the files panel")
                        .when(shown, |d| d.bg(c(HI)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.panes.inspector = Some(!shown);
                            cx.notify();
                        })),
                )
            })
    }

    /// Nothing to inspect on a machine or before the first project.
    fn has_inspector(&self) -> bool {
        self.model.demo || self.model.cur_crew().is_some() || self.model.cur_project().is_some()
    }

    pub(crate) fn inspector_shown(&self) -> bool {
        if self.panel_optional() {
            return !self.launching() && self.pages.settings.panel();
        }
        self.has_inspector()
            && self.panes.inspector.unwrap_or_else(|| {
                matches!(self.tab, TAB_CHAT | TAB_EDITOR | TAB_NEW)
                    && !self.space().is_some_and(|s| s.root.side_by_side())
            })
    }

    /// Every pane of the project on screen.
    /// It lays them out; what is in them are parts of their own.
    pub(crate) fn render_panes(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(root) = self.space().map(|s| s.root.clone()) else {
            return div().flex_1().into_any_element();
        };
        let many = matches!(root, Node::Split { .. });
        let body = self.render_node(&root, many, cx);
        div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(body)
            .children(self.panes.drag.map(|(id, row, room)| {
                // Over everything, so nothing below sees the drag.
                div()
                    .id("divider-drag")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .map(|d| {
                        if row {
                            d.cursor_col_resize()
                        } else {
                            d.cursor_row_resize()
                        }
                    })
                    .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                        if ev.pressed_button != Some(MouseButton::Left) {
                            this.panes.drag = None;
                        }
                        this.hold_ends();
                        if this.panes.drag.is_some()
                            && let Some(s) = this.space_mut()
                        {
                            let at = ev.position - room.origin;
                            let share = if row {
                                at.x / room.size.width
                            } else {
                                at.y / room.size.height
                            };
                            s.resize(id, share);
                        }
                        cx.notify();
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.panes.drag = None;
                            cx.notify();
                        }),
                    )
            }))
            .into_any_element()
    }

    fn render_node(&mut self, n: &Node, many: bool, cx: &mut Context<Self>) -> AnyElement {
        let (id, row, at, parts) = match n {
            Node::Leaf(p) => return self.render_pane(*p, many, cx),
            Node::Split { id, row, at, parts } => (*id, *row, *at, parts),
        };
        let a = self.render_node(&parts[0], many, cx);
        let b = self.render_node(&parts[1], many, cx);
        let room = Rc::new(Cell::new(Bounds::default()));
        let measured = room.clone();
        let part = |share: f32, child: AnyElement| {
            div()
                .flex()
                .flex_grow(1.)
                .flex_shrink(1.)
                .flex_basis(relative(share))
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(child)
        };
        div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .when(!row, |d| d.flex_col())
            .child(
                canvas(move |b, _, _| measured.set(b), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(part(at, a))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .bg(c(LINE))
                    .map(|d| if row { d.w(px(1.)) } else { d.h(px(1.)) })
                    .child(
                        // Wider than the line, to be easy to grab.
                        div()
                            .id(("divider", id as usize))
                            .absolute()
                            .map(|d| {
                                if row {
                                    d.top_0()
                                        .bottom_0()
                                        .left(px(-3.))
                                        .w(px(7.))
                                        .cursor_col_resize()
                                } else {
                                    d.left_0()
                                        .right_0()
                                        .top(px(-3.))
                                        .h(px(7.))
                                        .cursor_row_resize()
                                }
                            })
                            .occlude()
                            .hover(|s| s.bg(c(LINE2)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                    if ev.click_count > 1 {
                                        if let Some(s) = this.space_mut() {
                                            s.resize(id, 0.5);
                                        }
                                    } else {
                                        this.panes.drag = Some((id, row, room.get()));
                                    }
                                    cx.notify();
                                }),
                            ),
                    ),
            )
            .child(part(1. - at, b))
            .into_any_element()
    }

    fn render_pane(&mut self, pane: u64, many: bool, cx: &mut Context<Self>) -> AnyElement {
        let strip = many.then(|| {
            div()
                .h(px(40.))
                .flex_none()
                .flex()
                .items_center()
                .px(px(8.))
                .border_b_1()
                .border_color(c(LINE))
                .child(self.part(What::Strip(pane), full(), cx))
        });
        let boxed = self.in_pane(pane, |v| v.has_box()).unwrap_or(false);
        let body = if boxed {
            let tall = self.box_tall.borrow().get(&pane).copied();
            let tall = tall.unwrap_or(crate::motion::BOX);
            let part = gpui::StyleRefinement::default().w_full();
            // It goes on behind the box, whose glass shows a little of it.
            let feed = part.clone().flex_1().min_h_0().mb(-tall);
            div()
                .size_full()
                .relative()
                .flex()
                .flex_col()
                // In a low pane the haze over the box would reach the tabs.
                .overflow_hidden()
                .group("feed-drop")
                .on_drop(
                    cx.listener(move |this, files: &gpui::ExternalPaths, window, cx| {
                        this.focus_pane(pane);
                        this.add_paths(files.paths().to_vec(), window, cx);
                    }),
                )
                .child(self.part(What::Pane(pane), feed, cx))
                .child(self.part(What::Message(pane), part.flex_none().h(tall), cx))
                .child(self.drop_zone())
                .into_any_element()
        } else {
            self.part(What::Pane(pane), full(), cx)
        };
        let over = self.panes.over.filter(|(p, _)| *p == pane);
        div()
            .id(("pane", pane as usize))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            // Before anything in the pane sees the click, it is the loaded one.
            .capture_any_mouse_down(cx.listener(move |this, _, window, cx| {
                if this.panes.cur != pane {
                    this.focus_pane(pane);
                    this.focus_page(window, cx);
                    cx.notify();
                }
            }))
            .children(strip)
            .child(
                div()
                    .id("body")
                    .relative()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .on_drag_move(
                        cx.listener(move |this, ev: &DragMoveEvent<Dragged>, _, cx| {
                            let was = this.panes.over;
                            let at = ev.event.position - ev.bounds.origin;
                            let size = ev.bounds.size;
                            if ev.bounds.contains(&ev.event.position) {
                                let zone = Zone::at(at.x / size.width, at.y / size.height);
                                this.panes.over = Some((pane, zone));
                            } else if was.is_some_and(|(p, _)| p == pane) {
                                this.panes.over = None;
                            }
                            if this.panes.over != was {
                                cx.notify();
                            }
                        }),
                    )
                    .on_drop(cx.listener(move |this, d: &Dragged, _, cx| {
                        let zone = match this.panes.over {
                            Some((p, z)) if p == pane => z,
                            _ => Zone::Center,
                        };
                        this.drop_tab(d.tab, pane, zone, cx);
                    }))
                    .child(body)
                    .when_some(over.filter(|_| cx.has_active_drag()), |d, (_, zone)| {
                        d.child(landing(zone))
                    }),
            )
            .into_any_element()
    }

    /// [`What::Pane`].
    pub(crate) fn render_pane_body(
        &mut self,
        pane: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.in_pane(pane, |v| {
            v.take_words();
            v.settle_motion(window, cx);
            v.hold_end();
            v.comp.focused = v.input.read(cx).focus_handle(cx).is_focused(window);
            v.settle_placeholder(window, cx);
            v.settle_agents(cx);
            v.with_own_menu(|v| v.pane_body(cx))
        })
        .unwrap_or_else(|| Empty.into_any_element())
    }

    /// [`What::Message`].
    pub(crate) fn render_message_box(
        &mut self,
        pane: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.in_pane(pane, |v| {
            v.comp.focused = v.input.read(cx).focus_handle(cx).is_focused(window);
            v.settle_placeholder(window, cx);
            v.settle_question(window);
            // The comb opens and closes with the working line in the feed.
            if v.motion.opening() {
                window.request_animation_frame();
            }
            let session = v.model.session.clone().unwrap_or_default();
            v.with_own_menu(|v| v.render_message(&session, cx).into_any_element())
        })
        .unwrap_or_else(|| Empty.into_any_element())
    }

    /// A menu is open in the pane the user is in, not in its twins.
    fn with_own_menu(&mut self, draw: impl FnOnce(&mut Self) -> AnyElement) -> AnyElement {
        let menu = if self.pane_focused() {
            None
        } else {
            self.pages.menu.take()
        };
        let body = draw(self);
        if menu.is_some() {
            self.pages.menu = menu;
        }
        body
    }

    /// What the loaded pane shows.
    fn pane_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let session = self.model.session.clone().unwrap_or_default();
        let body = match self.tab {
            // It has movement of its own (motion.rs).
            TAB_CHAT => return self.render_conversation(&session, cx).into_any_element(),
            TAB_EDITOR => crate::editor::render(self, cx),
            TAB_NEW => self.render_new(cx),
            TAB_CHANGES => crate::pages::changes::tab(self, cx),
            _ => crate::tabs::body(self, &session, cx),
        };
        let id = SharedString::from(format!("tab-in:{}:{:?}", self.panes.cur, self.panes.shown));
        let body = div().flex_1().min_w_0().min_h_0().flex().child(body);
        mellifer_ui::motion::rise(body, id, 0, 8.).into_any_element()
    }

    /// The empty tab: what can be opened here.
    fn render_new(&self, cx: &mut Context<Self>) -> AnyElement {
        let key = self.model.selected.clone().unwrap_or_default();
        let project = self.model.cur_project().map(|(p, _)| p.project.id);
        let machine = is_machine(&key);
        let term = key.starts_with("term:");
        let mut col = div()
            .w_full()
            .max_w(px(420.))
            .mx_auto()
            .flex()
            .flex_col()
            .child(pages::lab("Open here").pb(px(6.)));
        if let Some(id) = project {
            // The last used first. The message box has the others.
            let (on, _) = self.agents_here();
            for (ix, a) in on.iter().take(4).enumerate() {
                let (agent, chat) = (a.agent.id, a.agent.can.chat);
                let kind = SessionKind::from(agent);
                let label = match chat {
                    true => format!("{} chat", a.agent.name),
                    false => a.agent.name.clone(),
                };
                col = col.child(choice(("new-chat", ix), chat_mark(kind), label).on_click(
                    cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if !chat {
                            return this.open_agent(id, agent, false, cx);
                        }
                        this.chat_agent = kind;
                        this.blank_chat_here(id, cx);
                        this.focus_input(window, cx);
                    }),
                ));
            }
        }
        col = col.child(
            choice(("new-term", 0), glyph("terminal"), "Terminal".into()).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| match project {
                    // Listed in the sidebar, like every terminal of a project.
                    Some(id) => this.new_terminal(id, cx),
                    None => this.another_shell(cx),
                },
            )),
        );
        if !machine {
            col = col.child(
                choice(("new-browser", 0), glyph("globe"), "Browser".into()).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.another(TAB_BROWSER, cx);
                    },
                )),
            );
        }
        if !machine && !term && !key.starts_with("project:") {
            let label = "Changes of this chat".to_string();
            col = col.child(choice(("new-changes", 0), glyph("diff"), label).on_click(
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.another(TAB_CHANGES, cx);
                }),
            ));
            let label = "History of this chat".to_string();
            col = col.child(choice(("new-history", 0), glyph("clock"), label).on_click(
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.another(TAB_HISTORY, cx);
                }),
            ));
        }
        // What the project already has.
        let scope = &self.panes.scope;
        let rows: Vec<&SessionRow> = self
            .model
            .boxes
            .iter()
            .flat_map(|b| &b.projects)
            .flat_map(|p| &p.sessions)
            .filter(|s| scope_of(&self.model, &s.key).as_ref() == Some(scope))
            .filter(|s| !self.toasts.removals.hides(&s.key))
            .collect();
        if !rows.is_empty() {
            col = col.child(pages::lab("In this project").pt(px(18.)).pb(px(6.)));
        }
        for (ix, r) in rows.into_iter().enumerate() {
            let k = r.key.clone();
            let mark = match self.agent_of(&r.key) {
                Some(a) => crate::view::agent_mark(a).into_any_element(),
                None if r.key.starts_with("term:") => glyph("terminal"),
                None => glyph("sessions"),
            };
            // A chat's mark says whose it is; its state only when it has news.
            let state = if self.agent_of(&r.key).is_some() && r.dot == Dot::Done {
                String::new()
            } else {
                r.state.clone()
            };
            col = col.child(
                choice(("new-open", ix), mark, r.name.clone())
                    .child(text(state, 12., DIM).ml_auto().flex_none())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.select(k.clone(), cx);
                    })),
            );
        }
        div()
            .id("new-tab")
            .flex_1()
            .min_w_0()
            .overflow_y_scroll()
            .pt(px(72.))
            .pb(px(20.))
            .px(px(20.))
            .child(col)
            .into_any_element()
    }

    /// One more view of the selected session.
    fn another(&mut self, kind: usize, cx: &mut Context<Self>) {
        self.add_tab(
            Tab {
                kind,
                key: self.model.selected.clone(),
                ..Tab::default()
            },
            cx,
        );
    }

    /// One more shell where the selected session works.
    fn another_shell(&mut self, cx: &mut Context<Self>) {
        let key = self.model.selected.clone();
        let used: Vec<u32> = self
            .space()
            .into_iter()
            .flat_map(Space::tabs)
            .filter(|t| t.kind == TAB_TERMINAL && t.key == key && t.on_box.is_none())
            .map(|t| t.shell)
            .collect();
        let shell = (0..).find(|n| !used.contains(n)).unwrap_or_default();
        self.add_tab(
            Tab {
                kind: TAB_TERMINAL,
                key,
                shell,
                ..Tab::default()
            },
            cx,
        );
    }
}

fn full() -> StyleRefinement {
    StyleRefinement::default().size_full()
}

/// A square icon button.
fn small(id: &'static str, glyph: &'static str, hint: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(30.))
        .flex_none()
        .rounded(rd(8.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(c(HI)))
        .tooltip(crate::view::tip(hint))
        .child(icon(glyph, 14., MUTE))
}

/// A row of the empty tab.
fn choice(id: (&'static str, usize), mark: AnyElement, label: String) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.))
        .flex_none()
        .px(px(10.))
        .rounded(rd(6.))
        .flex()
        .items_center()
        .gap(px(10.))
        .cursor_pointer()
        .hover(|s| s.bg(mellifer_ui::hover()))
        .active(|s| s.bg(mellifer_ui::pressed()))
        .child(
            div()
                .w(px(16.))
                .flex()
                .flex_none()
                .justify_center()
                .child(mark),
        )
        .child(
            text(label, 13., INK2)
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis(),
        )
}

fn glyph(name: &'static str) -> AnyElement {
    icon(name, 14., MUTE).into_any_element()
}

fn chat_mark(kind: SessionKind) -> AnyElement {
    crate::library::chat_mark(kind)
}

/// The part of a pane a dropped tab would take.
fn landing(zone: Zone) -> Div {
    let d = div()
        .absolute()
        .bg(ca(INK, 0.07))
        .border_1()
        .border_color(ca(INK, 0.25));
    let half = relative(0.5);
    match zone {
        Zone::Center => d.inset_0(),
        Zone::Left => d.top_0().bottom_0().left_0().w(half),
        Zone::Right => d.top_0().bottom_0().right_0().w(half),
        Zone::Top => d.left_0().right_0().top_0().h(half),
        Zone::Bottom => d.left_0().right_0().bottom_0().h(half),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_belong_to_their_project() {
        let m = Model::demo();
        let sel = m.selected.clone().unwrap();
        let scope = scope_of(&m, &sel).unwrap();
        assert_eq!(scope, "demo:api-server");
        assert_eq!(scope_of(&m, "project:4").as_deref(), Some("project:4"));
        assert_eq!(scope_of(&m, HOST_KEY).as_deref(), Some(HOST_KEY));
        // Just created, not listed yet.
        assert_eq!(scope_of(&m, "chat:99"), None);
    }

    #[test]
    fn a_tabs_file_that_makes_no_sense_is_ignored() {
        let dir = std::env::temp_dir().join(format!("mellifer-saved-tabs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(FILE);
        assert_eq!(Saved::read(&p), None);
        std::fs::write(&p, "{").unwrap();
        assert_eq!(Saved::read(&p), None);
        let mut s = Saved {
            scope: "project:1".into(),
            ..Saved::default()
        };
        // It names a project it has no tabs of.
        std::fs::write(&p, serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(Saved::read(&p), None);
        s.spaces
            .insert("project:1".into(), Space::new(1, Tab::default()));
        let held = Held {
            id: "term-1".into(),
            on: "me@box".into(),
        };
        s.shells.insert("box:hz1".into(), held);
        std::fs::write(&p, serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(Saved::read(&p), Some(s.clone()));
        // From before shells were kept.
        s.shells.clear();
        let mut old = serde_json::to_value(&s).unwrap();
        old.as_object_mut().unwrap().remove("shells");
        std::fs::write(&p, old.to_string()).unwrap();
        assert_eq!(Saved::read(&p), Some(s));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn undo_puts_tabs_back() {
        let tab = |id, key: &str| Tab {
            id,
            key: Some(key.into()),
            ..Tab::default()
        };
        // Two panes; the one with chat:2 closes with it.
        let mut old = Space::new(1, tab(2, "chat:1"));
        assert!(old.split(1, 3, 4, Zone::Right, tab(5, "chat:2")));
        let before = HashMap::from([("project:1".to_string(), old.clone())]);
        let mut now = before.clone();
        now.get_mut("project:1").unwrap().close(5);
        let hidden = |after: &HashMap<String, Space>| Hidden {
            seq: 1,
            keys: vec!["chat:2".into()],
            before: before.clone(),
            after: after.clone(),
        };
        // Nothing happened since: the same panes as before.
        let mut same = now.clone();
        bring_back(&mut same, hidden(&now));
        assert_eq!(same, before);
        // A tab was opened since: it stays, and the chat is back as well.
        let mut moved = now.clone();
        let s = moved.get_mut("project:1").unwrap();
        s.open(1, tab(6, "term:9"), false);
        bring_back(&mut moved, hidden(&now));
        let s = &moved["project:1"];
        let mut ids: Vec<u64> = s.tabs().map(|t| t.id).collect();
        ids.sort_unstable();
        assert_eq!(ids, [2, 5, 6]);
        assert!(s.is_sound());
        // The project's tabs were gone altogether.
        let mut none = HashMap::new();
        bring_back(&mut none, hidden(&HashMap::new()));
        assert_eq!(none, before);
    }

    #[test]
    fn terminals_open_as_terminals() {
        assert_eq!(home("term:3"), TAB_TERMINAL);
        assert_eq!(home("chat:3"), TAB_CHAT);
        assert_eq!(home("project:3"), TAB_CHAT);
    }
}
