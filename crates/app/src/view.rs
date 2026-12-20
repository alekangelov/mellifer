//! The main window: icon rail, sidebar, main card (session view) and status
//! bar. Geometry comes from docs/prototype.html measured at 1440×900.

use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement,
    Styled, Window, div, img, linear_color_stop, linear_gradient, prelude::FluentBuilder, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use mellifer_ui::{
    BtnKind, SANS, avatar, button, c, color::*, dot, icon, kbd, mono, mono_text, pill, tag, text,
};

use crate::live::{Backend, Command};
use crate::model::{Decision, FeedItem, FileKind, FileRow, Model, SessionView, prose_words};
use crate::overlay::{self, Action, Item, Overlay};
use crate::pages::{self, Page, States, drag_space};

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
const TABS: [&str; 4] = ["Conversation", "Terminal", "Browser", "History"];

pub struct MainView {
    pub(crate) model: Model,
    pub(crate) backend: Backend,
    input: Entity<InputState>,
    feed_scroll: ScrollHandle,
    irail: usize,
    /// Session tab: Conversation, Terminal, Browser, History.
    pub(crate) tab: usize,
    /// State of the Terminal, Browser and History tabs (tabs.rs).
    pub(crate) stabs: crate::tabs::TabsState,
    /// The view in the main card.
    pub(crate) page: Page,
    /// The agent view to return to from the sessions rail icon.
    pub(crate) last_agent_view: Page,
    /// Per-page UI state.
    pub(crate) pages: States,
    /// Keyboard focus when no text box has it.
    focus: gpui::FocusHandle,
    overlay: Overlay,
    pub(crate) palette_input: Entity<InputState>,
    pub(crate) palette_sel: usize,
    /// When `G` was pressed, for `G <key>` shortcuts.
    g_at: Option<std::time::Instant>,
    /// The pages' text boxes.
    pub(crate) inputs: pages::Inputs,
    /// The animation timer is running (see `ensure_ticker`).
    ticking: bool,
    /// Bumped on every page change so a sleeping timer from the last page
    /// ends instead of delaying the new page's first frame.
    tick_gen: u64,
    /// The toast at the bottom of the window.
    pub(crate) toasts: crate::toast::Toasts,
    /// The open sheet (`Overlay::Form`).
    pub(crate) form: Option<crate::forms::Form>,
}

