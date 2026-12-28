//! The main window: icon rail, sidebar, main card (session view) and status
//! bar. Geometry comes from docs/prototype.html measured at 1440×900.

use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Pixels, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, StyleRefinement, Styled, Window, div, img, linear_color_stop,
    linear_gradient, prelude::FluentBuilder,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use gpui_component::tooltip::Tooltip;
use mellifer_core::{Agent, GoalStatus, RunStatus, SessionKind};
use mellifer_protocol::{ChatMessage, method};
use mellifer_ui::{
    BtnKind, Dot, avatar, button, button_sm, c, color::*, cs, dn, dot, fx, icon, kbd, mono,
    mono_text, motion, pill, px, rd, sans, tag, text, ts,
};
use serde_json::{Value, json};

use crate::context::RightClick;
use crate::inspect;
use crate::live::{Backend, Command};
use crate::model::{
    Decision, FeedItem, FileKind, FileRow, Model, Reply, SessionView, ToolState, prose_words,
    tree_rows,
};
use crate::overlay::{self, Action, Item, Overlay};
use crate::pages::{self, Page, States, drag_space};
use crate::parts::What;
use crate::prefs;

/// Width of the icon rail.
pub const RAIL_W: f32 = 48.;
const RAIL_BOTTOM: [&str; 3] = ["phone", "keyboard", "settings"];
/// Top padding of the rail, under the window's traffic lights.
pub const TRAFFIC_LIGHTS_H: f32 = 28.;
const IRAIL: [(&str, Option<usize>); 6] = [
    ("branch", None),
    ("folder-ft", None),
    ("diff", Some(2)),
    ("checklist", None),
    ("plug", Some(1)),
    ("info", None),
];
/// Choices for how many workers a crew runs at once.
const AT_ONCE: [u32; 6] = [1, 2, 3, 4, 6, 8];

/// The line a finished command shows as a toast, from its answer.
type Said = Box<dyn Fn(&Value) -> Option<String>>;

/// A daemon call the window made and is waiting for.
pub(crate) struct Act {
    tag: String,
    /// What it acts on, for [`MainView::busy`].
    key: String,
    said: Said,
    /// The message this sends: put back in the message box if it fails.
    message: Option<ChatMessage>,
    /// What to do with a good answer.
    then: Option<Then>,
}

type Then = Box<dyn FnOnce(&mut MainView, &Value, &mut Window, &mut Context<MainView>)>;

pub struct MainView {
    pub(crate) model: Model,
    pub(crate) backend: Backend,
    pub(crate) input: Entity<TextareaState>,
    /// The rest of the message box (composer.rs).
    pub(crate) comp: crate::composer::State,
    /// Which agents are where (agents.rs).
    pub(crate) agents: crate::agents::State,
    pub(crate) asks: crate::asks::State,
    /// Who the next new chat is with.
    pub(crate) chat_agent: SessionKind,
    pub(crate) feed_scroll: crate::feed::Feed,
    /// Chats on screen with an answer on its way.
    pub(crate) writing: usize,
    /// By pane: how far its feed could scroll, and did, when last drawn.
    feed_ends: FeedEnds,
    /// By pane: how high its message box was when it was drawn last.
    pub(crate) box_tall: BoxTall,
    /// What moves in the conversation (motion.rs).
    pub(crate) motion: crate::motion::State,
    /// A redraw for what moves is on its way.
    /// The open inspector tab.
    pub(crate) irail: usize,
    pub(crate) insp: inspect::State,
    /// The files open in the Editor tab.
    pub(crate) files: crate::editor::Files,
    /// Boxes folded in the sidebar, by name.
    pub(crate) folded: std::collections::HashSet<String>,
    /// The selection the backend hasn't answered yet.
    pub(crate) want: Option<String>,
    pub(crate) acts: Vec<Act>,
    act_n: u64,
    /// Why the last message wasn't sent.
    pub(crate) composer_err: Option<String>,
    pub(crate) placeholder: String,
    /// What the tab in front shows (`panes::TAB_CHAT`, `tabs::TAB_*`).
    pub(crate) tab: usize,
    /// The open tabs and split panes. Fields like `model`, `input` and `tab`
    /// hold one pane's state at a time, see panes.rs.
    pub(crate) panes: crate::panes::State,
    pub(crate) parts: crate::parts::Parts,
    /// State of the Terminal, Browser and History tabs (tabs.rs).
    pub(crate) stabs: crate::tabs::TabsState,
    /// The view in the main card.
    pub(crate) page: Page,
    /// The agent view to return to from the sessions rail icon.
    pub(crate) last_agent_view: Page,
    /// Per-page UI state.
    pub(crate) pages: States,
    /// Keyboard focus when no text box has it.
    pub(crate) focus: gpui::FocusHandle,
    pub(crate) overlay: Overlay,
    pub(crate) palette_input: Entity<InputState>,
    pub(crate) palette_sel: usize,
    pub(crate) palette_scroll: ScrollHandle,
    /// When `G` was pressed, for `G <key>` shortcuts.
    pub(crate) keys: crate::keys::State,
    /// The pages' text boxes.
    pub(crate) inputs: pages::Inputs,
    /// The animation timer is running (see `ensure_ticker`).
    ticking: bool,
    /// Bumped on every page change so a sleeping timer from the last page
    /// ends instead of delaying the new page's first frame.
    tick_gen: u64,
    /// The toast at the bottom of the window.
    pub(crate) toasts: crate::toast::Toasts,
    pub(crate) transfers: crate::transfers::Transfers,
    /// The open sheet (`Overlay::Form`).
    pub(crate) form: Option<crate::forms::Form>,
    /// Unread chats and coming back (away.rs).
    pub(crate) away: crate::away::State,
    pub(crate) updates: crate::updates::State,
}