impl MainView {
    pub fn new(backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Message this agent"));
        cx.subscribe_in(
            &input,
            window,
            |this, state, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    let text = state.read(cx).value().trim().to_string();
                    if !text.is_empty() {
                        this.backend.send(Command::Chat(text));
                        state.update(cx, |s, cx| s.set_value("", window, cx));
                        cx.notify();
                    }
                }
            },
        )
        .detach();

        let palette_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Go to, open a session, or run an action")
        });
        cx.subscribe_in(
            &palette_input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    this.palette_sel = 0;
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
        let focus = cx.focus_handle();
        window.focus(&focus, cx);

        let model = backend.snapshot();
        let inputs = pages::Inputs::new(model.demo, window, cx);
        let feed_scroll = ScrollHandle::new();
        feed_scroll.scroll_to_bottom();

        // Poll the backend for fresh data.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(750))
                    .await;
                let alive = this.update(cx, |this, cx| {
                    if let Some(m) = this.backend.poll() {
                        let grew = this.feed_len() != feed_len(&m);
                        this.model = m;
                        if grew {
                            this.feed_scroll.scroll_to_bottom();
                        }
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        MainView {
            model,
            backend,
            input,
            feed_scroll,
            irail: 1,
            tab: 0,
            stabs: Default::default(),
            page: Page::Session,
            last_agent_view: Page::Session,
            pages: States::default(),
            focus,
            overlay: Overlay::None,
            palette_input,
            palette_sel: 0,
            g_at: None,
            inputs,
            ticking: false,
            tick_gen: 0,
            toasts: Default::default(),
            form: None,
        }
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
        overlay::filter(overlay::items(&self.model), &q)
    }

    pub(crate) fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = Overlay::None;
        self.form = None;
        self.pages.menu = None;
        window.focus(&self.focus, cx);
        cx.notify();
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

    /// Open a sheet from `forms.rs` over the window.
    pub(crate) fn open_form(&mut self, f: crate::forms::Form, cx: &mut Context<Self>) {
        self.pages.menu = None;
        self.form = Some(f);
        self.overlay = Overlay::Form;
        cx.notify();
    }

    pub(crate) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = Overlay::Palette;
        self.palette_sel = 0;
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
                self.input.update(cx, |s, cx| {
                    s.set_value(text, window, cx);
                    s.focus(window, cx);
                });
            }
            Action::NextNeed => self.next_need(cx),
            Action::NewAgent => crate::forms::new_agent(self, None, window, cx),
            Action::NewGoal => {
                self.go(Page::Goal, cx);
                crate::forms::new_goal(self, window, cx);
            }
            Action::DraftPr => {
                self.go(Page::Ship, cx);
                crate::forms::draft_pr(self, window, cx);
            }
        }
    }

    /// Open the next session that needs you, after the current one.
    fn next_need(&mut self, cx: &mut Context<Self>) {
        let need: Vec<String> = self
            .model
            .boxes
            .iter()
            .flat_map(|b| &b.projects)
            .flat_map(|p| &p.sessions)
            .filter(|s| matches!(s.dot, mellifer_ui::Dot::Needs | mellifer_ui::Dot::Red))
            .map(|s| s.key.clone())
            .collect();
        if need.is_empty() {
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

    fn on_key(&mut self, ev: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let key = ks.key.as_str();
        if ks.modifiers.platform && key == "k" {
            if self.overlay == Overlay::Palette {
                self.close_overlay(window, cx);
            } else {
                self.open_palette(window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if key == "escape" {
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
                window.focus(&self.focus, cx);
            }
            return;
        }
        if self.overlay == Overlay::Palette {
            let n = self.palette_items(cx).len();
            match key {
                "down" if n > 0 => self.palette_sel = (self.palette_sel + 1) % n,
                "up" if n > 0 => self.palette_sel = (self.palette_sel + n - 1) % n,
                _ => return,
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        // Single-key shortcuts only when no text box has focus.
        if !self.focus.is_focused(window) || ks.modifiers.platform || ks.modifiers.control {
            return;
        }
        if self.page == Page::Review && pages::review::on_key(self, key, cx) {
            cx.stop_propagation();
            return;
        }
        let ch = ks.key_char.as_deref().unwrap_or(key);
        if let Some(t) = self.g_at.take()
            && t.elapsed() < std::time::Duration::from_millis(900)
            && let Some(p) = Page::from_go_key(ch)
        {
            self.go(p, cx);
            return;
        }
        match ch {
            "g" => self.g_at = Some(std::time::Instant::now()),
            "?" => {
                self.overlay = if self.overlay == Overlay::Help {
                    Overlay::None
                } else {
                    Overlay::Help
                };
                cx.notify();
            }
            "n" => self.next_need(cx),
            "c" => crate::forms::new_agent(self, None, window, cx),
            "v" if self.page.is_agent_view() => {
                let views = Page::AGENT_VIEWS;
                let i = views.iter().position(|(_, p)| *p == self.page).unwrap_or(0);
                self.go(views[(i + 1) % views.len()].1, cx);
            }
            _ => {}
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

    fn feed_len(&self) -> usize {
        feed_len(&self.model)
    }

    pub(crate) fn select(&mut self, key: String, cx: &mut Context<Self>) {
        self.model.selected = Some(key.clone());
        self.backend.send(Command::Select(key));
        if let Some(m) = self.backend.poll() {
            self.model = m;
        }
        self.feed_scroll.scroll_to_bottom();
        cx.notify();
    }
}

fn feed_len(m: &Model) -> usize {
    m.session.as_ref().map(|s| s.feed.len()).unwrap_or(0)
}

impl Render for MainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_ticker(cx);
        crate::tabs::prepare(self, window, cx);
        crate::forms::settle(self, window, cx);
        let overlay = match self.overlay {
            Overlay::None => None,
            Overlay::Help => Some(overlay::help(window.viewport_size(), cx)),
            Overlay::Palette => Some(overlay::palette(self, window.viewport_size(), cx)),
            Overlay::Form => crate::forms::render(self, window.viewport_size(), cx),
        };
        div()
            .relative()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .flex_col()
            .bg(c(BG))
            .font_family(SANS)
            .text_size(px(14.))
            .text_color(c(INK))
            .child(if self.page == Page::Settings {
                div().flex().flex_1().min_h_0().child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .m(px(8.))
                        .flex()
                        .bg(c(PAN))
                        .rounded(px(14.))
                        .border_1()
                        .border_color(c(LINE))
                        .overflow_hidden()
                        .child(pages::render(Page::Settings, self, cx)),
                )
            } else {
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_rail(cx))
                    .child(self.render_sidebar(cx))
                    .child(self.render_main(window, cx))
            })
            .child(self.render_status())
            .children(overlay)
            .child(crate::toast::render(self, window, cx))
    }
}

// ---------------------------------------------------------------- rail

impl MainView {
    fn render_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let item = |ix: usize,
                    name: &'static str,
                    active: bool,
                    badge: Option<usize>,
                    cx: &mut Context<Self>| {
            div()
                .id(("rail", ix))
                .relative()
                .size(px(40.))
                .rounded(px(11.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(active, |d| d.bg(c(HI)))
                .when(!active, |d| d.hover(|s| s.bg(c(HOVER))))
                .child(icon(name, 19., if active { INK } else { MUTE }))
                .when(active, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(-10.))
                            .top(px(11.))
                            .w(px(3.))
                            .h(px(18.))
                            .rounded_r(px(3.))
                            .bg(c(INK)),
                    )
                })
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
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(INK))
                            .child(n.to_string()),
                    )
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    match ix {
                        0 => this.go(this.last_agent_view, cx),
                        i if i < Page::RAIL.len() => this.go(Page::RAIL[i].1, cx),
                        // phone, keyboard, settings
                        i if i == Page::RAIL.len() + 2 => this.go(Page::Settings, cx),
                        _ => {}
                    }
                }))
        };

        let mut top = div().flex().flex_col().items_center().gap(px(6.));
        for (ix, (name, page)) in Page::RAIL.iter().enumerate() {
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
        let mut bottom = div().flex().flex_col().items_center().gap(px(6.));
        for (ix, name) in RAIL_BOTTOM.iter().enumerate() {
            let ix = ix + Page::RAIL.len();
            bottom = bottom.child(item(ix, name, false, None, cx));
        }
        bottom = bottom.child(div().mt(px(6.)).child(avatar("A", 26., false)));

        div()
            .relative()
            .w(px(60.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            // Room for the window's traffic lights (see main.rs).
            .pt(px(TRAFFIC_LIGHTS_H))
            .pb(px(14.))
            .border_r_1()
            .border_color(c(LINE))
            .child(
                div()
                    .size(px(40.))
                    .mb(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(img("logo.svg").size(px(24.))),
            )
            .child(top)
            .child(div().flex_1())
            .child(bottom)
            .child(
                drag_space()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(60.))
                    .h(px(TRAFFIC_LIGHTS_H)),
            )
    }
}

// ---------------------------------------------------------------- sidebar

impl MainView {
    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let m = &self.model;
        let head = div()
            .h(px(40.))
            .flex()
            .items_center()
            .pl(px(8.))
            .pr(px(4.))
            .child(text(m.org.clone(), 15., INK).font_weight(FontWeight::SEMIBOLD))
            .child(drag_space())
            .child(
                div()
                    .id("new-agent")
                    .size(px(30.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(c(HI)))
                    .child(icon("plus", 15., MUTE))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        crate::forms::new_agent(this, None, window, cx);
                    })),
            );

        let cmdk = div()
            .h(px(36.))
            .rounded(px(9.))
            .bg(c(RAI))
            .border_1()
            .border_color(c(LINE))
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(11.))
            .pr(px(7.))
            .child(icon("search", 15., MUTE))
            .child(text("Search or run…", 14., MUTE).flex_1())
            .child(kbd("⌘K"));

        let need = div()
            .h(px(40.))
            .rounded(px(10.))
            .bg(c(AMBB))
            .border_1()
            .border_color(c(BORDER_STRONG))
            .flex()
            .items_center()
            .pl(px(13.))
            .pr(px(11.))
            .child(
                text(
                    format!(
                        "{} session{} need{} you",
                        m.need_count,
                        if m.need_count == 1 { "" } else { "s" },
                        if m.need_count == 1 { "s" } else { "" }
                    ),
                    14.,
                    INK,
                )
                .font_weight(FontWeight::MEDIUM)
                .flex_1(),
            )
            .child(kbd("N"));

        let mut tree = div().flex().flex_col();
        for b in &m.boxes {
            tree = tree.child(
                div()
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .px(px(9.))
                    .rounded(px(8.))
                    .gap(px(8.))
                    .child(icon("chevron-down", 12., INK))
                    .child(
                        div()
                            .size(px(7.))
                            .rounded(px(2.))
                            .bg(c(if b.down { DOT_PAUSED } else { SAGE }))
                            .flex_none(),
                    )
                    .child(
                        text(b.name.clone(), 14., INK)
                            .font_weight(FontWeight::MEDIUM)
                            .flex_none()
                            .whitespace_nowrap(),
                    )
                    .child(
                        mono_text(b.meta.clone(), 12., DIM)
                            .ml_auto()
                            .pl(px(2.))
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis(),
                    )
                    .child(div().size(px(24.)).flex_none()),
            );
            if b.projects.is_empty() {
                tree = tree.child(
                    div()
                        .h(px(32.))
                        .flex()
                        .items_center()
                        .pl(px(29.))
                        .child(text("No agents yet", 13., DIM)),
                );
            }
            for p in &b.projects {
                let pkey = p.key.clone();
                let pon = pkey.is_some() && m.selected == pkey;
                tree = tree.child(
                    div()
                        .id(SharedString::from(format!("pj-{}-{}", b.name, p.name)))
                        .rounded(px(8.))
                        .when(pon, |d| d.bg(c(HI)))
                        .when_some(pkey, |d, k| {
                            d.cursor_pointer().on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| this.select(k.clone(), cx),
                            ))
                        })
                        .h(px(28.))
                        .flex()
                        .items_center()
                        .pl(px(29.))
                        .pr(px(9.))
                        .gap(px(8.))
                        .child(icon("folder", 13., MUTE))
                        .child(
                            text(p.name.clone(), 13., MUTE)
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis(),
                        )
                        .child(mono_text(
                            p.count.map(|n| n.to_string()).unwrap_or_default(),
                            12.,
                            INK,
                        ))
                        .child(div().size(px(24.)).flex_none()),
                );
                for s in &p.sessions {
                    let on = m.selected.as_deref() == Some(s.key.as_str());
                    let key = s.key.clone();
                    tree = tree.child(
                        div()
                            .id(SharedString::from(format!("sl-{}", s.key)))
                            .h(px(32.))
                            .flex()
                            .items_center()
                            .pl(px(34.))
                            .pr(px(9.))
                            .gap(px(9.))
                            .rounded(px(8.))
                            .cursor_pointer()
                            .when(on, |d| d.bg(c(HI)))
                            .when(!on, |d| d.hover(|s| s.bg(c(HOVER))))
                            .child(dot(s.dot))
                            .child(
                                mono_text(s.name.clone(), 13., if on { INK } else { INK2 })
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis(),
                            )
                            .when(s.chip, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .w(px(16.))
                                        .h(px(13.))
                                        .rounded(px(4.))
                                        .bg(c(HI))
                                        .border_1()
                                        .border_color(c(LINE2))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon("bot", 9., MUTE)),
                                )
                            })
                            .child(
                                text(s.state.clone(), 11.5, DIM)
                                    .ml_auto()
                                    .flex_none()
                                    .whitespace_nowrap(),
                            )
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.select(key.clone(), cx);
                            })),
                    );
                }
            }
        }

        div()
            .w(px(272.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .pt(px(16.))
            .px(px(12.))
            .pb(px(14.))
            .gap(px(20.))
            .child(head)
            .child(cmdk)
            .child(need)
            .child(
                div()
                    .id("sidebar-tree")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .px(px(8.))
                            .pb(px(6.))
                            .child(text("Boxes", 12., DIM).font_weight(FontWeight::MEDIUM)),
                    )
                    .child(tree)
                    .when_some(m.offline.clone(), |d, why| {
                        d.child(div().px(px(8.)).pt(px(12.)).child(text(why, 12.5, DIM)))
                    }),
            )
    }
}