impl MainView {
    /// A message box, for one pane.
    pub(crate) fn message_input(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Message this agent")
                .auto_grow(1, 12)
        });
        // Enter is taken before the box sees it (composer_ui.rs).
        cx.subscribe(&input, |this, input, ev: &InputEvent, cx| {
            let Some(pane) = this.pane_of_input(&input) else {
                return;
            };
            if matches!(ev, InputEvent::Focus) {
                this.focus_pane(pane);
            }
            if matches!(ev, InputEvent::Change) {
                this.in_pane(pane, |this| this.composer_changed(cx));
            }
        })
        .detach();
        input
    }

    pub fn new(backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = Self::message_input(window, cx);

        let palette_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Go to, open a session, or run an action")
        });
        cx.subscribe_in(
            &palette_input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    this.palette_sel = 0;
                    this.palette_scroll.set_offset(Default::default());
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(it) = this.palette_items(cx).get(this.palette_sel).cloned() {
                        this.run_action(it.action, window, cx);
                    }
                }
                _ => {}
            },
        )
        .detach();
        crate::context::take_keys(cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let model = backend.snapshot();
        let inputs = pages::Inputs::new(model.demo, window, cx);
        let keys = crate::keys::State::load(model.demo);

        // What changes the state without saying more changes all that shows it.
        cx.observe_self(|this, cx| this.redraw(|_| true, cx))
            .detach();

        // Take what is new. Nothing happens here while nothing is.
        let bell = backend.bell();
        cx.spawn(async move |this, cx| {
            let mut left = false;
            while left || bell.wait().await.is_some() {
                let go = this.update(cx, |this, cx| {
                    for e in this.backend.take_notices() {
                        crate::toast::error(this, e);
                        cx.notify();
                    }
                    // Not over a toast that offers something, like Undo.
                    if !this.toasts.asks() {
                        for f in this.backend.take_ports() {
                            let said = crate::live::port_news(&f);
                            crate::toast::push_open(this, said, f.address());
                            cx.notify();
                        }
                    }
                    let (mut left, mut writing, mut drawn) = (false, 0, 0);
                    // Many answers at once take turns, so that no frame has
                    // to draw them all.
                    let turns = this.writing > 2;
                    for pane in this.next_first() {
                        this.in_pane(pane, |this| {
                            writing += usize::from(this.motion.works());
                            // Every pane's connection reports the same.
                            if !this.pane_focused() {
                                this.backend.take_notices();
                            }
                            if turns && this.backend.wrote(this.model.news) {
                                // It is drawn soon anyway while words light up.
                                if drawn == 2 || this.motion.drawn_lately() {
                                    left = true;
                                    return;
                                }
                                drawn += 1;
                            }
                            if let Some(m) = this.backend.poll() {
                                this.take(pane, m, cx);
                            }
                        });
                    }
                    this.writing = writing;
                    (left, this.want.is_some())
                });
                let Ok((again, wanted)) = go else { break };
                left = again;
                // The user waits for a chat they clicked.
                if wanted && !left {
                    continue;
                }
                // Several panes may have news at once; one frame shows it all.
                let pause = std::time::Duration::from_millis(if left { 8 } else { 16 });
                cx.background_executor().timer(pause).await;
            }
        })
        .detach();

        let mut v = MainView {
            model,
            backend,
            input,
            comp: Default::default(),
            agents: Default::default(),
            asks: Default::default(),
            chat_agent: SessionKind::Claude,
            feed_scroll: Default::default(),
            writing: 0,
            feed_ends: FeedEnds::default(),
            box_tall: Default::default(),
            motion: Default::default(),
            irail: inspect::FILES,
            insp: Default::default(),
            files: Default::default(),
            folded: Default::default(),
            want: None,
            acts: Vec::new(),
            act_n: 0,
            composer_err: None,
            placeholder: String::new(),
            tab: 0,
            panes: Default::default(),
            parts: Default::default(),
            stabs: Default::default(),
            page: Page::Session,
            last_agent_view: Page::Session,
            pages: States::default(),
            focus,
            overlay: Overlay::None,
            palette_input,
            palette_sel: 0,
            palette_scroll: ScrollHandle::new(),
            keys,
            inputs,
            ticking: false,
            tick_gen: 0,
            toasts: Default::default(),
            transfers: Default::default(),
            form: None,
            away: Default::default(),
            updates: Default::default(),
        };
        v.start_panes();
        v
    }

    /// An overlay (help, palette) covers the page.
    pub(crate) fn overlay_open(&self) -> bool {
        self.overlay != Overlay::None
    }

    /// Run the animation timer while the visible page wants frames
    /// (`pages::frame_interval`). The loop ends itself as soon as the page
    /// is hidden, an overlay opens, or "Reduce motion" turns it off, and
    /// starts again from `render` when a page needs it.
    fn ensure_ticker(&mut self, cx: &mut Context<Self>) {
        if self.ticking || pages::frame_interval(self).is_none() {
            return;
        }
        self.ticking = true;
        let generation = self.tick_gen;
        cx.spawn(async move |this, cx| {
            let mut last = std::time::Instant::now();
            loop {
                let wait = this.update(cx, |this, _| {
                    if this.tick_gen != generation {
                        return None;
                    }
                    let d = pages::frame_interval(this);
                    if d.is_none() {
                        this.ticking = false;
                    }
                    d
                });
                let Ok(Some(d)) = wait else { break };
                cx.background_executor().timer(d).await;
                let alive = this.update(cx, |this, cx| {
                    let now = std::time::Instant::now();
                    // Cap a step so a stalled window doesn't jump ahead.
                    let dt = (now - last).as_secs_f32().min(2.);
                    last = now;
                    if this.tick_gen == generation {
                        pages::tick(this, dt);
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Palette items matching what is typed.
    pub(crate) fn palette_items(&self, cx: &gpui::App) -> Vec<Item> {
        let q = self.palette_input.read(cx).value().to_string();
        overlay::found(self, &q)
    }

    pub(crate) fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = Overlay::None;
        let form = self.form.take();
        self.pages.menu = None;
        self.focus_page(window, cx);
        if let Some(crate::forms::Form::Copy(o)) = form {
            crate::copies::closed(self, *o, window, cx);
        }
        cx.notify();
    }

    /// Give the keyboard to the page, or to the file on screen.
    pub(crate) fn focus_page(&self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::editor::visible(self) {
            crate::editor::focus(self, window, cx);
        } else {
            window.focus(&self.focus, cx);
        }
    }

    /// Open "help" or "palette" (from `--overlay`).
    pub(crate) fn open_overlay(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        match name {
            "help" => {
                self.overlay = Overlay::Help;
                cx.notify();
            }
            "palette" => self.open_palette(window, cx),
            _ => {}
        }
    }

    /// Live, connected, and no crew has been added yet.
    pub(crate) fn no_crews(&self) -> bool {
        !self.model.demo && self.model.live.as_ref().is_some_and(|s| s.crews.is_empty())
    }

    /// The pane shows the launcher instead of a conversation.
    pub(crate) fn launching(&self) -> bool {
        !self.model.demo
            && self.model.live.is_some()
            && match self.model.cur_project() {
                Some((_, s)) => s.is_none(),
                None => self.model.cur_box().is_none() && self.nothing_yet(),
            }
    }

    fn menu_open(&self, id: &str) -> bool {
        self.pages.menu.as_deref() == Some(id)
    }

    /// Live without a crew, or not known yet: what only crews use is hidden.
    pub(crate) fn crewless(&self) -> bool {
        !self.model.demo && self.model.live.as_ref().is_none_or(|s| s.crews.is_empty())
    }

    /// The agent behind a sidebar row; `None` for a terminal or a crew.
    pub(crate) fn agent_of(&self, key: &str) -> Option<Agent> {
        if let Some(id) = crate::projects::session_id(key) {
            let fleet = self.model.fleet.as_ref()?;
            let mut all = fleet.projects.iter().flat_map(|p| &p.sessions);
            return all.find(|s| s.id == id)?.kind.agent();
        }
        let id: i64 = key.strip_prefix("run:")?.parse().ok()?;
        let live = self.model.live.as_ref()?;
        let mut runs = live
            .crews
            .iter()
            .flat_map(|c| &c.goals)
            .flat_map(|g| &g.runs);
        runs.find(|r| r.id == id).map(|r| r.agent)
    }

    /// The button that starts with the first crew.
    pub(crate) fn first_crew_button(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        button_sm(BtnKind::Primary)
            .id("first-crew")
            .cursor_pointer()
            .child("Set up a crew")
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                crate::forms::new_crew(this, window, cx);
            }))
    }

    /// Open a sheet from `forms.rs` over the window.
    pub(crate) fn open_form(&mut self, f: crate::forms::Form, cx: &mut Context<Self>) {
        self.pages.menu = None;
        self.form = Some(f);
        self.overlay = Overlay::Form;
        cx.notify();
    }

    pub(crate) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = Overlay::Palette;
        pages::connect::ask_hosts(self);
        self.pages.menu = None;
        self.palette_sel = 0;
        self.palette_scroll.set_offset(Default::default());
        self.palette_input.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn run_action(&mut self, a: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        match a {
            Action::Go(p) => self.go(p, cx),
            Action::Select(key) => {
                self.go(Page::Session, cx);
                self.select(key, cx);
            }
            Action::Compose { crew, text } => {
                self.go(Page::Session, cx);
                self.select(crew, cx);
                self.settle_draft(window, cx);
                self.set_text(text.to_string(), window, cx);
                self.input.update(cx, |s, cx| {
                    s.focus(window, cx);
                });
            }
            Action::NextNeed => self.next_need(cx),
            Action::Cmd(id) => {
                if let Some(c) = crate::keys::find(id) {
                    (c.run)(self, window, cx);
                }
            }
            Action::Setting(name) => {
                self.go(Page::Settings, cx);
                self.inputs
                    .search
                    .update(cx, |s, cx| s.set_value(name, window, cx));
            }
            Action::NewAgent => crate::forms::new_agent(self, None, window, cx),
            Action::Start { .. }
            | Action::Agent(_)
            | Action::Remove { .. }
            | Action::ConnectBox(_) => overlay::run(self, a, window, cx),
            Action::Library(what) => crate::library::run(self, what, window, cx),
            Action::OpenFolder => self.open_folder(None, None, window, cx),
            Action::NewGoal => {
                self.go(Page::Goal, cx);
                crate::forms::new_goal(self, window, cx);
            }
            Action::DraftPr => {
                self.go(Page::Ship, cx);
                crate::forms::draft_pr(self, window, cx);
            }
            Action::NewCrew => crate::forms::new_crew(self, window, cx),
            Action::Help => {
                self.overlay = Overlay::Help;
                cx.notify();
            }
            Action::Say { crew, text } => {
                self.go(Page::Session, cx);
                self.select(format!("crew:{crew}"), cx);
                self.say(&crew, text, None, cx);
            }
        }
    }

    /// A session was picked and the backend hasn't sent it yet.
    pub(crate) fn opening(&self) -> bool {
        self.want.is_some()
    }

    /// Take what was written meanwhile, while the pane is drawn anyway.
    pub(crate) fn take_words(&mut self) {
        if self.backend.wrote(self.model.news)
            && let Some(m) = self.backend.poll()
        {
            self.apply(m);
        }
    }

    /// Take a fresh model for the loaded pane, and draw what shows it.
    fn take(&mut self, pane: u64, m: Model, cx: &mut Context<Self>) {
        let words = m.news == self.model.news;
        let all = self.want.is_some()
            || (self.overlay_open() && !words)
            || m.replies != self.model.replies
            || m.selected != self.model.selected;
        self.apply(m);
        if all {
            return cx.notify();
        }
        // Around the panes is what the focused one knows.
        let around = !words && self.pane_focused();
        self.redraw(
            |w| match w {
                What::Pane(p) => p == pane,
                What::Message(p) => p == pane && !words,
                _ => around,
            },
            cx,
        );
    }

    /// Take a fresh model from the backend.
    fn apply(&mut self, mut m: Model) {
        self.away.settle(&mut m);
        // Follow what arrives, unless the user scrolled up to read.
        let follows = self.motion.gliding() || self.feed_below() < crate::motion::NEAR;
        let grew = follows && feed_size(&self.model) != feed_size(&m);
        let mut opened = false;
        if let Some(k) = &self.want {
            if m.selected.as_ref() == Some(k) {
                self.want = None;
                opened = true;
            } else {
                // Published before the backend saw the click.
                m.selected = Some(k.clone());
                // What was last seen of this session, see `show_key`.
                m.session = self.model.session.take();
                m.tree = self.model.tree.take();
                m.files = std::mem::take(&mut self.model.files);
                m.files_root = std::mem::take(&mut self.model.files_root);
            }
        }
        self.model = m;
        self.adopt();
        self.refresh_files();
        if opened {
            self.feed_scroll.scroll_to_bottom();
        } else if grew {
            self.glide_to_end();
        }
    }

    /// Redo the file tree's rows after a folder was opened or closed.
    pub(crate) fn refresh_files(&mut self) {
        if !self.insp.open.is_empty()
            && let Some(t) = &self.model.tree
        {
            self.model.files = tree_rows(t, &self.insp.open);
        }
    }

    /// Call the daemon. The answer comes back as a toast: `said` of the
    /// result, or the error.
    pub(crate) fn act(
        &mut self,
        method: &'static str,
        params: Value,
        key: &str,
        said: impl Fn(&Value) -> Option<String> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.start_act(method, params, key, Box::new(said), None);
        cx.notify();
    }

    pub(crate) fn start_act(
        &mut self,
        method: &'static str,
        params: Value,
        key: &str,
        said: Said,
        message: Option<ChatMessage>,
    ) {
        self.act_n += 1;
        let tag = format!("shell:{}", self.act_n);
        self.backend.send(Command::Rpc {
            tag: tag.clone(),
            method: method.to_string(),
            params,
        });
        self.acts.push(Act {
            tag,
            key: key.to_string(),
            said,
            message,
            then: None,
        });
    }

    /// Call the daemon and go on with its answer. `message` as in [`Act`].
    pub(crate) fn act_then(
        &mut self,
        method: &'static str,
        params: Value,
        key: &str,
        message: Option<ChatMessage>,
        then: impl FnOnce(&mut MainView, &Value, &mut Window, &mut Context<MainView>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.start_act(method, params, key, Box::new(|_| None), message);
        if let Some(a) = self.acts.last_mut() {
            a.then = Some(Box::new(then));
        }
        cx.notify();
    }

    /// A call about `key` hasn't been answered yet.
    pub(crate) fn busy(&self, key: &str) -> bool {
        self.acts.iter().any(|a| a.key == key)
    }

    /// Show the answers that arrived.
    fn settle_acts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (done, wait): (Vec<Act>, Vec<Act>) =
            std::mem::take(&mut self.acts).into_iter().partition(|a| {
                matches!(
                    self.model.replies.get(&a.tag),
                    Some(Reply::Ok(_) | Reply::Err(_))
                )
            });
        self.acts = wait;
        for a in done {
            self.backend.clear_reply(&a.tag);
            match self.model.replies.remove(&a.tag) {
                Some(Reply::Err(e)) => {
                    if let Some(m) = a.message {
                        self.composer_err = Some(e.clone());
                        self.restore(m, window, cx);
                    }
                    if a.key != crate::composer::QUIET {
                        crate::toast::error(self, e);
                    }
                }
                Some(Reply::Ok(v)) => {
                    if let Some(t) = (a.said)(&v) {
                        crate::toast::push(self, t);
                    }
                    if let Some(then) = a.then {
                        then(self, &v, window, cx);
                    }
                }
                _ => {}
            }
        }
    }

    /// Send `text` to the chat of `crew`. `keep` is the message to put back in
    /// the box if that fails.
    fn say(&mut self, crew: &str, text: String, keep: Option<String>, cx: &mut Context<Self>) {
        self.start_act(
            method::CHAT_SEND,
            json!({"crew": crew, "text": text}),
            "chat",
            Box::new(|_| None),
            keep.map(|t| t.as_str().into()),
        );
        cx.notify();
    }

    pub(crate) fn clear_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_text(String::new(), window, cx);
        self.comp.files.clear();
    }

    /// Enter in the message box. With `now` it stops the answer being
    /// written instead of waiting for it.
    pub(crate) fn submit(&mut self, now: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if self.comp.reading > 0 {
            crate::toast::push(self, "Still reading an attachment");
            cx.notify();
            return;
        }
        if let Some(n) = self.transfers.holds_up(self.model.selected.as_ref()) {
            let m = format!("Still sending {} to the box", crate::box_files::shown(n));
            crate::toast::push(self, m);
            cx.notify();
            return;
        }
        if text.is_empty() && self.comp.files.is_empty() {
            return;
        }
        let message = ChatMessage {
            text: text.clone(),
            attachments: self
                .comp
                .files
                .iter()
                .map(|f| f.path.to_string_lossy().into_owned())
                .collect(),
        };
        self.composer_err = None;
        cx.notify();
        let clear = Self::clear_composer;
        if self.model.demo {
            self.backend.send(Command::Chat(text));
            clear(self, window, cx);
            return;
        }
        if self.nothing_yet() {
            // Nowhere to send it yet: pick the folder, then it goes there.
            self.open_folder(None, Some(message), window, cx);
            return;
        }
        if message.attachments.is_empty() && self.own_command(&text, window, cx) {
            return;
        }
        if let Some((project, session)) = self
            .model
            .cur_project()
            .map(|(p, s)| (p.project.id, s.map(|s| s.id)))
        {
            clear(self, window, cx);
            match session {
                None => self.start_chat(project, message, cx),
                Some(id) => self.send_chat(id, message, now, cx),
            }
            self.feed_scroll.scroll_to_bottom();
            return;
        }
        let Some(crew) = self.model.cur_crew().map(|c| c.crew.name.clone()) else {
            self.composer_err = Some(if self.model.live.is_none() {
                "Mellifer’s background service isn’t connected, so nothing was sent.".into()
            } else {
                "Pick a project in the sidebar first.".into()
            });
            return;
        };
        let on_run = self.model.cur_run().is_some();
        clear(self, window, cx);
        match composed(&text, on_run) {
            // Nothing can talk to a run that is already going, so this is
            // work for a new agent: check it over before it costs anything.
            None => crate::forms::new_agent(
                self,
                Some(crate::forms::Prefill {
                    text,
                    from: None,
                    repo: None,
                }),
                window,
                cx,
            ),
            Some(line) => {
                if on_run {
                    // The answer appears in the crew's chat.
                    self.select(format!("crew:{crew}"), cx);
                }
                self.say(&crew, line, Some(text), cx);
            }
        }
    }

    /// Keep the message box's hint in step with who it talks to.
    pub(crate) fn settle_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let want = if self.model.demo {
            return;
        } else if let Some((p, s)) = self.model.cur_project() {
            match s {
                Some(s) => format!("Message {}", crate::projects::agent_label(s.kind)),
                None if self.comp.both => format!("Ask both in {}", p.project.name),
                None => format!(
                    "Message {} in {}",
                    crate::projects::agent_label(self.next_agent()),
                    p.project.name
                ),
            }
        } else if let Some((cv, _, _)) = self.model.cur_run() {
            format!("Start another agent on {}, or type /status", cv.crew.name)
        } else if let Some(cv) = self.model.cur_crew() {
            format!(
                "Give {} a goal, or type /status, /pause, /resume",
                cv.crew.name
            )
        } else {
            "Say what you want done".to_string()
        };
        if want != self.placeholder {
            self.placeholder = want.clone();
            self.input
                .update(cx, |s, cx| s.set_placeholder(want, window, cx));
        }
    }

    /// Pick files to go with the message.
    fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.add_paths(paths, window, cx);
            });
        })
        .detach();
    }

    /// A click on a sidebar row: select it, and show it when the page on
    /// screen doesn't follow the selection.
    pub(crate) fn open_row(&mut self, key: String, cx: &mut Context<Self>) {
        let follows = key.starts_with("crew:") && self.page.is_agent_view();
        if !self.model.demo && !follows {
            self.go(Page::Session, cx);
        }
        if self.back_to_project(&key, cx) {
            return;
        }
        let chat = key.starts_with("chat:");
        let id = crate::projects::session_id(&key).filter(|_| chat);
        self.select(key, cx);
        if let Some(id) = id {
            pages::earlier::check(self, id, cx);
        }
    }

    /// Open the next session that needs you, after the current one.
    pub(crate) fn next_need(&mut self, cx: &mut Context<Self>) {
        let need = self.model.need_keys();
        if need.is_empty() {
            crate::toast::push(self, "Nothing needs you right now");
            cx.notify();
            return;
        }
        let cur = self.model.selected.as_deref();
        let next = match need.iter().position(|k| Some(k.as_str()) == cur) {
            Some(i) => need[(i + 1) % need.len()].clone(),
            None => need[0].clone(),
        };
        self.go(Page::Session, cx);
        self.select(next, cx);
    }

    /// Esc, if nothing on the page had a use for it. The other keys are in
    /// `keys.rs`.
    fn on_key(&mut self, ev: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if ev.keystroke.key == "escape" {
            if self.overlay != Overlay::None {
                self.close_overlay(window, cx);
            } else if self.pages.menu.take().is_some()
                || (self.page == Page::Review && pages::review::escape(self))
                || (self.page == Page::Ship && pages::ship::escape(self))
            {
                cx.notify();
            } else if self.page == Page::Settings {
                self.go(self.last_agent_view, cx);
            } else {
                // The caret stays in an open file: the next letters would be
                // shortcuts otherwise.
                self.focus_page(window, cx);
            }
        }
    }

    /// Switch the main card to `page`.
    pub(crate) fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        if page.is_agent_view() {
            self.last_agent_view = page;
        }
        self.pages.menu = None;
        if page != self.page {
            self.tick_gen += 1;
            self.ticking = false;
        }
        self.page = page;
        cx.notify();
    }

    /// Fill the loaded pane with the session `key`. What opens a session is
    /// `select` (panes.rs).
    pub(crate) fn show_key(&mut self, key: String, cx: &mut Context<Self>) {
        self.insp = Default::default();
        self.composer_err = None;
        if !self.model.demo && self.model.selected.as_ref() != Some(&key) {
            // The old session must not stand in for the new one meanwhile: the
            // Terminal tab would open its folder.
            // What was seen of the new one last time is right until it answers.
            self.recall(&key);
        }
        self.model.selected = Some(key.clone());
        self.want = Some(key.clone());
        self.backend.send(Command::Select(key));
        if let Some(m) = self.backend.poll() {
            self.apply(m);
        }
        self.feed_scroll.scroll_to_bottom();
        cx.notify();
    }
}

/// The crew-chat line for what was typed: a command as it is, plain text as a
/// goal. `None` for plain text on a run, which starts another agent instead.
fn composed(text: &str, on_run: bool) -> Option<String> {
    if text.starts_with('/') {
        Some(text.to_string())
    } else if on_run {
        None
    } else {
        Some(format!("/goal {text}"))
    }
}

/// A tooltip with `t`.
pub(crate) fn tip(
    t: impl Into<gpui::SharedString>,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let t = t.into();
    move |window, cx| Tooltip::new(t.clone()).build(window, cx)
}

/// Changes when anything arrives in the conversation.
fn feed_size(m: &Model) -> (usize, usize) {
    let Some(s) = &m.session else { return (0, 0) };
    let text = s.feed.iter().rev().take(2).map(|i| match i {
        FeedItem::Prose(t) | FeedItem::User(t) | FeedItem::System(t) => t.len(),
        FeedItem::End { text, .. } => text.len(),
        FeedItem::Tool { .. } | FeedItem::Files(_) => 0,
    });
    (s.feed.len(), text.sum())
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_ticker(cx);
        self.settle_panes(window, cx);
        crate::forms::settle(self, window, cx);
        for pane in self.panes_on_screen() {
            self.in_pane(pane, |v| {
                crate::tabs::prepare(v, window, cx);
                v.settle_acts(window, cx);
                v.settle_draft(window, cx);
            });
        }
        // An answer may have opened a tab.
        self.settle_panes(window, cx);
        pages::changes::settle(self, cx);
        let lists = matches!(self.irail, inspect::FILES | inspect::CHANGES);
        let seen = lists && self.page == Page::Session && self.inspector_shown();
        self.backend.show_files(seen);
        self.begin_parts();
        let size = StyleRefinement::default;
        let bar = crate::shell::TITLE_BAR.then(|| {
            let h = px(crate::shell::TITLE_BAR_H);
            self.part(What::Bar, size().w_full().h(h).flex_none(), cx)
        });
        let settings = self.page == Page::Settings;
        let rail = (!settings).then(|| {
            let style = size().w(px(RAIL_W)).h_full().flex_none();
            self.part(What::Rail, style, cx)
        });
        let side = (!settings && self.pages.settings.sidebar()).then(|| {
            let w = px(crate::fold::sidebar_width(self));
            self.part(What::Sidebar, size().w(w).h_full().flex_none(), cx)
        });
        let main = if settings {
            self.part(What::Page, size().flex_1().min_w_0().h_full(), cx)
        } else {
            self.render_main(cx).into_any_element()
        };
        let status = (!prefs::STATUS.hides("bar") || self.model.trouble.is_some())
            .then(|| self.part(What::Status, size().w_full().h(px(24.)).flex_none(), cx));
        let over = size().absolute().top_0().left_0().size_full();
        let over = self.part(What::Over, over, cx);
        self.end_parts(cx);
        let row = div().flex().flex_1().min_h_0().children(rail);
        div()
            .relative()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .menu(cx, crate::context::general)
            .size_full()
            .flex()
            .flex_col()
            .bg(c(BG))
            .font_family(sans())
            .text_size(ts(14.))
            .text_color(c(INK))
            .child(fx::part())
            .children(bar)
            .child(match crate::fold::on_right() {
                true => row.child(main).children(side),
                false => row.children(side).child(main),
            })
            .children(status)
            .child(over)
    }
}

/// A row that takes the width there is.
fn wide(row: impl IntoElement) -> AnyElement {
    div().flex_1().min_w_0().child(row).into_any_element()
}

impl MainView {
    pub(crate) fn render_part(
        &mut self,
        what: What,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match what {
            What::Bar if crate::shell::TITLE_BAR => self.render_title(window, cx),
            What::Bar => wide(self.render_vbar(cx)),
            What::Top => {
                let s = self.model.session.clone().unwrap_or_default();
                wide(self.render_top(&s, cx))
            }
            What::Rail => self.render_rail(cx).into_any_element(),
            What::Sidebar => self.render_sidebar(cx).into_any_element(),
            What::Page => {
                if self.page == Page::Goal {
                    self.settle_goals(window);
                }
                self.render_page(cx)
            }
            What::Inspector => self.render_inspector(cx).into_any_element(),
            What::Status => wide(self.render_status(cx)),
            What::Strip(pane) => self.tab_strip(pane, cx).into_any_element(),
            What::Pane(pane) => self.render_pane_body(pane, window, cx),
            What::Message(pane) => self.render_message_box(pane, window, cx),
            What::Over => self.render_over(window, cx),
        }
    }

    /// One row for all of it: search over the sidebar, then tabs.
    fn render_title(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let row = (self.page != Page::Settings).then(|| {
            let search = div()
                .w(px(crate::fold::sidebar_width(self)))
                .flex_none()
                .px(px(8.))
                .child(self.search_box(cx));
            let bar = self.render_vbar(cx);
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .items_center()
                .map(|d| match crate::fold::on_right() {
                    true => d.child(bar).child(search),
                    false => d.child(search).child(bar),
                })
                .into_any_element()
        });
        crate::shell::title_bar(row, window).into_any_element()
    }

    /// Any page but the session's.
    fn render_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let page = div().flex_1().min_w_0().min_h_0().flex();
        if self.page == Page::Settings {
            return page
                .bg(c(PAN))
                .overflow_hidden()
                .child(pages::render(Page::Settings, self, cx))
                .into_any_element();
        }
        let page = page.flex_col().child(pages::render(self.page, self, cx));
        motion::rise(page, ("page-in", self.page as usize), 0, 8.).into_any_element()
    }

    /// What floats over the window.
    fn render_over(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let overlay = match self.overlay {
            Overlay::None => None,
            Overlay::Help => Some(overlay::help(self, window.viewport_size(), cx)),
            Overlay::Palette => Some(overlay::palette(self, window.viewport_size(), cx)),
            Overlay::Inbox => Some(crate::inbox::render(self, window.viewport_size(), cx)),
            Overlay::Form => crate::forms::render(self, window.viewport_size(), cx),
        };
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .children(crate::away::render(self, window, cx))
            .children(crate::fold::dragging(self, cx))
            .children(overlay)
            .children(crate::context::render(self, cx))
            .children(crate::transfers::render(self, cx))
            .child(crate::toast::render(self, window, cx))
            .into_any_element()
    }
}

// ---------------------------------------------------------------- rail