// ---------------------------------------------------------------- main card

impl MainView {
    fn render_main(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _ = window;
        let session = self.model.session.clone().unwrap_or_default();
        div()
            .flex_1()
            .min_w_0()
            .mt(px(8.))
            .mr(px(8.))
            .mb(px(8.))
            .flex()
            .flex_col()
            .bg(c(PAN))
            .rounded(px(14.))
            .border_1()
            .border_color(c(LINE))
            .overflow_hidden()
            .when(self.page.is_agent_view(), |d| {
                d.child(self.render_vbar(&session, cx))
            })
            .map(|d| {
                if self.page == Page::Session {
                    d.child(self.render_top(&session, cx)).child(
                        div().flex().flex_1().min_h_0().map(|d| {
                            if self.tab == 0 {
                                d.child(self.render_conversation(&session))
                                    .child(self.render_inspector(cx))
                            } else {
                                d.child(crate::tabs::body(self, &session, cx))
                            }
                        }),
                    )
                } else {
                    d.child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(pages::render(self.page, self, cx)),
                    )
                }
            })
    }

    fn render_vbar(&self, s: &SessionView, cx: &mut Context<Self>) -> impl IntoElement {
        let stab = div()
            .h(px(32.))
            .rounded(px(8.))
            .bg(c(HI))
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(12.))
            .pr(px(6.))
            .when_some(s.dot, |d, k| d.child(dot(k)))
            .child(mono_text(s.title.clone(), 13., INK).whitespace_nowrap())
            .child(
                div()
                    .size(px(18.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .child(icon("close", 11., DIM)),
            );

        let mut seg = div()
            .flex()
            .items_center()
            .p(px(3.))
            .rounded(px(9.))
            .bg(c(SEG))
            .border_1()
            .border_color(c(LINE2));
        for (ix, (label, page)) in Page::AGENT_VIEWS.iter().enumerate() {
            let page = *page;
            let on = self.page == page;
            seg = seg.child(
                div()
                    .id(("view", ix))
                    .h(px(30.))
                    .px(px(14.))
                    .rounded(px(7.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(on, |d| d.bg(c(HI)))
                    .child(
                        text(*label, 14., if on { INK } else { MUTE })
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.go(page, cx);
                    })),
            );
        }

        div()
            .h(px(52.))
            .flex_none()
            .flex()
            .items_center()
            .pl(px(12.))
            .pr(px(20.))
            .gap(px(8.))
            .border_b_1()
            .border_color(c(LINE))
            .when(self.page == Page::Session && !s.title.is_empty(), |d| {
                d.child(stab)
            })
            .when(self.page == Page::Session, |d| {
                d.child(
                    // `#stabNew`: "Open a session (⌘K)".
                    div()
                        .id("stab-new")
                        .size(px(30.))
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(HI)))
                        .child(icon("plus", 14., MUTE))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_palette(window, cx);
                        })),
                )
            })
            .when(self.page != Page::Session, |d| {
                d.child(mono_text(pages::crumb(self.page, self), 13., INK2).whitespace_nowrap())
            })
            .child(drag_space())
            .child(seg)
    }

    fn render_top(&self, s: &SessionView, cx: &mut Context<Self>) -> impl IntoElement {
        let small_btn = |id: &'static str, ic: &'static str, label: &'static str| {
            div()
                .id(id)
                .h(px(30.))
                .px(px(10.))
                .rounded(px(8.))
                .border_1()
                .border_color(c(LINE2))
                .bg(c(RAI))
                .flex()
                .items_center()
                .gap(px(7.))
                .cursor_pointer()
                .child(icon(ic, 13., MUTE))
                .child(text(label, 13., MUTE).font_weight(FontWeight::MEDIUM))
        };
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

        let mut tabs = div()
            .flex()
            .items_center()
            .h_full()
            .gap(px(18.))
            .ml(px(10.));
        for (ix, label) in TABS.iter().enumerate() {
            let on = self.tab == ix;
            tabs = tabs.child(
                div()
                    .id(("tab", ix))
                    .h_full()
                    .px(px(1.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .cursor_pointer()
                    .border_b_2()
                    .border_color(if on {
                        c(INK)
                    } else {
                        gpui::transparent_black().into()
                    })
                    .child(
                        text(*label, 14., if on { INK } else { MUTE })
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .when(ix == 3 && s.history > 0, |d| {
                        d.child(mono_text(s.history.to_string(), 11., DIM).mt(px(-8.)))
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.tab = ix;
                        this.stabs.focus_term = ix == crate::tabs::TAB_TERMINAL;
                        cx.notify();
                    })),
            );
        }

        div()
            .h(px(46.))
            .flex_none()
            .flex()
            .items_center()
            .px(px(24.))
            .gap(px(12.))
            .border_b_1()
            .border_color(c(LINE))
            .child(
                mono_text(s.subtitle.clone(), 13.5, MUTE)
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis(),
            )
            .child(small_btn("open-pr", "arrow-up", "Open PR").when_some(
                s.pr_url.clone(),
                |d, url| {
                    d.on_click(move |_: &ClickEvent, _, cx: &mut App| pages::open_web_url(&url, cx))
                },
            ))
            .child(presence)
            .child(small_btn("split", "split", "Split"))
            .child(tabs)
    }

    fn render_conversation(&self, s: &SessionView) -> impl IntoElement {
        let mut col = div().flex().flex_col().gap(px(14.)).w(px(687.)).mx_auto();
        for item in &s.feed {
            col = col.child(feed_item(item));
        }
        if let Some(d) = &s.decision {
            col = col.child(decision_card(d));
        }
        if s.feed.is_empty() && s.decision.is_none() {
            col = col.child(div().pt(px(120.)).flex().justify_center().child(text(
                "Pick a session, or give your crew a goal below.",
                14.5,
                DIM,
            )));
        }

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("feed")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.feed_scroll)
                    .pt(px(28.))
                    .pb(px(20.))
                    .px(px(30.))
                    .child(col),
            )
            .child(self.render_composer(s))
    }

    fn render_composer(&self, s: &SessionView) -> impl IntoElement {
        let mbtn = |child: Div| {
            child
                .h(px(30.))
                .rounded(px(8.))
                .bg(c(WELL))
                .border_1()
                .border_color(c(LINE2))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
        };
        let agent = mbtn(div().pl(px(6.)).pr(px(10.)))
            .child(
                div()
                    .size(px(20.))
                    .rounded(px(6.))
                    .bg(c(AGENT_CLAUDE_BG))
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(mono())
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(AGENT_CLAUDE_FG))
                    .child("CC"),
            )
            .child(text(s.model_label.clone(), 13., INK2).whitespace_nowrap())
            .child(icon("chevron-up", 10., INK2));
        let swarm = mbtn(div().pl(px(7.)).pr(px(10.)))
            .child(icon("swarm", 14., INK2))
            .child(text("Swarm", 13., INK2));
        let cico = |name: &'static str| {
            div()
                .w(px(27.))
                .h(px(28.))
                .rounded(px(7.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(c(HI)))
                .child(icon(name, 15., MUTE))
        };

        div().px(px(30.)).pb(px(20.)).flex_none().child(
            div()
                .w(px(697.))
                .mx_auto()
                .rounded(px(14.))
                .bg(c(RAI))
                .border_1()
                .border_color(c(LINE2))
                .pt(px(12.))
                .pr(px(14.))
                .pb(px(10.))
                .pl(px(16.))
                .flex()
                .flex_col()
                .gap(px(11.))
                .child(
                    div().h(px(24.)).child(
                        Input::new(&self.input)
                            .appearance(false)
                            .h(px(24.))
                            .p_0()
                            .text_size(px(15.))
                            .font_family(SANS),
                    ),
                )
                .child(
                    div()
                        .h(px(30.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(agent)
                        .child(swarm)
                        .child(cico("attach"))
                        .child(cico("mic"))
                        .child(
                            text("Enter to send", 12.5, DIM)
                                .ml(px(6.))
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis(),
                        )
                        .child(tag(s.worktree.clone()).flex_none().max_w(px(168.))),
                ),
        )
    }

    fn render_inspector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut irail = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(12.))
            .py(px(10.));
        for (ix, (name, badge)) in IRAIL.iter().enumerate() {
            let on = self.irail == ix;
            irail = irail.child(
                div()
                    .id(("irail", ix))
                    .relative()
                    .w(px(36.))
                    .h(px(34.))
                    .rounded(px(9.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(on, |d| d.bg(c(HI)))
                    .child(icon(name, 17., if on { INK } else { MUTE }))
                    .when_some(*badge, |d, n| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(3.))
                                .right(px(3.))
                                .size(px(15.))
                                .rounded_full()
                                .bg(c(INK))
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(mono())
                                .text_size(px(10.))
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
        for f in &self.model.files {
            files = files.child(file_row(f));
        }

        div()
            .w(px(340.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(INSP))
            .border_l_1()
            .border_color(c(LINE))
            .child(irail)
            .child(
                div()
                    .pt(px(12.))
                    .px(px(16.))
                    .pb(px(8.))
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .child(text("Files", 14., INK).font_weight(FontWeight::SEMIBOLD))
                    .child(
                        mono_text(self.model.files_root.clone(), 12.5, DIM)
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis(),
                    ),
            )
            .child(
                div()
                    .id("files")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(files),
            )
    }

    fn render_status(&self) -> impl IntoElement {
        let s = &self.model.status;
        div()
            .h(px(30.))
            .flex_none()
            .flex()
            .items_center()
            .px(px(16.))
            .gap(px(18.))
            .bg(c(BG))
            .border_t_1()
            .border_color(c(LINE))
            .font_family(mono())
            .text_size(px(12.5))
            .text_color(c(MUTE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(div().size(px(7.)).rounded_full().bg(c(SAGE)))
                    .child(s.online.clone()),
            )
            .child(format!("{} working", s.working))
            .child(
                div()
                    .text_color(c(INK))
                    .child(format!("{} need you", s.need)),
            )
            .when_some(s.ports, |d, p| d.child(format!("{p} ports")))
            .child(s.today.clone())
            .child(div().flex_1())
            .child(s.right.clone())
    }
}

// ---------------------------------------------------------------- feed pieces

fn feed_item(item: &FeedItem) -> AnyElement {
    match item {
        FeedItem::User(t) => div()
            .flex()
            .justify_end()
            .child(
                div()
                    .max_w(px(540.))
                    .bg(c(HI))
                    .rounded_tl(px(14.))
                    .rounded_tr(px(14.))
                    .rounded_br(px(4.))
                    .rounded_bl(px(14.))
                    .px(px(15.))
                    .py(px(11.))
                    .font_family(SANS)
                    .text_size(px(15.))
                    .line_height(px(23.5))
                    .text_color(c(INK))
                    .child(t.clone()),
            )
            .into_any_element(),
        FeedItem::Tool {
            ok,
            name,
            target,
            meta,
        } => div()
            .min_h(px(40.))
            .px(px(14.))
            .py(px(6.))
            .rounded(px(10.))
            .bg(c(RAI))
            .flex()
            .items_center()
            .gap(px(10.))
            .font_family(mono())
            .text_size(px(13.5))
            .text_color(c(INK2))
            .child(
                div()
                    .size(px(16.))
                    .rounded_full()
                    .flex_none()
                    .bg(c(if *ok { SAGEB } else { REDB }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(if *ok {
                        icon("check", 10., SAGE).into_any_element()
                    } else {
                        icon("close", 10., RED).into_any_element()
                    }),
            )
            .child(
                div()
                    .text_color(c(INK))
                    .font_weight(FontWeight::MEDIUM)
                    .flex_none()
                    .child(name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(target.clone()),
            )
            .child(div().flex_none().text_color(c(DIM)).child(meta.clone()))
            .into_any_element(),
        FeedItem::Prose(t) => prose(t, 15., INK2).into_any_element(),
        FeedItem::System(t) => div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(div().flex_1().h(px(1.)).bg(c(LINE)))
            .child(mono_text(t.clone(), 12.5, DIM))
            .child(div().flex_1().h(px(1.)).bg(c(LINE)))
            .into_any_element(),
    }
}

/// Prose with `code` chips. Plain prose wraps natively; prose with chips is
/// laid out word by word so the chips sit inline. Each line is a paragraph.
pub(crate) fn prose(t: &str, size: f32, color: u32) -> Div {
    let lh = px((size * 1.65).round());
    let base = div()
        .font_family(SANS)
        .text_size(px(size))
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
                            .rounded(px(5.))
                            .bg(c(KBD))
                            .border_1()
                            .border_color(c(LINE))
                            .font_family(mono())
                            .text_size(px(13.))
                            .line_height(px(19.))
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

fn decision_card(d: &Decision) -> AnyElement {
    let mut facts = div().flex().flex_col().gap(px(10.)).mt(px(14.));
    for (k, v) in &d.facts {
        facts = facts.child(
            div()
                .flex()
                .gap(px(16.))
                .child(text(k.clone(), 14., MUTE).w(px(130.)).flex_none())
                .child(mono_text(v.clone(), 13.5, INK).line_height(px(21.))),
        );
    }
    let con = |(title, body): &(String, String)| {
        div()
            .flex_1()
            .flex_basis(px(0.))
            .min_w_0()
            .rounded(px(12.))
            .bg(c(WELL))
            .px(px(16.))
            .py(px(14.))
            .flex()
            .flex_col()
            .child(
                text(title.clone(), 14., INK)
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(px(22.)),
            )
            .child(
                div()
                    .font_family(SANS)
                    .text_size(px(14.))
                    .line_height(px(22.))
                    .text_color(c(INK2))
                    .child(body.clone()),
            )
    };
    div()
        .rounded(px(16.))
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
                .font_weight(FontWeight::BOLD)
                .mt(px(10.))
                .line_height(px(29.)),
        )
        .child(
            div()
                .mt(px(7.))
                .font_family(SANS)
                .text_size(px(14.5))
                .line_height(px(23.2))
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

fn file_row(f: &FileRow) -> AnyElement {
    let (chev, ic, color, italic) = match f.kind {
        FileKind::Dir { open } => (Some(open), "folder-ft", INK2, false),
        FileKind::File => (None, "file", INK2, false),
        FileKind::Ignored => (None, "folder-ft", DIM, true),
    };
    let color = if f.marker.is_some() { INK } else { color };
    let mut row = div()
        .h(px(29.))
        .rounded(px(7.))
        .flex()
        .items_center()
        .gap(px(7.))
        .pl(px(f.indent))
        .pr(px(10.))
        .hover(|s| s.bg(c(HOVER)));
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