impl MainView {
    fn render_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let crewless = self.crewless();
        let item = |ix: usize,
                    name: &'static str,
                    active: bool,
                    badge: Option<usize>,
                    cx: &mut Context<Self>| {
            div()
                .id(("rail", ix))
                .relative()
                .size(px(34.))
                .rounded(rd(8.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(active, |d| d.bg(mellifer_ui::selected()))
                .when(!active, |d| d.hover(|s| s.bg(mellifer_ui::hover())))
                .child(icon(name, 17., if active { INK } else { MUTE }))
                .when_some(badge, |d, n| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(1.))
                            .right(px(0.))
                            .size(px(17.))
                            .rounded_full()
                            .bg(c(HI))
                            .border_1()
                            .border_color(c(LINE2))
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family(mono())
                            .text_size(cs(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(INK))
                            .child(n.to_string()),
                    )
                })
                .tooltip(tip(if crewless && name == "team" {
                    "Crews"
                } else {
                    rail_name(name)
                }))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    match ix {
                        0 => this.go(this.last_agent_view, cx),
                        i if Page::RAIL.get(i).is_some_and(|r| r.1 == Page::Search) => {
                            pages::search::open(this, window, cx)
                        }
                        i if i < Page::RAIL.len() => this.go(Page::RAIL[i].1, cx),
                        // phone (demo only, nothing behind it), keyboard, settings
                        i if i == Page::RAIL.len() + 1 => this.open_overlay("help", window, cx),
                        i if i == Page::RAIL.len() + 2 => this.go(Page::Settings, cx),
                        _ => {}
                    }
                }))
        };

        let mut top = div().flex().flex_col().items_center().gap(px(4.));
        for (ix, (name, page)) in Page::RAIL.iter().enumerate() {
            // Without a crew the other pages would all be empty.
            if crewless && page.needs_crew() && *page != Page::Team {
                continue;
            }
            // Nothing behind them in the demo.
            if self.model.demo && matches!(page, Page::Board | Page::Search | Page::Schedules) {
                continue;
            }
            if prefs::RAIL.hides(name) {
                continue;
            }
            let badge = if *name == "review" {
                self.model.review_badge
            } else {
                None
            };
            let active = if ix == 0 {
                self.page.is_agent_view()
            } else {
                self.page == *page
            };
            top = top.child(item(ix, name, active, badge, cx));
        }
        let mut bottom = div().flex().flex_col().items_center().gap(px(4.));
        for (ix, name) in RAIL_BOTTOM.iter().enumerate() {
            if *name != "settings" && !self.model.demo {
                continue;
            }
            let ix = ix + Page::RAIL.len();
            bottom = bottom.child(item(ix, name, self.page == Page::Settings, None, cx));
        }

        div()
            .relative()
            .w(px(RAIL_W))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            // Room for the window's traffic lights (see main.rs).
            .pt(px(if crate::shell::TITLE_BAR {
                8.
            } else {
                TRAFFIC_LIGHTS_H
            }))
            .pb(px(10.))
            // The title bar has the logo where there is one.
            .when(!crate::shell::TITLE_BAR, |d| {
                d.child(
                    div()
                        .size(px(40.))
                        .mb(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(img("logo.svg").size(px(24.))),
                )
            })
            .child(top)
            .child(div().flex_1())
            .child(bottom)
            .when(!crate::shell::TITLE_BAR, |d| {
                d.child(
                    drag_space()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(px(RAIL_W))
                        .h(px(TRAFFIC_LIGHTS_H)),
                )
            })
    }
}

/// One line that ends in an ellipsis when it doesn't fit.
pub(crate) fn clipped(d: Div) -> Div {
    d.min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

/// Where a sidebar row's button sits: over the end of the name, there only
/// while the mouse is on the row (its `group` is `"row"`) or its menu is open.
fn on_hover(open: bool, selected: bool) -> Div {
    div()
        .absolute()
        .right(px(3.))
        .top(px(2.))
        .rounded(rd(6.))
        .bg(c(if selected { HI } else { HOVER }))
        .when(!open, |d| {
            d.opacity(0.).group_hover("row", |s| s.opacity(1.))
        })
}

/// The agent's own mark: which one a chat is with.
pub(crate) fn agent_mark(a: Agent) -> Div {
    agent_logo(a, 14.)
}

pub(crate) fn agent_logo(a: Agent, size: f32) -> Div {
    let (name, color) = match a {
        Agent::Claude => ("claude", AGENT_CLAUDE),
        Agent::Codex => ("codex", INK2),
        Agent::Other(_) => return crate::agents::letter_mark(a, size),
    };
    div().flex().flex_none().child(icon(name, size, color))
}

/// What a rail icon opens, for its tooltip.
fn rail_name(icon: &str) -> &'static str {
    match icon {
        "sessions" => "Sessions",
        "board" => "Board",
        "search" => "Search in all chats",
        "clock" => "Schedules",
        "inbox" => "Tasks",
        "review" => "Review",
        "ship" => "Ship",
        "boxes" => "Boxes",
        "team" => "Team",
        "usage" => "Usage",
        "access" => "Access",
        "audit" => "Audit",
        "phone" => "Phone",
        "keyboard" => "Keyboard shortcuts",
        _ => "Settings",
    }
}

// ---------------------------------------------------------------- sidebar

impl MainView {
    /// Opens the palette.
    fn search_box(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .id("cmdk")
            .cursor_pointer()
            .hover(|s| s.border_color(c(FLOAT_LINE)))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.open_palette(window, cx);
            }))
            .h(px(28.))
            .flex_none()
            .rounded(rd(8.))
            .bg(c(RAI))
            .border_1()
            .border_color(c(LINE))
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(8.))
            .pr(px(6.))
            .child(icon("search", 13., MUTE))
            .child(text("Search or run…", 13., DIM).flex_1())
            .child(kbd(self.keys.show("palette")))
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let m = &self.model;
        // What everyone comes here to do is the first row.
        let place = self
            .model
            .cur_project()
            .map(|(p, _)| p.project.name.clone())
            .filter(|_| !m.demo);
        let head = div()
            .id("new-agent")
            .h(dn(28.))
            .px(px(8.))
            .rounded(rd(6.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .hover(|s| s.bg(mellifer_ui::hover()))
            .active(|s| s.bg(mellifer_ui::pressed()))
            .child(icon("plus", 13., INK))
            .child(
                text(if m.demo { "New agent" } else { "New chat" }, 13., INK)
                    .font_weight(FontWeight::MEDIUM)
                    .flex_none(),
            )
            .children(place.map(|p| clipped(text(p, 12., DIM)).flex_1()))
            .child(div().ml_auto().child(kbd(self.keys.show("chat.new"))))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                if this.model.demo {
                    crate::forms::new_agent(this, None, window, cx);
                } else {
                    this.new_chat(window, cx);
                }
            }));

        let need = div()
            .id("need-you")
            .cursor_pointer()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                if this.model.demo {
                    this.next_need(cx);
                } else {
                    crate::inbox::open(this, window, cx);
                }
            }))
            .h(px(32.))
            .flex_none()
            .rounded(rd(8.))
            .bg(c(AMBB))
            .border_1()
            .border_color(c(BORDER_STRONG))
            .flex()
            .items_center()
            .pl(px(10.))
            .pr(px(8.))
            .child(
                text(
                    if m.demo {
                        format!("{} sessions need you", m.need_count)
                    } else {
                        crate::away::need_label(m)
                    },
                    14.,
                    INK,
                )
                .font_weight(FontWeight::MEDIUM)
                .flex_1(),
            )
            .child(kbd(if m.demo { "N" } else { "I" }));

        let lost = m.trouble.is_some() && m.live.is_some();
        let mut tree = div().flex().flex_col();
        for b in &m.boxes {
            let folded = self.folded.contains(&b.name);
            let bon = b.key.is_some() && m.selected == b.key;
            let fold = b.name.clone();
            let (mkey, mname) = (b.key.clone(), b.name.clone());
            tree = tree.child(
                div()
                    .id(SharedString::from(format!("bx-{}", b.name)))
                    .menu(cx, move |_| {
                        crate::context::machine(mkey.clone(), mname.clone())
                    })
                    .group("row")
                    .h(dn(28.))
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .rounded(rd(6.))
                    .gap(px(6.))
                    .when(bon, |d| d.bg(mellifer_ui::selected()))
                    .when_some(b.key.clone(), |d, k| {
                        d.cursor_pointer()
                            .when(!bon, |d| d.hover(|s| s.bg(mellifer_ui::hover())))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.open_row(k.clone(), cx);
                            }))
                    })
                    .child(
                        div()
                            .id("fold")
                            .cursor_pointer()
                            // A bigger target than the 12px icon.
                            .m(px(-6.))
                            .p(px(6.))
                            .child(icon(
                                if folded {
                                    "chevron-right"
                                } else {
                                    "chevron-down"
                                },
                                12.,
                                INK,
                            ))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if !this.folded.remove(&fold) {
                                    this.folded.insert(fold.clone());
                                }
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    )
                    .child(
                        text(b.name.clone(), 13., INK)
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex_none()
                            .whitespace_nowrap(),
                    )
                    .child(
                        text(b.meta.clone(), 12., if b.down { RED } else { DIM })
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis(),
                    )
                    .child(if m.demo {
                        div().size(px(24.)).flex_none().into_any_element()
                    } else {
                        let on = b
                            .key
                            .as_deref()
                            .and_then(|k| k.strip_prefix("box:"))
                            .map(str::to_string);
                        div()
                            .id("add-project")
                            .size(px(24.))
                            .flex_none()
                            .rounded(rd(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .opacity(0.)
                            .group_hover("row", |s| s.opacity(1.))
                            .hover(|s| s.bg(mellifer_ui::hover()))
                            .tooltip(tip("Open a folder here"))
                            .child(icon("folder", 13., MUTE))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                this.open_folder(on.clone(), None, window, cx);
                            }))
                            .into_any_element()
                    }),
            );
            if folded {
                continue;
            }
            if b.projects.is_empty() {
                tree = tree.child(
                    div()
                        .h(dn(28.))
                        .flex()
                        .items_center()
                        .pl(px(26.))
                        .child(text("No projects yet", 13., DIM)),
                );
            }
            let on = b
                .key
                .as_deref()
                .and_then(|k| k.strip_prefix("box:"))
                .map(str::to_string);
            let add = (!m.demo && m.live.is_some()).then(|| {
                div()
                    .id(SharedString::from(format!("open-{}", b.name)))
                    .h(dn(28.))
                    .mt(px(8.))
                    .pl(px(14.))
                    .rounded(rd(6.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(mellifer_ui::hover()))
                    .active(|s| s.bg(mellifer_ui::pressed()))
                    .child(icon("folder", 12., DIM))
                    .child(text("Open a folder", 13., MUTE))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_folder(on.clone(), None, window, cx);
                    }))
            });
            let gone = |k: &str| self.toasts.removals.hides(k);
            let shown = b.projects.iter();
            let shown = shown.filter(|p| !p.key.as_deref().is_some_and(gone));
            for (pix, p) in shown.enumerate() {
                let pkey = p.key.clone();
                let pon = pkey.is_some() && m.selected == pkey;
                let (pid, mkey, mname) = (p.id, p.key.clone(), p.name.clone());
                let fold = format!("project:{}:{}", b.name, p.name);
                let shut = self.folded.contains(&fold);
                tree = tree.child(
                    div()
                        .id(SharedString::from(format!(
                            "pj-{}-{}-{}",
                            b.name,
                            p.name,
                            p.id.unwrap_or_default()
                        )))
                        .group("row")
                        .relative()
                        .when(pix > 0, |d| d.mt(dn(8.)))
                        .menu(cx, move |v| {
                            crate::context::project(v, pid, mkey.clone(), mname.clone())
                        })
                        .rounded(rd(6.))
                        .when(
                            pon || pkey.as_ref().is_some_and(|k| crate::context::lit(self, k)),
                            |d| d.bg(mellifer_ui::selected()),
                        )
                        .when_some(pkey, |d, k| {
                            d.cursor_pointer()
                                .when(!pon, |d| d.hover(|s| s.bg(mellifer_ui::hover())))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.open_row(k.clone(), cx);
                                }))
                        })
                        .h(dn(28.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .pl(px(14.))
                        .pr(px(8.))
                        .gap(px(6.))
                        .child(
                            div()
                                .id("fold")
                                .cursor_pointer()
                                .m(px(-6.))
                                .p(px(6.))
                                .child(icon(
                                    if shut {
                                        "chevron-right"
                                    } else {
                                        "chevron-down"
                                    },
                                    12.,
                                    DIM,
                                ))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    if !this.folded.remove(&fold) {
                                        this.folded.insert(fold.clone());
                                    }
                                    cx.stop_propagation();
                                    cx.notify();
                                })),
                        )
                        .child(
                            clipped(text(p.name.clone(), 13., if pon { INK } else { INK2 }))
                                .font_weight(FontWeight::MEDIUM)
                                .flex_1(),
                        )
                        .children(
                            p.count
                                .or_else(|| {
                                    let gone = |k: &str| self.toasts.removals.hides(k);
                                    let left = p.sessions.iter().filter(|s| !gone(&s.key));
                                    shut.then(|| left.count())
                                })
                                .filter(|n| *n > 0)
                                .map(|n| text(n.to_string(), 12., DIM).flex_none()),
                        )
                        // A folded project shows its chats' mark.
                        .children(
                            shut.then(|| self.unread_in(p.sessions.iter().map(|s| s.key.clone())))
                                .flatten()
                                .map(crate::away::mark),
                        )
                        .children(p.id.map(|id| {
                            let open = self.menu_open(&format!("project-menu-{id}"));
                            on_hover(open, pon).child(self.project_menu(id, cx))
                        })),
                );
                if shut {
                    continue;
                }
                for s in p.sessions.iter().filter(|s| !gone(&s.key)) {
                    let on = m.selected.as_deref() == Some(s.key.as_str());
                    let key = s.key.clone();
                    let (mkey, mname) = (s.key.clone(), s.name.clone());
                    let sid = crate::projects::session_id(&s.key);
                    // Only what asks for attention gets a mark; a chat that
                    // just sits there has none.
                    let unread = self.unread(&s.key);
                    let look = m.row_look(s);
                    let mark = || fx::mark(("side", &s.key), look.0, look.1, 10.);
                    // One that asks has its mark already.
                    let asks = unread == Some(Dot::Needs);
                    let loud = (look.0.moves() && !asks) || (s.dot == Dot::Red && sid.is_none());
                    let lead = if s.key.starts_with("term:") {
                        icon("terminal", 13., MUTE).into_any_element()
                    } else if s.chip {
                        icon("bot", 13., MUTE).into_any_element()
                    } else if let Some(a) = self.agent_of(&s.key) {
                        agent_mark(a).into_any_element()
                    } else {
                        mark().into_any_element()
                    };
                    tree = tree.child(
                        div()
                            .id(SharedString::from(format!("sl-{}", s.key)))
                            .group("row")
                            .relative()
                            .menu(cx, move |v| {
                                crate::context::session(v, &mkey, &mname, false)
                            })
                            .h(dn(28.))
                            .flex()
                            .flex_none()
                            .items_center()
                            .pl(px(30.))
                            .pr(px(8.))
                            .gap(px(8.))
                            .rounded(rd(6.))
                            .cursor_pointer()
                            .when(on || crate::context::lit(self, &s.key), |d| {
                                d.bg(mellifer_ui::selected())
                            })
                            .when(!on, |d| d.hover(|s| s.bg(mellifer_ui::hover())))
                            .active(|s| s.bg(mellifer_ui::pressed()))
                            .child(
                                div()
                                    .w(px(16.))
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_center()
                                    .child(lead),
                            )
                            .child(
                                clipped(text(
                                    s.name.clone(),
                                    13.,
                                    if on || unread.is_some() { INK } else { INK2 },
                                ))
                                .when(unread.is_some(), |d| d.font_weight(FontWeight::SEMIBOLD))
                                .flex_1(),
                            )
                            .when(sid.is_none() && !s.state.is_empty(), |d| {
                                d.child(
                                    text(s.state.clone(), 12., DIM)
                                        .flex_none()
                                        .whitespace_nowrap(),
                                )
                            })
                            .children(unread.map(|u| {
                                div()
                                    .w(px(14.))
                                    .flex()
                                    .flex_none()
                                    .justify_center()
                                    .child(crate::away::mark(u))
                            }))
                            .when(loud && (sid.is_some() || !m.demo), |d| {
                                d.child(
                                    div()
                                        .w(px(14.))
                                        .flex()
                                        .flex_none()
                                        .justify_center()
                                        .child(mark()),
                                )
                            })
                            .when_some(p.id.zip(sid), |d, (project, id)| {
                                let open = self.menu_open(&format!("session-menu-{id}"));
                                d.child(on_hover(open, on).child(self.session_menu(
                                    &s.key,
                                    s.name.clone().into(),
                                    project,
                                    cx,
                                )))
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.open_row(key.clone(), cx);
                            })),
                    );
                }
            }
            tree = tree.children(add);
        }

        div()
            .relative()
            .w(px(crate::fold::sidebar_width(self)))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .pt(px(8.))
            .px(px(8.))
            .pb(px(8.))
            .gap(px(8.))
            .map(|d| match crate::fold::on_right() {
                true => d.border_l_1(),
                false => d.border_r_1(),
            })
            .border_color(c(LINE))
            .child(crate::fold::edge(cx))
            .when(!crate::shell::TITLE_BAR, |d| d.child(self.search_box(cx)))
            .child(head)
            .when(m.demo || m.need_count > 0, |d| d.child(need))
            .child(
                div()
                    .id("sidebar-tree")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    // One computer needs no heading.
                    .when(m.boxes.len() > 1, |d| {
                        d.child(
                            div()
                                .px(px(8.))
                                .pb(px(4.))
                                .child(text("Boxes", 12., DIM).font_weight(FontWeight::MEDIUM)),
                        )
                    })
                    .child(tree)
                    // Once it was there, the status bar says that it is gone.
                    .when_some(m.offline.clone().filter(|_| !lost), |d, why| {
                        d.child(div().px(px(8.)).pt(px(12.)).child(text(why, 12.5, DIM)))
                    })
                    .when(m.trouble.is_some() && !lost, |d| {
                        d.child(div().px(px(8.)).pt(px(10.)).flex().child(retry(cx)))
                    })
                    .children(crate::home::sidebar_rows(self, cx))
                    .children(pages::start::sidebar_row(self, cx)),
            )
    }
}

/// Try the daemon again, starting it if it isn't running.
pub(crate) fn retry(cx: &mut Context<MainView>) -> gpui::Stateful<Div> {
    button_sm(BtnKind::Default)
        .id("retry")
        .cursor_pointer()
        .child("Try again")
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.backend.send(Command::Connect);
            crate::toast::push(this, "Trying again…");
            cx.notify();
        }))
}

// ---------------------------------------------------------------- main card

impl MainView {
    fn render_main(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let size = || StyleRefinement::default().w_full().flex_none();
        let main = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .bg(c(PAN))
            .overflow_hidden()
            .when(!crate::shell::TITLE_BAR && self.page.is_agent_view(), |d| {
                d.child(self.part(What::Bar, size().h(px(40.)), cx))
            });
        if self.page != Page::Session {
            let style = StyleRefinement::default().flex_1().min_h_0().w_full();
            return main.child(self.part(What::Page, style, cx));
        }
        // The launcher has the pane to itself.
        let alone = self.launching()
            && self.tab == crate::panes::TAB_CHAT
            && self.panes_on_screen().len() < 2;
        let row = !alone && !self.header_in_bar();
        let panes = |v: &mut Self, cx: &mut Context<Self>| {
            let body = div().flex().flex_1().min_h_0().child(v.render_panes(cx));
            if !v.inspector_shown() {
                return body;
            }
            let w = px(if v.panel_optional() { 288. } else { 340. });
            let style = StyleRefinement::default().w(w).h_full().flex_none();
            body.child(v.part(What::Inspector, style, cx))
        };
        main.when(row, |d| {
            d.child(self.part(What::Top, size().h(px(34.)), cx))
        })
        .child(panes(self, cx))
    }

    fn render_vbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut seg = div()
            .flex()
            .items_center()
            .p(px(2.))
            .flex_none()
            .rounded(rd(8.))
            .bg(c(SEG))
            .border_1()
            .border_color(c(LINE2));
        for (ix, (label, page)) in Page::AGENT_VIEWS.iter().enumerate() {
            let page = *page;
            let on = self.page == page;
            seg = seg.child(
                div()
                    .id(("view", ix))
                    .h(px(24.))
                    .px(px(10.))
                    .rounded(rd(6.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(on, |d| d.bg(mellifer_ui::selected()))
                    .child(
                        text(*label, 13., if on { INK } else { MUTE })
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.go(page, cx);
                    })),
            );
        }

        let agents = self.page.is_agent_view();
        let header = self.page == Page::Session && self.header_in_bar();
        let (left, right) = if header {
            let s = self.model.session.clone().unwrap_or_default();
            let (left, right) = self.top_parts(&s, cx);
            (Some(left.pl(px(8.))), right)
        } else {
            (None, Vec::new())
        };
        div()
            .h(px(40.))
            .flex()
            .min_w_0()
            .items_center()
            .px(px(8.))
            .gap(px(8.))
            .map(|d| {
                if crate::shell::TITLE_BAR {
                    d.flex_1()
                } else {
                    d.flex_none().border_b_1().border_color(c(LINE))
                }
            })
            .when(self.page == Page::Session && !header, |d| {
                d.child(self.bar_tabs(cx))
            })
            .children(left)
            .when(agents && self.page != Page::Session, |d| {
                d.child(mono_text(pages::crumb(self.page, self), 13., INK2).whitespace_nowrap())
            })
            // Always enough bar left to move the window by.
            .child(crate::shell::drag_area().min_w(px(80.)))
            .children(right)
            // Project, Goal and Swarm are a crew's.
            .when(agents && !self.crewless(), |d| d.child(seg))
    }

    fn render_top(&self, s: &SessionView, cx: &mut Context<Self>) -> impl IntoElement {
        let (left, right) = self.top_parts(s, cx);
        div()
            .h(px(34.))
            .flex_none()
            .flex()
            .items_center()
            .px(px(16.))
            .gap(px(12.))
            .border_b_1()
            .border_color(c(LINE))
            .child(left.flex_1())
            .children(right)
    }

    /// Several panes, each with its own tabs: the header of the focused one
    /// takes the tabs' place in the title bar.
    fn header_in_bar(&self) -> bool {
        crate::shell::TITLE_BAR && self.panes_on_screen().len() > 1
    }

    /// What is open, and what can be done with it.
    fn top_parts(&self, s: &SessionView, cx: &mut Context<Self>) -> (Div, Vec<AnyElement>) {
        let small_btn = |id: &'static str, ic: &'static str, label: &'static str| {
            div()
                .id(id)
                .h(px(30.))
                .px(px(10.))
                .rounded(rd(8.))
                .border_1()
                .border_color(c(LINE2))
                .bg(c(RAI))
                .flex()
                .items_center()
                .gap(px(7.))
                .cursor_pointer()
                .when(!ic.is_empty(), |d| d.child(icon(ic, 13., MUTE)))
                .child(text(label, 13., MUTE).font_weight(FontWeight::MEDIUM))
        };
        let demo = self.model.demo;
        let presence = div()
            .flex()
            .items_center()
            .child(avatar("A", 24., true))
            .child(div().ml(px(-6.)).child(avatar("M", 24., true)))
            .child(
                div()
                    .ml(px(4.))
                    .size(px(18.))
                    .rounded_full()
                    .border_1()
                    .border_color(c(LINE2))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("plus", 10., MUTE)),
            );

        let left = div().min_w_0().flex().items_center().gap(px(8.)).map(|d| {
            if s.place.is_empty() {
                return d.child(clipped(mono_text(s.subtitle.clone(), 13.5, MUTE)));
            }
            let full = gpui::SharedString::from(s.subtitle.clone());
            let path = s.cwd.as_ref().map(|p| p.display().to_string());
            // A project with nothing open is its own title.
            let title = (!s.place.starts_with(&s.title)).then(|| s.title.clone());
            d.children(title.map(|t| clipped(text(t, 13., INK2))))
                .child(
                    text(crate::looks::cost(&s.place), 13., MUTE)
                        .flex_none()
                        .whitespace_nowrap()
                        .id("place")
                        .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                        .when_some(path, |d, path| {
                            d.cursor_pointer()
                                .hover(|s| s.text_color(c(INK2)))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        path.clone(),
                                    ));
                                    crate::toast::push(this, "Copied the path");
                                    cx.notify();
                                }))
                        }),
                )
        });
        let right = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .when(!demo, |d| d.children(self.run_controls(cx)))
            .when(demo || s.pr_url.is_some(), |d| {
                d.child(small_btn("open-pr", "arrow-up", "Open PR").when_some(
                    s.pr_url.clone(),
                    |d, url| {
                        d.on_click(move |_: &ClickEvent, _, cx: &mut App| {
                            pages::open_web_url(&url, cx)
                        })
                    },
                ))
            })
            .when_some(self.pr_to_draft(), |d, id| {
                d.child(
                    small_btn("draft-pr", "arrow-up", "Draft PR").on_click(cx.listener(
                        move |this, _: &ClickEvent, window, cx| {
                            crate::forms::draft_pr_for(this, id, window, cx)
                        },
                    )),
                )
            })
            .when(demo, |d| d.child(presence))
            .child(self.pane_buttons(cx))
            .when(self.panel_optional(), |d| {
                let on = self.pages.settings.panel();
                let n = inspect::badge(&self.model, 2);
                d.children(n.map(|n| {
                    let what = if n == 1 { "change" } else { "changes" };
                    let keys = self.keys.show("changes.open");
                    pages::changes::quiet("changes-open", format!("{n} {what}"))
                        .tooltip(tip(format!("Read them ({keys})")))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            pages::changes::open(this, cx);
                        }))
                }))
                .child(
                    div()
                        .id("panel")
                        .h(px(26.))
                        .px(px(6.))
                        .rounded(rd(6.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(5.))
                        .cursor_pointer()
                        .when(on, |d| d.bg(mellifer_ui::selected()))
                        .when(!on, |d| d.hover(|s| s.bg(mellifer_ui::hover())))
                        .tooltip(tip(format!(
                            "Files and changes ({})",
                            self.keys.show("panel")
                        )))
                        .child(icon("panel-right", 15., if on { INK } else { MUTE }))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            pages::settings::toggle_panel(this, cx);
                        })),
                )
            });
        (left, vec![right.into_any_element()])
    }

    /// A chat's side panel is closed until wanted; a crew's is always there.
    pub(crate) fn panel_optional(&self) -> bool {
        !self.model.demo && self.model.cur_crew().is_none() && self.model.cur_project().is_some()
    }

    /// The selected goal, or the crew's newest, that is done and has no pull
    /// request yet.
    fn pr_to_draft(&self) -> Option<i64> {
        let m = &self.model;
        let (st, cv) = (m.live.as_deref()?, m.cur_crew()?);
        let goal = m.cur_run().map(|(_, g, _)| g.goal.id);
        crate::forms::pr_candidates(st)
            .iter()
            .find(|p| p.crew == cv.crew.name && goal.is_none_or(|g| g == p.id))
            .map(|p| p.id)
    }

    /// Stop, Pause and Resume for the selected run or crew.
    fn run_controls(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let m = &self.model;
        let btn = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .h(px(30.))
                .px(px(10.))
                .rounded(rd(8.))
                .border_1()
                .border_color(c(LINE2))
                .bg(c(RAI))
                .flex()
                .flex_none()
                .items_center()
                .cursor_pointer()
                .hover(|s| s.bg(mellifer_ui::hover()))
                .child(text(label, 13., MUTE).font_weight(FontWeight::MEDIUM))
        };
        let mut out = Vec::new();
        // A chat's Stop is in the message box.
        if m.cur_project().is_some() {
        } else if let Some((_, g, r)) = m.cur_run() {
            let (goal, run) = (g.goal.id, r.id);
            let key = format!("goal:{goal}");
            if self.busy(&key) {
                return vec![text("Working…", 13., DIM).flex_none().into_any_element()];
            }
            if r.status.is_live() {
                let k = key.clone();
                out.push(
                    btn("run-stop", "Stop")
                        .tooltip(tip("Stop this agent. You can resume it later."))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.act(
                                method::RUN_STOP,
                                json!({"run_id": run}),
                                &k,
                                |_| Some("Stopping the agent".into()),
                                cx,
                            );
                        }))
                        .into_any_element(),
                );
            }
            let stopped = g.runs.iter().any(|r| r.status == RunStatus::Stopped);
            let st = g.goal.status;
            if inspect::out_of_budget(g) {
                // The card in the conversation offers to raise it.
            } else if st == GoalStatus::Paused || (st.is_open() && stopped) {
                out.push(
                    btn("goal-resume", "Resume goal")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.act(
                                method::RESUME,
                                json!({"goal_id": goal}),
                                &key,
                                move |v| Some(inspect::resumed(goal, v)),
                                cx,
                            );
                        }))
                        .into_any_element(),
                );
            } else if st.is_open() {
                out.push(
                    btn("goal-pause", "Pause goal")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.act(
                                method::PAUSE,
                                json!({"goal_id": goal}),
                                &key,
                                move |_| Some(format!("Goal #{goal} is paused")),
                                cx,
                            );
                        }))
                        .into_any_element(),
                );
            }
        } else if let Some(cv) = m.cur_crew() {
            // Through the chat, so the crew's answer shows up there.
            let open = |paused: bool| {
                cv.goals.iter().any(|g| {
                    g.goal.status.is_open() && (g.goal.status == GoalStatus::Paused) == paused
                })
            };
            for (on, id, label, line) in [
                (open(false), "crew-pause", "Pause all", "/pause"),
                (open(true), "crew-resume", "Resume all", "/resume"),
            ] {
                if on {
                    let crew = cv.crew.name.clone();
                    out.push(
                        btn(id, label)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.say(&crew, line.to_string(), None, cx);
                            }))
                            .into_any_element(),
                    );
                }
            }
        }
        out
    }

    pub(crate) fn render_conversation(
        &self,
        s: &SessionView,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // Nothing picked in a project, or no project yet: start here.
        if self.launching() {
            let pane = self.panes.cur;
            let p = self.model.cur_project().map(|(p, _)| p);
            return div()
                .flex_1()
                .min_w_0()
                .relative()
                .group("feed-drop")
                .on_drop(
                    cx.listener(move |this, files: &gpui::ExternalPaths, window, cx| {
                        this.focus_pane(pane);
                        this.add_paths(files.paths().to_vec(), window, cx);
                    }),
                )
                .map(|d| match p {
                    Some(p) => d.child(crate::launcher::render(self, p, s, cx)),
                    None => d.child(pages::start::body(self, cx)),
                })
                .child(self.drop_zone());
        }
        let pane = self.pane_id();
        let key = self.model.selected.clone().unwrap_or_default();
        div()
            .flex_1()
            .min_w_0()
            .relative()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("feed")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    // Once for each session, when it has been read.
                    .child(motion::rise(
                        div().flex_1().min_h_0().child(self.feed(&s.feed, cx)),
                        SharedString::from(format!(
                            "feed:{pane}:{key}:{}",
                            self.model.session.is_some()
                        )),
                        0,
                        10.,
                    )),
            )
            .child(self.keep_end())
            .children(self.to_latest(cx))
    }

    /// The conversation on screen has a message box below it.
    pub(crate) fn has_box(&self) -> bool {
        self.tab == crate::panes::TAB_CHAT && !self.launching() && self.model.cur_box().is_none()
    }

    /// The message box and what surrounds it. It is as high as it wants to be
    /// and stands on the pane's lower edge.
    pub(crate) fn render_message(
        &self,
        s: &SessionView,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (pane, tall) = (self.pane_id(), self.box_tall.clone());
        let room = self.asks.room.clone();
        let main = cx.weak_entity();
        let measure = gpui::canvas(
            move |bounds, window, _| {
                let now = bounds.size.height;
                let was = tall.borrow_mut().insert(pane, now);
                // What of the pane can be seen: a question has to fit in it.
                let seen = window.content_mask().bounds;
                let had = room.borrow_mut().insert(pane, seen);
                if was.is_none_or(|was| (was - now).abs() > px(0.5)) || had != Some(seen) {
                    // The feed goes on under the box and ends above it.
                    let main = main.clone();
                    window.on_next_frame(move |_, cx| {
                        let _ = main.update(cx, |v, cx| {
                            let here = [What::Pane(pane), What::Message(pane)];
                            v.redraw(|w| here.contains(&w), cx);
                            cx.notify();
                        });
                    });
                }
            },
            |_, _, _, _| (),
        );
        div().relative().size_full().child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .occlude()
                .children(self.comb_around())
                .children(
                    self.keep_bar(cx)
                        .map(|d| d.bg(self.box_ground()).child(fx::cover())),
                )
                .child(self.render_composer(s, cx))
                .child(measure.absolute().inset_0()),
        )
    }

    /// Below an answer the user stopped: go on, or say it differently.
    pub(crate) fn after_stop(&self, s: &SessionView, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let empty = self.input.read(cx).value().is_empty() && self.comp.files.is_empty();
        if !empty
            || self
                .chat_target()
                .is_none_or(|t| t.working || t.chat.is_none())
        {
            return Vec::new();
        }
        let asked = s.feed.iter().rposition(|f| matches!(f, FeedItem::User(_)));
        let mut out = vec![
            button_sm(BtnKind::Default)
                .id("go-on")
                .ml(px(6.))
                .cursor_pointer()
                .child("Continue")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.set_text("Continue where you stopped.".into(), window, cx);
                    this.submit(false, window, cx);
                }))
                .into_any_element(),
        ];
        if let Some(at) = asked
            && let FeedItem::User(text) = &s.feed[at]
        {
            let message = ChatMessage {
                text: text.to_string(),
                attachments: match at.checked_sub(1).map(|i| &s.feed[i]) {
                    Some(FeedItem::Files(f)) => f.clone(),
                    _ => Vec::new(),
                },
            };
            out.push(
                button_sm(BtnKind::Ghost)
                    .id("say-again")
                    .cursor_pointer()
                    .text_color(c(INK2))
                    .child(icon("pencil", 13., MUTE))
                    .child("Edit my message")
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.restore(message.clone(), window, cx);
                        this.focus_input(window, cx);
                    }))
                    .into_any_element(),
            );
        }
        out
    }

    /// Text gets its full height a moment after it is first drawn. A feed that
    /// showed its end then goes on showing it.
    fn keep_end(&self) -> impl IntoElement + use<> {
        let (pane, feed) = (self.pane_id(), self.feed_scroll.clone());
        let ends = self.feed_ends.clone();
        gpui::canvas(
            move |_, window, _| {
                let now = (feed.max_offset().y, feed.offset().y);
                let was = ends.borrow_mut().insert(pane, (now, feed.top()));
                // Who scrolls up finds messages whose height was only a guess.
                let up = feed.moved() && was.is_some_and(|(_, top)| feed.top() < top);
                if feed.missed_end() || was.is_some_and(|(was, _)| !up && slipped(was, now)) {
                    feed.scroll_to_bottom();
                    // More can have grown below by the time it gets there.
                    ends.borrow_mut()
                        .insert(pane, ((now.0, -now.0), feed.top()));
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| (),
        )
        .size_0()
    }

    /// The way back down while the user reads further up.
    fn to_latest(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let below = self.feed_scroll.max_offset().y + self.feed_scroll.offset().y;
        (below > px(60.)).then(|| {
            // Takes no height: it floats over the end of the feed.
            div().relative().h(px(0.)).child(
                div()
                    .absolute()
                    .bottom(self.above_comb())
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(
                        mellifer_ui::float()
                            .id("latest")
                            .h(px(28.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.border_color(c(BORDER_HOLD)))
                            .child(icon("chevron-down", 12., MUTE))
                            .child(text("Latest", 13., INK2).font_weight(FontWeight::MEDIUM))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.feed_scroll.go_to_end();
                                cx.notify();
                            })),
                    ),
            )
        })
    }

    /// The message box's menus: what the crew's workers run on, and how many
    /// work at once.
    fn crew_menus(
        &self,
        s: &SessionView,
        mbtn: impl Fn(Div) -> Div,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if let Some(t) = self.chat_target() {
            return self.composer_chat_buttons(&t, mbtn, cx);
        }
        let Some(cv) = self.model.cur_crew() else {
            return Vec::new();
        };
        let crew = cv.crew.name.clone();
        let agent = self
            .model
            .crew_agents
            .get(&crew)
            .copied()
            .unwrap_or_default();
        let (choices, on) = inspect::agent_choices(agent, cv.crew.model.as_deref());
        let labels = choices.iter().map(|ch| ch.0.clone()).collect();
        let trigger = mbtn(div().pl(px(6.)).pr(px(10.)))
            .child(agent_chip(agent))
            .child(text(s.model_label.clone(), 13., INK2).whitespace_nowrap())
            .child(icon("chevron-up", 10., INK2));
        let name = crew.clone();
        let agents = inspect::menu_up(
            self,
            "crew-agent",
            trigger,
            labels,
            on,
            190.,
            cx,
            move |this, ix, cx| {
                if ix == on {
                    return;
                }
                let (label, agent, model) = choices[ix].clone();
                let crew = name.clone();
                this.act(
                    method::CREW_UPDATE,
                    json!({"name": name, "agent": agent, "model": model}),
                    "crew",
                    move |_| Some(format!("New {crew} workers run on {label}")),
                    cx,
                );
            },
        );

        let now = cv.crew.max_parallel;
        let mut counts = AT_ONCE.to_vec();
        if !counts.contains(&now) {
            counts.push(now);
            counts.sort_unstable();
        }
        let on = counts.iter().position(|n| *n == now).unwrap_or(0);
        let labels = counts
            .iter()
            .map(|n| format!("{n} worker{} at once", if *n == 1 { "" } else { "s" }))
            .collect();
        let trigger = mbtn(div().pl(px(7.)).pr(px(10.)))
            .child(icon("swarm", 14., INK2))
            .child(text(format!("{now} at once"), 13., INK2).whitespace_nowrap());
        let parallel = inspect::menu_up(
            self,
            "crew-parallel",
            trigger,
            labels,
            on,
            180.,
            cx,
            move |this, ix, cx| {
                let n = counts[ix];
                let name = crew.clone();
                this.act(
                    method::CREW_UPDATE,
                    json!({"name": crew, "max_parallel": n}),
                    "crew",
                    move |_| Some(format!("{name} runs up to {n} at once")),
                    cx,
                );
            },
        );
        vec![agents.into_any_element(), parallel.into_any_element()]
    }

    pub(crate) fn render_composer(
        &self,
        s: &SessionView,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let demo = self.model.demo;
        let mbtn = |child: Div| {
            child
                .h(px(28.))
                .rounded(rd(8.))
                .hover(|s| s.bg(mellifer_ui::hover()))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
        };
        let agent = mbtn(div().pl(px(6.)).pr(px(10.)))
            .child(agent_chip(Agent::Claude))
            .child(text(s.model_label.clone(), 13., INK2).whitespace_nowrap())
            .child(icon("chevron-up", 10., INK2));
        let swarm = mbtn(div().pl(px(7.)).pr(px(10.)))
            .child(icon("swarm", 14., INK2))
            .child(text("Swarm", 13., INK2));
        let cico = |name: &'static str| {
            div()
                .w(px(27.))
                .h(px(28.))
                .rounded(rd(7.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(mellifer_ui::hover()))
                .child(icon(name, 15., MUTE))
        };

        // A chat's answer can be queued behind or cut short; say so while it
        // is a choice.
        let target = self.chat_target();
        let working = target.as_ref().is_some_and(|t| t.working);
        let typed = !self.input.read(cx).value().trim().is_empty() || !self.comp.files.is_empty();
        let hint = if self.busy("chat") {
            "Sending…"
        } else if working && typed {
            if prefs::SEND.index() == 0 {
                "Enter queues · Ctrl+Enter interrupts"
            } else {
                "Ctrl+Enter queues"
            }
        } else if target.is_none() && self.model.cur_run().is_some() {
            "Enter starts a goal"
        } else {
            ""
        };
        let stop = target
            .as_ref()
            .filter(|t| t.working && !typed)
            .and_then(|t| t.chat);
        let ready = typed || stop.is_some();
        let stopping = stop.is_some() && self.busy("session");
        let send = div()
            .id("send")
            .size(px(28.))
            .ml_auto()
            .flex_none()
            .rounded(rd(8.))
            .flex()
            .items_center()
            .justify_center()
            .bg(c(if ready { INK } else { HI }))
            .when(stopping, |d| d.opacity(0.4))
            .when(ready && !stopping, |d| {
                d.cursor_pointer()
                    .hover(|s| s.opacity(0.88))
                    .active(|s| s.opacity(0.7))
                    .tooltip(tip(if stop.is_some() {
                        "Stop (Esc)"
                    } else if working {
                        "Send it next, after this answer"
                    } else {
                        "Send"
                    }))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        match stop {
                            Some(id) => this.stop_chat(id, cx),
                            None => this.submit(false, window, cx),
                        }
                    }))
            })
            .child(if stop.is_some() {
                div()
                    .size(px(9.))
                    .rounded(rd(2.))
                    .bg(c(BG))
                    .into_any_element()
            } else {
                icon("arrow-up", 14., if ready { BG } else { BORDER_HOLD }).into_any_element()
            });

        let waiting = self.composer_waiting(cx);
        let limit = self.composer_limit(cx);
        let left = self.composer_left(cx);
        let mode = self.composer_mode_reason();
        let offer = self.composer_offer(cx);
        let question = self.question_card(cx);
        let pr = pages::changes::pr_strip(self, cx);
        let choices = self.composer_choices(cx);
        div()
            .relative()
            .px(px(24.))
            .pb(px(16.))
            .flex_none()
            .children(pr.map(|d| d.bg(self.box_ground()).child(fx::cover())))
            // Its own ground: what it asks has to be read.
            .children(question.map(|d| d.child(fx::cover())))
            .children(limit.map(|d| d.bg(self.box_ground()).child(fx::cover())))
            .children(left.map(|d| d.bg(self.box_ground()).child(fx::cover())))
            .children(mode.map(|d| d.bg(self.box_ground()).child(fx::cover())))
            .children(offer.map(|d| d.bg(self.box_ground()).child(fx::cover())))
            .children(waiting.map(|d| d.bg(self.box_ground()).child(fx::cover())))
            .child(
                div()
                    .relative()
                    .w_full()
                    .max_w(crate::looks::chat_width())
                    .mx_auto()
                    .child(
                        div()
                            .own_menu()
                            .relative()
                            .w_full()
                            .rounded(rd(12.))
                            .bg(self.box_ground())
                            .border_1()
                            .border_color(c(if self.comp.focused {
                                BORDER_STRONG
                            } else {
                                LINE2
                            }))
                            .cursor_text()
                            // The whole box takes the cursor, not only its line of text:
                            // otherwise typing after a near miss runs keyboard shortcuts.
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.input.update(cx, |s, cx| s.focus(window, cx));
                                    window.prevent_default();
                                }),
                            )
                            .pt(px(12.))
                            .pr(px(10.))
                            .pb(px(10.))
                            .pl(px(16.))
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .children(choices)
                            .children(self.composer_files(cx))
                            .child(self.composer_text(cx))
                            .when_some(self.composer_err.clone(), |d, e| d.child(text(e, 13., RED)))
                            .children(pages::earlier::new_chat_from_here(self, s, cx))
                            .child(
                                div()
                                    .h(px(28.))
                                    // The first mark lines up with the text above.
                                    .ml(px(-6.))
                                    .flex()
                                    .items_center()
                                    .gap(px(2.))
                                    .when(demo, |d| {
                                        d.child(agent)
                                            .child(swarm)
                                            .child(cico("attach"))
                                            .child(cico("mic"))
                                    })
                                    .when(!demo, |d| {
                                        d.children(self.crew_menus(s, mbtn, cx)).when(
                                            self.model.cur_crew().is_some()
                                                || self.model.cur_project().is_some()
                                                || self.nothing_yet(),
                                            |d| {
                                                d.child(
                                        cico("attach")
                                            .id("attach")
                                            .cursor_pointer()
                                            .tooltip(tip(
                                                "Attach images and files, or paste and drop them",
                                            ))
                                            .on_click(cx.listener(
                                                |this, _: &ClickEvent, window, cx| {
                                                    this.attach(window, cx);
                                                },
                                            )),
                                    )
                                            },
                                        )
                                    })
                                    .child(
                                        text(hint, 12., DIM)
                                            .ml(px(8.))
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis(),
                                    )
                                    .when(!s.worktree.is_empty(), |d| {
                                        d.child(
                                            tag(s.worktree.clone())
                                                .min_w_0()
                                                .overflow_hidden()
                                                .max_w(px(168.)),
                                        )
                                    })
                                    .child(send),
                            ),
                    )
                    .children(self.box_edge()),
            )
    }

    fn render_inspector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let words = self.panel_optional();
        // Files, changes and info always; the ports while something listens.
        let shown = |ix: usize| {
            !words || matches!(ix, 1 | 2 | 5) || inspect::badge(&self.model, ix).is_some()
        };
        let open = if shown(self.irail) { self.irail } else { 1 };
        let mut irail = div().flex().flex_none().items_center().map(|d| {
            if words {
                d.h(px(34.)).px(px(16.)).gap(px(16.))
            } else {
                d.gap(px(4.)).px(px(12.)).py(px(8.))
            }
        });
        for (ix, (name, badge)) in IRAIL.iter().enumerate() {
            if !shown(ix) {
                continue;
            }
            let on = open == ix;
            let badge = if self.model.demo {
                *badge
            } else {
                inspect::badge(&self.model, ix)
            };
            if words {
                irail = irail.child(
                    div()
                        .id(("irail", ix))
                        .h_full()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .cursor_pointer()
                        .child(
                            text(
                                if ix == 5 { "Info" } else { inspect::NAMES[ix] },
                                13.,
                                if on { INK } else { MUTE },
                            )
                            .font_weight(FontWeight::MEDIUM),
                        )
                        .children(badge.map(|n| text(n.to_string(), 12., DIM)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.irail = ix;
                            cx.notify();
                        })),
                );
                continue;
            }
            irail = irail.child(
                div()
                    .id(("irail", ix))
                    .relative()
                    .w(px(36.))
                    .h(px(34.))
                    .rounded(rd(9.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(on, |d| d.bg(mellifer_ui::selected()))
                    .when(!on, |d| d.hover(|s| s.bg(c(RAI))))
                    .tooltip(tip(inspect::NAMES[ix]))
                    .child(icon(name, 17., if on { INK } else { MUTE }))
                    .when_some(badge, |d, n| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(3.))
                                .right(px(3.))
                                .h(px(15.))
                                .min_w(px(15.))
                                .when(n > 9, |d| d.px(px(3.)))
                                .rounded_full()
                                .bg(c(INK))
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(mono())
                                .text_size(cs(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(WELL))
                                .child(n.to_string()),
                        )
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.irail = ix;
                        cx.notify();
                    })),
            );
        }

        let mut files = div().flex().flex_col().px(px(8.));
        let (mut head, mut sub) = ("Files".to_string(), self.model.files_root.clone());
        if self.model.demo {
            for f in &self.model.files {
                files = files.child(file_row(f));
            }
        } else {
            let body;
            (head, sub, body) = inspect::panel(self, open, cx);
            files = files.child(body).pb(px(16.));
        }

        div()
            .w(px(if words { 288. } else { 340. }))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(INSP))
            .border_l_1()
            .border_color(c(LINE))
            .child(irail)
            // The tabs already say which one is open.
            .when(!words, |d| {
                d.child(
                    div()
                        .pt(px(12.))
                        .px(px(16.))
                        .pb(px(8.))
                        .flex()
                        .items_baseline()
                        .gap(px(8.))
                        .child(
                            text(head, 14., INK)
                                .flex_none()
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(
                            mono_text(sub, 12.5, DIM)
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis(),
                        ),
                )
            })
            .child(
                div()
                    .id(("files", self.irail))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(files),
            )
    }

    /// Settings, where the updates are.
    pub(crate) fn open_updates(&mut self) {
        crate::pages::settings::open_general(self);
        self.page = Page::Settings;
    }

    fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = &self.model.status;
        let live = !self.model.demo;
        let shows = |part: &str| !prefs::STATUS.hides(part);
        // Live, each part opens what it counts.
        let part = |ix: usize, d: Div, go: fn(&mut MainView, &mut Context<MainView>)| {
            d.id(("st", ix)).when(live, |d| {
                d.cursor_pointer()
                    .hover(|s| s.text_color(c(INK)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| go(this, cx)))
            })
        };
        let online = part(
            0,
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(
                    div()
                        .size(px(7.))
                        .rounded_full()
                        .bg(c(if s.down { RED } else { GOOD })),
                )
                .child(s.online.clone()),
            |v, cx| v.go(Page::Boxes, cx),
        );
        // Nothing to say is said by saying nothing.
        let working = (s.working > 0).then(|| {
            let d = div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(dot(Dot::Working))
                .child(format!("{} working", s.working));
            part(1, d, |v, cx| {
                let to = if v.model.demo {
                    Page::Project
                } else {
                    Page::Board
                };
                v.go(to, cx)
            })
        });
        let need = (s.need > 0).then(|| {
            let d = div()
                .text_color(c(INK))
                .font_weight(FontWeight::MEDIUM)
                .child(format!(
                    "{} need{} you",
                    s.need,
                    if s.need == 1 { "s" } else { "" }
                ));
            part(2, d, |v, cx| v.next_need(cx))
        });
        let ports = s.ports.filter(|p| *p > 0).map(|p| {
            part(
                3,
                div().child(format!("{p} port{}", if p == 1 { "" } else { "s" })),
                |v, cx| v.go(Page::Boxes, cx),
            )
        });
        let today = (!s.today.is_empty()).then(|| {
            part(4, div().child(s.today.clone()), |v, cx| {
                v.go(Page::Usage, cx)
            })
        });
        let right = part(5, div().child(s.right.clone()), |v, cx| {
            v.go(Page::Settings, cx)
        });
        div()
            .h(px(24.))
            .flex_none()
            .flex()
            .items_center()
            .px(px(16.))
            .gap(px(16.))
            .bg(c(BG))
            .border_t_1()
            .border_color(c(LINE))
            .font_family(sans())
            .text_size(ts(12.))
            .line_height(ts(16.))
            .text_color(c(DIM))
            // Just this computer, and it is fine: nothing to tell.
            .when(
                s.down || (self.model.boxes.len() > 1 && shows("boxes")),
                |d| d.child(online),
            )
            .when(s.down && self.model.trouble.is_some(), |d| {
                d.child(crate::away::service_button(self, cx))
            })
            .children(working.filter(|_| shows("working")))
            .children(need.filter(|_| shows("need")))
            .children(ports.filter(|_| shows("ports")))
            .when(shows("today") && prefs::COST.on(), |d| d.children(today))
            .child(div().flex_1())
            .children(crate::updates::pill(self, cx))
            .when(shows("service"), |d| d.child(right))
    }
}

/// The agent's mark where the row is about the agent itself.
pub(crate) fn agent_chip(a: Agent) -> Div {
    agent_mark(a).w(px(20.)).flex().flex_none().justify_center()
}

// ---------------------------------------------------------------- feed pieces

/// By pane: how far its feed goes and is scrolled, and what is at its top.
type FeedEnds = std::rc::Rc<std::cell::RefCell<std::collections::HashMap<u64, End>>>;
type End = ((Pixels, Pixels), (usize, Pixels));
/// By pane: how high its message box is.
type BoxTall = std::rc::Rc<std::cell::RefCell<std::collections::HashMap<u64, Pixels>>>;

/// The feed grew below what it shows, and it showed its end. Each side is how
/// far it can scroll and how far it is scrolled (below zero): that changes too
/// when messages above turn out taller than thought.
fn slipped(was: (Pixels, Pixels), now: (Pixels, Pixels)) -> bool {
    now.0 > was.0 && now.1 <= was.1 && was.0 + was.1 < px(60.)
}

/// Space above an entry: a new message starts a new section, and the tools of
/// one step stay together.
pub(crate) fn space(before: Option<&FeedItem>, item: &FeedItem) -> f32 {
    use FeedItem::*;
    match (before, item) {
        (None, _) => 0.,
        (Some(Files(_)), User(_)) => 6.,
        (_, User(_) | Files(_)) => 36.,
        (Some(User(_)), _) => 18.,
        (Some(Tool { .. }), Tool { .. }) => 2.,
        (Some(Tool { .. }), _) => 14.,
        _ => 12.,
    }
}

pub(crate) fn feed_item(item: &FeedItem) -> AnyElement {
    match item {
        FeedItem::Files(paths) => crate::composer_ui::sent_files(paths).into_any_element(),
        FeedItem::User(t) => div()
            .flex()
            .justify_end()
            .child(
                div()
                    .max_w(px(480.))
                    .bg(c(HI))
                    .rounded(rd(12.))
                    .px(px(14.))
                    .py(px(10.))
                    .font_family(sans())
                    .text_size(ts(15.))
                    .line_height(ts(24.))
                    .text_color(c(INK))
                    .child(t.clone()),
            )
            .into_any_element(),
        FeedItem::Tool {
            state,
            name,
            target,
            meta,
        } => div()
            .h(dn(28.))
            .px(px(16.))
            .rounded(rd(6.))
            .hover(|s| s.bg(mellifer_ui::hover()))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .size(px(14.))
                    .rounded_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .map(|d| match state {
                        ToolState::Running => d.child(dot(mellifer_ui::Dot::Working)),
                        ToolState::Ok => d.bg(c(GOODB)).child(icon("check", 10., GOOD)),
                        ToolState::Failed => d.bg(c(REDB)).child(icon("close", 10., RED)),
                        ToolState::Stopped => d.child(dot(mellifer_ui::Dot::Paused)),
                    }),
            )
            .child(
                text(name.clone(), 13., INK2)
                    .font_weight(FontWeight::MEDIUM)
                    .flex_none(),
            )
            .child(clipped(mono_text(target.clone(), 13., MUTE)).flex_1())
            .child(
                text(
                    meta.clone(),
                    12.,
                    if *state == ToolState::Failed {
                        RED
                    } else {
                        DIM
                    },
                )
                .flex_none(),
            )
            .into_any_element(),
        FeedItem::End { text: t, code, .. } => text(crate::looks::cost(t), 12., DIM)
            .px(px(16.))
            .id("end")
            .when_some(code.clone(), |d, code| {
                d.tooltip(move |window, cx| Tooltip::new(code.clone()).build(window, cx))
            })
            .into_any_element(),
        FeedItem::Prose(t) => prose(t, 15., INK2).px(px(16.)).into_any_element(),
        FeedItem::System(t) => text(t.clone(), 12., DIM).px(px(16.)).into_any_element(),
    }
}

/// Prose with `code` chips. Plain prose wraps natively; prose with chips is
/// laid out word by word so the chips sit inline. Each line is a paragraph.
pub(crate) fn prose(t: &str, size: f32, color: u32) -> Div {
    let lh = px((size * 1.65).round());
    let base = div()
        .font_family(sans())
        .text_size(ts(size))
        .line_height(lh)
        .text_color(c(color));
    let mut col = base.flex().flex_col().gap(px(6.));
    for line in t
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
    {
        if !line.contains('`') {
            col = col.child(div().child(line.replace("**", "")));
            continue;
        }
        let mut row = div().flex().flex_wrap().items_center();
        for word in prose_words(line) {
            let mut w = div()
                .flex()
                .items_center()
                .mr(px(size * 0.27))
                .whitespace_nowrap();
            for (code, seg) in word {
                w = if code {
                    w.child(
                        div()
                            .mx(px(1.))
                            .px(px(5.))
                            .rounded(rd(5.))
                            .bg(c(KBD))
                            .border_1()
                            .border_color(c(LINE))
                            .font_family(mono())
                            .text_size(cs(13.))
                            .line_height(cs(19.))
                            .text_color(c(INK))
                            .child(seg),
                    )
                } else {
                    w.child(seg)
                };
            }
            row = row.child(w);
        }
        col = col.child(row);
    }
    col
}

pub(crate) fn decision_card(d: &Decision) -> AnyElement {
    let mut facts = div().flex().flex_col().gap(px(10.)).mt(px(14.));
    for (k, v) in &d.facts {
        facts = facts.child(
            div()
                .flex()
                .gap(px(16.))
                .child(text(k.clone(), 14., MUTE).w(px(130.)).flex_none())
                .child(mono_text(v.clone(), 13.5, INK).line_height(ts(21.))),
        );
    }
    let con = |(title, body): &(String, String)| {
        div()
            .flex_1()
            .flex_basis(px(0.))
            .min_w_0()
            .rounded(rd(12.))
            .bg(c(WELL))
            .px(px(16.))
            .py(px(14.))
            .flex()
            .flex_col()
            .child(
                text(title.clone(), 14., INK)
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(ts(22.)),
            )
            .child(
                div()
                    .font_family(sans())
                    .text_size(ts(14.))
                    .line_height(ts(22.))
                    .text_color(c(INK2))
                    .child(body.clone()),
            )
    };
    div()
        .rounded(rd(16.))
        .border_1()
        .border_color(c(BORDER_STRONG))
        .bg(linear_gradient(
            180.,
            linear_color_stop(c(CARD_TOP), 0.),
            linear_color_stop(c(RAI), 1.),
        ))
        .px(px(22.))
        .py(px(20.))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(0.))
                .child(pill(d.pill.clone()))
                .child(text(d.waiting.clone(), 13.5, INK2).ml(px(1.))),
        )
        .child(
            text(d.title.clone(), 19., INK)
                .font_weight(FontWeight::SEMIBOLD)
                .mt(px(10.))
                .line_height(ts(29.)),
        )
        .child(
            div()
                .mt(px(7.))
                .font_family(sans())
                .text_size(ts(14.5))
                .line_height(ts(23.2))
                .text_color(c(INK2))
                .child(d.why.clone()),
        )
        .child(facts)
        .child(
            div()
                .flex()
                .gap(px(12.))
                .mt(px(16.))
                .child(con(&d.approve))
                .child(con(&d.deny)),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(10.))
                .mt(px(18.))
                .child(
                    button(BtnKind::Hold)
                        .child(kbd_btn("A"))
                        .child("Hold to approve once"),
                )
                .child(button(BtnKind::Default).child(kbd_btn("D")).child("Deny"))
                .child(button(BtnKind::Ghost).child(d.always.clone()))
                .child(button(BtnKind::Ghost).child("Inspect request")),
        )
        .into_any_element()
}

fn kbd_btn(k: &'static str) -> Div {
    kbd(k).w(px(21.))
}

pub(crate) fn file_row(f: &FileRow) -> AnyElement {
    let (chev, ic, color, italic) = match f.kind {
        FileKind::Dir { open } => (Some(open), "folder-ft", INK2, false),
        FileKind::File => (None, "file", INK2, false),
        FileKind::Ignored => (None, "folder-ft", DIM, true),
    };
    let color = if f.marker.is_some() { INK } else { color };
    let mut row = div()
        .h(px(29.))
        .rounded(rd(7.))
        .flex()
        .items_center()
        .gap(px(7.))
        .pl(px(f.indent))
        .pr(px(10.))
        .hover(|s| s.bg(mellifer_ui::hover()));
    match (f.kind, chev) {
        (FileKind::Dir { .. }, Some(open)) => {
            row = row.child(div().size(px(10.)).flex_none().child(icon(
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                10.,
                DIM,
            )))
        }
        (FileKind::Ignored, _) => row = row.child(div().size(px(10.)).flex_none()),
        _ => {}
    }
    row = row
        .child(icon(ic, 14., if italic { DIM } else { MUTE }))
        .child(
            text(f.name.clone(), 13.5, color)
                .when(italic, |d| d.italic())
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis(),
        );
    if let Some(m) = f.marker {
        row = row.child(mono_text(m.to_string(), 12., INK).font_weight(FontWeight::SEMIBOLD));
    }
    if italic {
        row = row.child(icon("ignored", 13., BORDER_HOLD));
    }
    row.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_a_goal_for_a_crew_only() {
        assert_eq!(composed("fix it", false).as_deref(), Some("/goal fix it"));
        assert_eq!(composed("/pause #3", false).as_deref(), Some("/pause #3"));
        assert_eq!(composed("/pause #3", true).as_deref(), Some("/pause #3"));
        // On a run it opens the sheet for a new agent instead.
        assert_eq!(composed("fix it", true), None);
    }
}

#[cfg(test)]
mod feed_end {
    use super::slipped;
    use gpui::px;

    #[test]
    fn only_a_feed_that_showed_its_end_follows() {
        let at = |max: f32, y: f32| (px(max), px(y));
        // Short text at first, then its full height.
        assert!(slipped(at(0., 0.), at(900., 0.)));
        assert!(slipped(at(500., -500.), at(900., -500.)));
        // Reading further up, or scrolling just now.
        assert!(!slipped(at(500., -100.), at(900., -100.)));
        assert!(!slipped(at(500., -500.), at(900., -400.)));
        assert!(!slipped(at(500., -500.), at(500., -500.)));
    }
}
