//! The session view's other tabs (docs/prototype.html `#sTabs`): Terminal,
//! Browser and History. Conversation stays in view.rs.
//!
//! - Terminal: a real shell in the run's worktree (term.rs); demo mode
//!   shows the prototype's static lines.
//! - Browser: no webview. Demo draws the prototype's preview natively; live
//!   lists what the session serves (local dev servers, and ports forwarded
//!   from its box) and opens it in the user's own browser.
//! - History: every tool call is a checkpoint (`renderHist`); a crew's are
//!   its goals.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command as Proc;
use std::time::Duration;

use gpui::{
    AnyElement, App, BoxShadow, ClickEvent, ClipboardItem, Context, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    ParentElement, ScrollEvent, SharedString, StatefulInteractiveElement, Styled, Window, div,
    point, prelude::FluentBuilder,
};
use mellifer_ui::{
    BtnKind, Tone as PillTone, button_sm, c, ca, color::*, cs, icon, mono, mono_text, pill_tone,
    px, rd, sans, text, ts,
};

use mellifer_core::GoalStatus;
use mellifer_core::ports::is_web;
use mellifer_protocol::{BoxView, GoalView, method};
use serde_json::{Value, json};

use crate::context::RightClick;
use crate::live::Command;
use crate::model::{Reply, SessionView, Tone, Turn};
use crate::pages::{self, Page};
use crate::parts::What;
use crate::term::{self, GridSize, TermPane, Terms};
use crate::view::MainView;

pub const TAB_TERMINAL: usize = 1;
pub const TAB_BROWSER: usize = 2;
pub const TAB_HISTORY: usize = 3;

/// UI state of the three tabs. The shells belong to the window, the rest to
/// the loaded pane (panes.rs).
#[derive(Default)]
pub struct TabsState {
    pub terms: Terms,
    pub find: Option<crate::term_find::Find>,
    pub ask: Option<crate::term_find::Ask>,
    pub link: Option<crate::term_links::Link>,
    /// The terminal in which text is being selected with the mouse.
    selecting: Option<String>,
    term_ticking: bool,
    pub pane: PaneTabs,
}

/// One pane's part of it.
#[derive(Default)]
pub struct PaneTabs {
    /// Focus the terminal on the next frame (after switching to its tab).
    pub focus_term: bool,
    /// Selected turn, 1-based; `None` is the latest.
    pub hist_sel: Option<usize>,
    /// Turn under the mouse (previewed).
    pub hist_pv: Option<usize>,
    hist_for: Option<String>,
    pub browser: Browser,
    /// The tab is a terminal on a whole box (Boxes › Terminal) instead of the
    /// session's shell.
    pub box_term: Option<BoxTerm>,
    /// Which of the session's shells the tab is.
    pub shell: u32,
}

impl std::ops::Deref for TabsState {
    type Target = PaneTabs;
    fn deref(&self) -> &PaneTabs {
        &self.pane
    }
}

impl std::ops::DerefMut for TabsState {
    fn deref_mut(&mut self) -> &mut PaneTabs {
        &mut self.pane
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BoxTerm {
    pub name: String,
    pub destination: String,
}

/// Boxes › Terminal: open a shell on the box in a tab of its own. The one it
/// had goes on.
pub fn open_box_terminal(
    v: &mut MainView,
    name: &str,
    destination: &str,
    cx: &mut Context<MainView>,
) {
    // A finished pane for this box starts over.
    let key = format!("box:{name}");
    if v.stabs.terms.get(&key).is_some_and(|p| p.exited()) {
        v.stabs.terms.remove(&key);
    }
    v.stabs.terms.errors.remove(&key);
    v.go(Page::Session, cx);
    v.open_tab(
        crate::layout::Tab {
            kind: TAB_TERMINAL,
            key: v.model.selected.clone(),
            on_box: Some(BoxTerm {
                name: name.to_string(),
                destination: destination.to_string(),
            }),
            ..Default::default()
        },
        cx,
    );
}

#[derive(Default)]
pub struct Browser {
    /// Desktop, iPhone, Android (demo).
    pub dev: usize,
    /// Design mode toggle (demo).
    pub design: bool,
    /// What the agent did, newest last (demo).
    pub log: Vec<String>,
    /// Listening ports of the session's worktree (live).
    pub ports: Vec<Port>,
    pub sel: usize,
    scanning: bool,
    scanned: bool,
    /// Scan again now instead of at the next interval.
    rescan: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub port: u16,
    pub pid: u32,
    pub command: String,
}

/// Send a command to the daemon; its answer lands in the model under `tag`.
fn rpc(v: &mut MainView, tag: String, method: &str, params: Value) {
    v.model.replies.insert(tag.clone(), Reply::Pending);
    v.backend.send(Command::Rpc {
        tag,
        method: method.to_string(),
        params,
    });
}

/// Session key used for the terminal pane.
fn pane_key(v: &MainView, s: &SessionView) -> String {
    if let Some(b) = &v.stabs.box_term {
        return format!("box:{}", b.name);
    }
    let key = if v.model.demo {
        format!("demo:{}", s.title)
    } else {
        v.model.selected.clone().unwrap_or_default()
    };
    shell_key(&key, v.stabs.shell)
}

/// The key of shell `n` of the session `key`. The first is the session's own.
pub fn shell_key(key: &str, n: u32) -> String {
    if n == 0 {
        key.to_string()
    } else {
        format!("{key}#{n}")
    }
}

/// The key of the shell the terminal tab `t` shows (live).
pub fn tab_key(t: &crate::layout::Tab) -> String {
    match &t.on_box {
        Some(b) => format!("box:{}", b.name),
        None => shell_key(t.key.as_deref().unwrap_or_default(), t.shell),
    }
}

/// The key of the terminal in the loaded pane, if one is in front.
pub fn front_key(v: &MainView) -> Option<String> {
    if v.page != Page::Session || v.tab != TAB_TERMINAL {
        return None;
    }
    let key = match &v.model.session {
        Some(s) => pane_key(v, s),
        None => pane_key(v, &SessionView::default()),
    };
    v.stabs.terms.get(&key).map(|_| key)
}

/// The mouse button came up after selecting in a terminal.
fn selected(v: &mut MainView, cx: &mut Context<MainView>) {
    if let Some(key) = v.stabs.selecting.take()
        && crate::prefs::TERM_COPY.on()
        && let Some(t) = v.stabs.terms.get(&key).and_then(TermPane::selected)
    {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(t));
    }
}

/// The terminal in the loaded pane.
#[cfg(feature = "bench")]
pub fn front_term(v: &MainView) -> Option<&TermPane> {
    let s = v.model.session.as_ref()?;
    v.stabs.terms.get(&pane_key(v, s))
}

/// Another session was selected: forget what belongs to the last one.
pub fn settle_selection(v: &mut MainView) {
    if v.stabs.hist_for == v.model.selected {
        return;
    }
    v.stabs.hist_for = v.model.selected.clone();
    v.stabs.hist_sel = None;
    v.stabs.hist_pv = None;
    v.stabs.browser.ports.clear();
    v.stabs.browser.sel = 0;
    v.stabs.browser.scanned = false;
    v.stabs.browser.rescan = true;
    v.stabs.browser.log.clear();
}

/// Called at the start of every frame for each pane: start the shell, timers and scans
/// the visible tab needs.
pub fn prepare(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    if v.page != Page::Session {
        return;
    }
    settle_selection(v);
    let s = match (v.model.session.clone(), &v.stabs.box_term) {
        (Some(s), _) => s,
        (None, Some(b)) => SessionView {
            host: b.name.clone(),
            ..SessionView::default()
        },
        (None, None) => return,
    };
    match v.tab {
        TAB_TERMINAL => {
            let key = pane_key(v, &s);
            // Its box can't keep a shell: connect plainly, in the same place.
            let mut old_focus = None;
            let plain = v.stabs.terms.check_start(&key);
            if plain {
                old_focus = v.stabs.terms.get(&key).and_then(|p| p.focus.clone());
                v.stabs.terms.remove(&key);
            }
            if v.stabs.terms.get(&key).is_none() && !v.stabs.terms.errors.contains_key(&key) {
                let size = term::START_SIZE;
                let on_box = match (&v.stabs.box_term, &s.remote) {
                    (Some(b), _) => Some((b.destination.clone(), None)),
                    // A run on a box: a shell in its worktree there.
                    (None, Some(r)) if !v.model.demo => {
                        Some((r.destination.clone(), r.dir.clone()))
                    }
                    _ => None,
                };
                // More terminals beside an agent's are plain shells.
                let run = match v.stabs.shell {
                    0 if v.stabs.box_term.is_none() => &s.run[..],
                    _ => &[],
                };
                let pane = if let Some((dest, dir)) = on_box {
                    if plain {
                        TermPane::ssh(&dest, dir.as_deref(), run, size)
                    } else {
                        let terms = &mut v.stabs.terms;
                        terms.open_on_box(&key, &dest, dir.as_deref(), run)
                    }
                } else if v.model.demo {
                    Ok(TermPane::fixed(
                        &demo_terminal(&s),
                        GridSize {
                            cols: 240,
                            rows: 60,
                        },
                    ))
                } else {
                    match &s.cwd {
                        Some(d) if !run.is_empty() => TermPane::run(d, run, size),
                        Some(d) => TermPane::shell(d, s.repo.as_deref(), size),
                        None => Err(anyhow::anyhow!("This session has no folder to open.")),
                    }
                };
                match pane {
                    Ok(mut p) => {
                        v.stabs.focus_term |= old_focus.is_none();
                        p.focus = old_focus.or_else(|| Some(cx.focus_handle()));
                        v.stabs.terms.insert(key.clone(), p);
                        // Soon again: that also saves a shell on a box.
                        cx.notify();
                    }
                    Err(e) => {
                        v.stabs.terms.errors.insert(key.clone(), e.to_string());
                    }
                }
            }
            // A shell that starts in another pane must not take the keyboard.
            if std::mem::take(&mut v.stabs.focus_term)
                && v.pane_focused()
                && let Some(h) = v.stabs.terms.get(&key).and_then(|p| p.focus.clone())
            {
                window.focus(&h, cx);
            }
            if v.stabs.find.is_some() {
                crate::term_find::settle(v, &key, cx);
            }
            ensure_term_ticker(v, cx);
        }
        TAB_BROWSER if !v.model.demo => ensure_port_scan(v, cx),
        _ => {}
    }
}

/// Repaint while a terminal is on screen and its shell writes.
fn ensure_term_ticker(v: &mut MainView, cx: &mut Context<MainView>) {
    if v.stabs.term_ticking {
        return;
    }
    v.stabs.term_ticking = true;
    cx.spawn(async move |this, cx| {
        loop {
            // By itself only to see that a connection is gone.
            let look = cx.background_executor().timer(Duration::from_millis(250));
            crate::term::NEWS.wait_or(look).await;
            let go = this.update(cx, |this, cx| {
                if !this.tab_visible(TAB_TERMINAL) {
                    this.stabs.term_ticking = false;
                    return false;
                }
                if this.stabs.terms.take_dirty() {
                    let shells = this.panes_with(TAB_TERMINAL);
                    this.redraw(
                        |w| match w {
                            What::Pane(p) => shells.contains(&p),
                            What::Bar | What::Strip(_) => true,
                            _ => false,
                        },
                        cx,
                    );
                }
                true
            });
            if !matches!(go, Ok(true)) {
                break;
            }
            // What comes until the next frame is drawn with it.
            cx.background_executor()
                .timer(Duration::from_millis(4))
                .await;
        }
    })
    .detach();
}

/// Rescan the worktree's listening ports every few seconds while the
/// Browser tab is open (live mode). A run on a box serves nothing here; its
/// forwarded ports come with the status.
fn ensure_port_scan(v: &mut MainView, cx: &mut Context<MainView>) {
    if v.stabs.browser.scanning {
        return;
    }
    v.stabs.browser.scanning = true;
    let pane = v.pane_id();
    cx.spawn(async move |this, cx| {
        let mut scanner = Scanner::default();
        loop {
            let job = this.update(cx, |this, _| {
                this.in_pane(pane, |this| {
                    if this.page != Page::Session || this.tab != TAB_BROWSER {
                        this.stabs.browser.scanning = false;
                        return None;
                    }
                    if std::mem::take(&mut this.stabs.browser.rescan) {
                        scanner = Scanner::default();
                    }
                    let key = this.model.selected.clone();
                    let dir = this
                        .model
                        .session
                        .as_ref()
                        .filter(|s| s.remote.is_none())
                        .and_then(|s| s.cwd.clone());
                    let shell = key
                        .as_deref()
                        .and_then(|k| this.stabs.terms.get(k))
                        .and_then(TermPane::pid);
                    Some((key, dir, shell))
                })
                .flatten()
            });
            let Ok(Some((key, dir, shell))) = job else {
                break;
            };
            let mut sc = std::mem::take(&mut scanner);
            let (ports, sc) = cx
                .background_executor()
                .spawn(async move {
                    let ports = dir.map(|d| sc.scan(&d, shell)).unwrap_or_default();
                    (ports, sc)
                })
                .await;
            scanner = sc;
            let alive = this.update(cx, |this, cx| {
                this.in_pane(pane, |this| {
                    // Another session was picked meanwhile: these aren't its ports.
                    if this.model.selected != key {
                        return;
                    }
                    let b = &mut this.stabs.browser;
                    if b.ports != ports || !b.scanned {
                        b.ports = ports;
                        b.scanned = true;
                        cx.notify();
                    }
                })
            });
            if alive.is_err() {
                break;
            }
            for _ in 0..10 {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let again = this.update(cx, |v, _| v.in_pane(pane, |v| v.stabs.browser.rescan));
                if !matches!(again, Ok(Some(false))) {
                    break;
                }
            }
        }
    })
    .detach();
}

/// The body under the tab bar for tabs other than Conversation.
pub fn body(v: &MainView, s: &SessionView, cx: &mut Context<MainView>) -> AnyElement {
    let on_box = v.tab == TAB_TERMINAL && v.stabs.box_term.is_some();
    if !v.model.demo && v.model.session.is_none() && !on_box {
        return no_session(v, cx);
    }
    match v.tab {
        TAB_TERMINAL => terminal(v, s, cx),
        TAB_BROWSER if v.model.demo => browser_demo(v, s, cx),
        TAB_BROWSER => browser_live(v, s, cx),
        _ => history(v, s, cx),
    }
}

/// A clickable `.btn.sm`.
fn act(
    id: &'static str,
    kind: BtnKind,
    label: impl Into<SharedString>,
    cx: &mut Context<MainView>,
    f: impl Fn(&mut MainView, &mut Window, &mut Context<MainView>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    button_sm(kind)
        .id(id)
        .flex_none()
        .cursor_pointer()
        .child(label.into())
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            f(this, window, cx);
            cx.notify();
        }))
}

/// A message in the middle of a tab with the buttons that help.
fn notice(
    title: impl Into<SharedString>,
    why: impl Into<SharedString>,
    buttons: Vec<AnyElement>,
) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(110.))
        .gap(px(18.))
        .child(pages::empty(title, why).flex_none())
        .child(div().flex().gap(px(8.)).children(buttons))
}

/// Live, and there is no session to show a tab of.
fn no_session(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    if v.nothing_yet() {
        return notice(
            "Open a folder to start",
            "Chats with agents and terminals live in it.",
            vec![v.open_folder_button(cx).into_any_element()],
        )
        .into_any_element();
    }
    if v.model.live.is_none() {
        let why = v.model.offline.clone().unwrap_or_default();
        return notice(
            "Not connected to Mellifer's background service",
            why,
            vec![
                act("ns-retry", BtnKind::Primary, "Try again", cx, |v, _, _| {
                    v.backend.send(Command::Connect);
                })
                .into_any_element(),
            ],
        )
        .into_any_element();
    }
    if v.opening() {
        return notice("Opening…", "Reading what it wrote.", Vec::new()).into_any_element();
    }
    notice(
        "No session is open",
        "Open a crew or one of its runs to see its terminal, dev servers and history.",
        vec![
            act(
                "ns-open",
                BtnKind::Primary,
                "Open a session",
                cx,
                |v, w, cx| {
                    v.open_palette(w, cx);
                },
            )
            .into_any_element(),
        ],
    )
    .into_any_element()
}

// ---------------------------------------------------------------- terminal

/// The prototype's Terminal tab as ANSI text.
fn demo_terminal(s: &SessionView) -> String {
    let turns: Vec<_> = s
        .turns
        .iter()
        .filter(|t| t.kind != "Ask")
        .map(|t| {
            let tone = match t.tone {
                Tone::Ok => 0,
                Tone::Warn => 1,
                Tone::Bad => 2,
            };
            (t.kind.clone(), t.target.clone(), t.meta.clone(), tone)
        })
        .collect();
    term::demo_ansi(&format!("alek@{}", s.host), &s.title, &s.asked, &turns)
}

/// The box the shell of the tab runs on.
fn box_of(v: &MainView, s: &SessionView) -> Option<String> {
    let whole = v.stabs.box_term.as_ref().map(|b| b.name.clone());
    whole.or(s.remote.as_ref().map(|r| r.box_name.clone()))
}

/// Files for what is on screen: the terminal, or else the message box.
pub fn take_files(
    v: &mut MainView,
    files: Vec<PathBuf>,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    match v.model.session.clone() {
        Some(s) if v.tab == TAB_TERMINAL => {
            let (key, on) = (pane_key(v, &s), box_of(v, &s));
            crate::transfers::drop_on_terminal(v, &key, on, &files, window, cx);
        }
        _ => v.add_paths(files, window, cx),
    }
}

fn terminal(v: &MainView, s: &SessionView, cx: &mut Context<MainView>) -> AnyElement {
    let key = pane_key(v, s);
    let Some(pane) = v.stabs.terms.get(&key) else {
        let Some(why) = v.stabs.terms.errors.get(&key).cloned() else {
            return div()
                .flex_1()
                .bg(c(BG))
                .px(px(term::PAD_X))
                .py(px(term::PAD_Y))
                .child(mono_text("Starting your shell…", 14., DIM))
                .into_any_element();
        };
        let on_box = v.stabs.box_term.is_some() || s.remote.is_some();
        let mut buttons = vec![
            act(
                "term-retry",
                BtnKind::Primary,
                "Try again",
                cx,
                move |v, _, _| {
                    v.stabs.terms.errors.remove(&key);
                    v.stabs.focus_term = true;
                },
            )
            .into_any_element(),
        ];
        if on_box {
            buttons.push(
                act(
                    "term-boxes",
                    BtnKind::Default,
                    "Open Boxes",
                    cx,
                    |v, _, cx| {
                        v.go(Page::Boxes, cx);
                    },
                )
                .into_any_element(),
            );
        }
        return notice("The terminal could not start", why, buttons)
            .bg(c(BG))
            .into_any_element();
    };
    let exited = pane.is_live() && pane.exited();
    let ended = match pane.end() {
        Some(term::End::Restarted) => "The box was restarted, and your shell ended with it.",
        _ => "The shell exited.",
    };
    let lost = pane.reconnecting().then(|| {
        div()
            .absolute()
            .top(px(10.))
            .right(px(12.))
            .h(px(26.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(rd(8.))
            .bg(c(RAI))
            .border_1()
            .border_color(c(LINE2))
            .child(div().size(px(6.)).rounded_full().bg(c(AMB)).flex_none())
            .child(text("Reconnecting… your shell is still running", 12., INK2).whitespace_nowrap())
    });
    let k1 = key.clone();
    let k2 = key.clone();
    let k3 = key.clone();
    let k4 = key.clone();
    let k5 = key.clone();
    let k6 = key.clone();
    let k7 = key.clone();
    let on = box_of(v, s);
    let bar = v.stabs.box_term.as_ref().map(|b| {
        div()
            .flex_none()
            .px(px(14.))
            .py(px(8.))
            .bg(c(BG))
            .border_b_1()
            .border_color(c(LINE))
            .child(text(format!("Shell on {}", b.name), 13.5, INK2))
    });
    let mut d = div()
        .id("term")
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .bg(mellifer_ui::raw(crate::schemes::bg()))
        .cursor_text()
        .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
            let Some(p) = this.stabs.terms.get(&k1) else {
                return;
            };
            if !p.is_live() {
                return;
            }
            if p.exited() {
                if ev.keystroke.key == "enter" {
                    this.stabs.terms.remove(&k1);
                    cx.notify();
                    cx.stop_propagation();
                }
                return;
            }
            if p.key(&ev.keystroke) {
                cx.stop_propagation();
                cx.notify();
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                let (at, m) = (ev.position, &ev.modifiers);
                if crate::term_links::click(this, &k2, at, m, window, cx) {
                    return;
                }
                let Some(p) = this.stabs.terms.get(&k2) else {
                    return;
                };
                if p.is_live() {
                    this.stabs.selecting = Some(k2.clone());
                    p.select_start(ev.position, ev.click_count);
                    cx.notify();
                }
                if let Some(h) = p.focus.clone() {
                    window.focus(&h, cx);
                }
            }),
        )
        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
            if ev.pressed_button == Some(MouseButton::Left)
                && let Some(p) = this.stabs.terms.get(&k4).filter(|p| p.is_live())
            {
                p.select_to(ev.position);
                cx.notify();
            } else if ev.pressed_button.is_none() {
                crate::term_links::hover(this, &k4, ev.position, &ev.modifiers, cx);
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| selected(this, cx)),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| selected(this, cx)),
        )
        .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, _, cx| {
            if !crate::term_links::held(&ev.modifiers) {
                crate::term_links::forget(this, cx);
            }
        }))
        .menu(cx, move |v| crate::context::terminal(v, &k5))
        .on_drop(
            cx.listener(move |this, f: &gpui::ExternalPaths, window, cx| {
                cx.stop_propagation();
                crate::transfers::drop_on_terminal(this, &k7, on.clone(), f.paths(), window, cx);
            }),
        )
        .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _, cx| {
            if let Some(p) = this.stabs.terms.get(&k3) {
                p.wheel(ev.delta);
                cx.notify();
            }
        }));
    if let Some(h) = &pane.focus {
        d = d.track_focus(h);
    }
    d.children(bar)
        .child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .child(pane.element())
                .children(lost)
                .children(crate::term_find::over(v, &key, cx))
                .children(crate::transfers::over_terminal(v, &key, cx)),
        )
        .when(exited, |d| {
            d.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(term::PAD_X))
                    .py(px(10.))
                    .bg(c(BG))
                    .border_t_1()
                    .border_color(c(LINE))
                    .child(mono_text(
                        format!("{ended} Press Enter to start a new one."),
                        13.,
                        DIM,
                    ))
                    .child(
                        act(
                            "term-new",
                            BtnKind::Default,
                            "Start a new shell",
                            cx,
                            move |v, _, _| {
                                v.stabs.terms.remove(&k6);
                                v.stabs.focus_term = true;
                            },
                        )
                        .ml_auto(),
                    ),
            )
        })
        .into_any_element()
}

// ---------------------------------------------------------------- browser

/// `.bicon`: 30px square icon button.
fn bicon(name: &'static str, on: bool) -> gpui::Div {
    div()
        .size(px(30.))
        .flex_none()
        .rounded(rd(8.))
        .border_1()
        .border_color(c(if on { INK } else { LINE2 }))
        .bg(c(if on { INK } else { RAI }))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .child(icon(name, 15., if on { 0x000000 } else { MUTE }))
}

/// `.burl`: the address bar.
fn burl(children: Vec<AnyElement>) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(32.))
        .rounded(rd(8.))
        .bg(c(0x070707))
        .border_1()
        .border_color(c(LINE2))
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .overflow_hidden()
        .font_family(mono())
        .text_size(cs(13.))
        .text_color(c(INK2))
        .whitespace_nowrap()
        .children(children)
}

/// `.btool`: the toolbar over the preview.
fn btool(children: Vec<AnyElement>) -> gpui::Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(14.))
        .py(px(10.))
        .border_b_1()
        .border_color(c(LINE))
        .children(children)
}

/// `.blog`: the log under the preview.
fn blog(lines: Vec<AnyElement>) -> gpui::Stateful<gpui::Div> {
    div()
        .id("blog")
        .flex_none()
        .max_h(px(120.))
        .overflow_y_scroll()
        .border_t_1()
        .border_color(c(LINE))
        .px(px(14.))
        .py(px(8.))
        .font_family(mono())
        .text_size(cs(12.5))
        .line_height(cs(21.25))
        .text_color(c(MUTE))
        .children(lines)
}

/// `.brw`: the Browser tab's column.
fn brw() -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .bg(c(BG))
}

/// `.bstage`: the scrolling area that holds the preview.
fn bstage(child: impl IntoElement) -> gpui::Stateful<gpui::Div> {
    div()
        .id("bstage")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .justify_center()
        .items_start()
        .p(px(18.))
        .child(child)
}

fn pick_dev(v: &mut MainView, i: usize) {
    v.stabs.browser.dev = i;
    v.stabs.browser.log.clear();
}

fn browser_demo(v: &MainView, s: &SessionView, cx: &mut Context<MainView>) -> AnyElement {
    let b = &v.stabs.browser;
    let port = s.ports.first().map(|p| p.0).unwrap_or(3000);
    let host = s.host.clone();
    let tool = btool(vec![
        bicon("back", false).into_any_element(),
        bicon("reload", false).into_any_element(),
        burl(vec![
            div().text_color(c(SAGE)).child("●").into_any_element(),
            div()
                .child(format!("{host}.mellifer.dev:{port}"))
                .into_any_element(),
            div()
                .ml(px(-8.))
                .text_color(c(DIM))
                .child("/pricing")
                .into_any_element(),
            div()
                .ml_auto()
                .text_color(c(DIM))
                .text_size(ts(11.5))
                .child(format!("tunnelled from {host}"))
                .into_any_element(),
        ])
        .into_any_element(),
        pages::seg(
            "brdev",
            &["Desktop", "iPhone", "Android"],
            b.dev,
            28.,
            cx,
            pick_dev,
        )
        .into_any_element(),
        bicon("pointer", b.design)
            .id("brdm")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.stabs.browser.design = !this.stabs.browser.design;
                cx.notify();
            }))
            .into_any_element(),
        button_sm(BtnKind::Default)
            .id("brag")
            .cursor_pointer()
            .child("Let the agent check it")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                agent_check(this);
                cx.notify();
            }))
            .into_any_element(),
    ]);

    let log: Vec<AnyElement> = if b.log.is_empty() {
        let dev = match b.dev {
            1 => format!("iOS Simulator · iPhone 15 · iOS 18.2, running on {host}"),
            2 => format!("Android emulator · Pixel 8 · API 35, running on {host}"),
            _ => format!("Chromium 131 on {host}"),
        };
        vec![
            div()
                .flex()
                .flex_wrap()
                .child(format!("{dev}. Agents can drive it with "))
                .child(div().text_color(c(INK2)).child("mellifer browser"))
                .child(" and ")
                .child(div().text_color(c(INK2)).child("mellifer device"))
                .child(".")
                .into_any_element(),
        ]
    } else {
        b.log
            .iter()
            .map(|l| div().child(l.clone()).into_any_element())
            .collect()
    };

    brw()
        .child(tool)
        .child(bstage(app_frame(b.dev, b.design)))
        .child(blog(log))
        .into_any_element()
}

/// "Let the agent check it": the prototype's scripted run, as its log.
fn agent_check(v: &mut MainView) {
    let name = v
        .model
        .session
        .as_ref()
        .map(|s| s.title.clone())
        .unwrap_or_default();
    let dev = match v.stabs.browser.dev {
        1 => "iPhone 15",
        2 => "Pixel 8",
        _ => "desktop",
    };
    v.stabs.browser.log = vec![
        format!("{name} mellifer browser open :3000/pricing"),
        "click  div.plan--team a.btn  → /signup?plan=team  ok".into(),
        "type   input[name=email]  \"qa@acme.dev\"".into(),
        "click  form.login button[type=submit]  → /dashboard  200".into(),
        "screenshot  saved to the session as proof  login-after.png".into(),
        format!("✓ Checked on {dev}: no redirect loop, sign-in works."),
    ];
}

/// The prototype's sample app (`.frame .appv`), drawn natively.
fn app_frame(dev: usize, design: bool) -> gpui::Div {
    const DARK: u32 = 0x0D0D0D;
    const SOFT: u32 = 0x5B5B5B;
    const RULE: u32 = 0xE3E3E3;
    const WHITE: u32 = 0xFFFFFF;
    let phone = dev > 0;
    let nav = div()
        .flex()
        .items_center()
        .gap(px(18.))
        .px(px(24.))
        .pt(px(match dev {
            1 => 40.,
            2 => 34.,
            _ => 16.,
        }))
        .pb(px(16.))
        .border_b_1()
        .border_color(c(RULE))
        .text_size(ts(13.5))
        .when(design, |d| d.border_1().border_color(ca(0x5B8DEF, 0.6)))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(ts(16.))
                .child("acme"),
        )
        .when(!phone, |d| {
            d.child(div().text_color(c(SOFT)).child("Product"))
                .child(div().text_color(c(SOFT)).child("Pricing"))
                .child(div().text_color(c(SOFT)).child("Docs"))
        })
        .child(
            div()
                .ml_auto()
                .bg(c(DARK))
                .text_color(c(WHITE))
                .rounded(rd(8.))
                .px(px(12.))
                .py(px(6.))
                .font_weight(FontWeight::MEDIUM)
                .child("Start free"),
        );
    let hero = div()
        .pt(px(40.))
        .px(px(24.))
        .pb(px(18.))
        .flex()
        .flex_col()
        .items_center()
        .child(
            div()
                .text_size(ts(30.))
                .line_height(ts(36.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_center()
                .child("Plans that scale with your team"),
        )
        .child(
            div()
                .mt(px(8.))
                .text_color(c(SOFT))
                .text_center()
                .child("Every plan includes unlimited projects."),
        );
    let plan = |name: &'static str,
                price: &'static str,
                note: &'static str,
                cta: &'static str,
                hl: bool| {
        div()
            .when(!phone, |d| d.flex_1().flex_basis(px(0.)))
            .min_w_0()
            .border_1()
            .border_color(c(if hl { DARK } else { RULE }))
            .rounded(rd(12.))
            .p(px(16.))
            .bg(c(WHITE))
            .flex()
            .flex_col()
            .child(
                div()
                    .text_size(ts(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name),
            )
            .child(
                div()
                    .my(px(6.))
                    .text_size(ts(26.))
                    .line_height(ts(32.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(price),
            )
            .child(div().text_size(ts(13.)).text_color(c(DIM)).child(note))
            .child(
                div()
                    .mt(px(10.))
                    .rounded(rd(8.))
                    .p(px(8.))
                    .flex()
                    .justify_center()
                    .font_weight(FontWeight::MEDIUM)
                    .bg(c(if hl { DARK } else { 0xEEEEEE }))
                    .text_color(c(if hl { WHITE } else { DARK }))
                    .child(cta),
            )
    };
    let plans = div()
        .flex()
        .when(phone, |d| d.flex_col())
        .gap(px(12.))
        .pt(px(18.))
        .px(px(24.))
        .pb(px(30.))
        .child(plan(
            "Starter",
            "$0",
            "For side projects",
            "Choose Starter",
            false,
        ))
        .child(plan(
            "Team",
            "$45",
            "Per seat, per month",
            "Choose Team",
            true,
        ))
        .child(plan(
            "Enterprise",
            "Talk to us",
            "SSO, audit, VPC",
            "Contact sales",
            false,
        ));
    let inp = |t: &'static str| {
        div()
            .mt(px(8.))
            .min_h(px(36.))
            .border_1()
            .border_color(c(0xDCDAD3))
            .rounded(rd(8.))
            .px(px(10.))
            .py(px(8.))
            .text_size(ts(13.))
            .text_color(c(0x888888))
            .child(t)
    };
    let login = div()
        .w(px(300.))
        .mx_auto()
        .mb(px(34.))
        .border_1()
        .border_color(c(RULE))
        .rounded(rd(12.))
        .p(px(18.))
        .bg(c(WHITE))
        .flex()
        .flex_col()
        .child(div().font_weight(FontWeight::SEMIBOLD).child("Sign in"))
        .child(inp("Email"))
        .child(inp("Password"))
        .child(
            div()
                .mt(px(12.))
                .rounded(rd(8.))
                .p(px(8.))
                .bg(c(DARK))
                .text_color(c(WHITE))
                .flex()
                .justify_center()
                .font_weight(FontWeight::MEDIUM)
                .child("Sign in"),
        );

    let (max_w, radius, border) = match dev {
        1 => (340., 38., 10.),
        2 => (350., 26., 9.),
        _ => (980., 10., 0.),
    };
    div()
        .w_full()
        .max_w(px(max_w))
        .flex_none()
        .rounded(rd(radius))
        .when(border > 0., |d| {
            d.border(px(border)).border_color(c(HI)).min_h(px(640.))
        })
        .bg(c(0xF9F9F9))
        .overflow_hidden()
        .shadow(vec![BoxShadow {
            color: mellifer_ui::shade(0.4),
            offset: point(px(0.), px(20.)),
            blur_radius: px(60.),
            spread_radius: px(0.),
            inset: false,
        }])
        .font_family(sans())
        .text_size(ts(14.))
        .line_height(ts(21.))
        .text_color(c(DARK))
        .flex()
        .flex_col()
        .child(nav)
        .child(hero)
        .child(plans)
        .child(login)
}

/// One address the Browser tab can open.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Served {
    /// The port on this computer.
    port: u16,
    url: String,
    what: String,
    detail: String,
    /// The box it is forwarded from, whose forward can be closed.
    from: Option<String>,
}

/// What a session serves: its local dev servers, then the ports forwarded
/// from its boxes.
fn served(ports: &[Port], boxes: &[&BoxView]) -> Vec<Served> {
    let local = ports.iter().map(|p| Served {
        port: p.port,
        url: local_url(p.port),
        what: p.command.clone(),
        detail: format!("pid {}", p.pid),
        from: None,
    });
    let forwarded = boxes.iter().flat_map(|b| {
        // A browser has no use for a database.
        let web = b
            .forwards
            .iter()
            .filter(|f| is_web(f.remote_port, f.command.as_deref()));
        web.map(|f| Served {
            port: f.local_port,
            url: f.address(),
            what: f.label(),
            detail: if f.auto { "auto" } else { "" }.into(),
            from: Some(f.box_name.clone()),
        })
    });
    local.chain(forwarded).collect()
}

/// The boxes whose ports belong to the selected session: the one its run is
/// on, or for a crew the boxes it may use.
fn session_boxes<'a>(v: &'a MainView, s: &SessionView) -> Vec<&'a BoxView> {
    let Some(fleet) = v.model.fleet.as_deref() else {
        return Vec::new();
    };
    let names: Vec<&str> = if let Some(r) = &s.remote {
        vec![&r.box_name]
    } else {
        v.model
            .selected
            .as_deref()
            .and_then(|k| k.strip_prefix("crew:"))
            .and_then(|n| {
                let st = v.model.live.as_deref()?;
                let id = st.crews.iter().find(|cv| cv.crew.name == n)?.crew.id;
                fleet.crew_boxes.get(&id)
            })
            .map(|b| b.boxes.iter().map(String::as_str).collect())
            .unwrap_or_default()
    };
    names
        .into_iter()
        .filter_map(|n| fleet.find(n).map(|b| &b.view))
        .collect()
}

/// Reply tag of the Browser tab's commands for box `name`.
fn box_tag(name: &str) -> String {
    format!("tab:ports:{name}")
}

fn browser_live(v: &MainView, s: &SessionView, cx: &mut Context<MainView>) -> AnyElement {
    let b = &v.stabs.browser;
    let boxes = session_boxes(v, s);
    let list_of = served(&b.ports, &boxes);
    let sel = b.sel.min(list_of.len().saturating_sub(1));
    let cur = list_of.get(sel);
    let url = cur.map(|p| p.url.clone());
    let tool = btool(vec![
        bicon("reload", false)
            .id("brre")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.stabs.browser.scanned = false;
                this.stabs.browser.rescan = true;
                this.backend.send(Command::Refresh);
                cx.notify();
            }))
            .into_any_element(),
        burl(vec![
            div()
                .text_color(c(if cur.is_some() { SAGE } else { DIM }))
                .child("●")
                .into_any_element(),
            match cur {
                Some(p) => div().child(short_url(&p.url)).into_any_element(),
                None => div()
                    .text_color(c(DIM))
                    .child("Nothing is being served yet")
                    .into_any_element(),
            },
            div()
                .ml_auto()
                .text_color(c(DIM))
                .text_size(ts(11.5))
                .child(match cur.and_then(|p| p.from.as_ref()) {
                    Some(n) => format!("forwarded from {n}"),
                    None => format!("on {}", s.host),
                })
                .into_any_element(),
        ])
        .into_any_element(),
    ])
    .when_some(url, |d, u| {
        let copy = u.clone();
        d.child(act(
            "brcopy",
            BtnKind::Default,
            "Copy link",
            cx,
            move |v, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                crate::toast::push(v, "Link copied");
            },
        ))
        .child(act(
            "bropen",
            BtnKind::Primary,
            "Open in your browser",
            cx,
            move |_, _, cx| open_local_url(&u, cx),
        ))
    });

    let mut list = div().w_full().max_w(px(720.)).flex().flex_col().gap(px(8.));
    if list_of.is_empty() {
        let looking = s.remote.is_none() && !b.scanned;
        let title = if looking {
            "Looking for dev servers…"
        } else {
            "Nothing is being served yet"
        };
        list = list.child(
            notice(
                title,
                "Start a dev server in the Terminal tab and it shows up here.",
                vec![
                    act(
                        "br-term",
                        BtnKind::Primary,
                        "Open the terminal",
                        cx,
                        |v, _, cx| v.set_tab(TAB_TERMINAL, cx),
                    )
                    .into_any_element(),
                ],
            )
            .pt(px(60.)),
        );
    }
    for (ix, p) in list_of.iter().enumerate() {
        let on = ix == sel;
        let u = p.url.clone();
        let port = p.port;
        list = list.child(
            div()
                .id(("port", ix))
                .h(px(48.))
                .flex_none()
                .px(px(14.))
                .rounded(rd(10.))
                .border_1()
                .border_color(c(if on { LINE2 } else { LINE }))
                .bg(c(if on { RAI } else { PAN }))
                .hover(|d| d.bg(mellifer_ui::hover()))
                .flex()
                .items_center()
                .gap(px(12.))
                .cursor_pointer()
                .child(div().size(px(7.)).rounded_full().bg(c(SAGE)).flex_none())
                .child(mono_text(short_url(&p.url), 13.5, INK).flex_none())
                .child(
                    text(p.what.clone(), 13.5, MUTE)
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis(),
                )
                .child(mono_text(p.detail.clone(), 12., DIM).ml_auto().flex_none())
                .when_some(p.from.clone(), |d, name| {
                    let busy = matches!(v.model.replies.get(&box_tag(&name)), Some(Reply::Pending));
                    d.child(
                        button_sm(BtnKind::Ghost)
                            .id(("portclose", ix))
                            .child(if busy { "Working…" } else { "Close" })
                            .when(!busy, |d| {
                                d.cursor_pointer().on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        // Not also the row's own click.
                                        cx.stop_propagation();
                                        rpc(
                                            this,
                                            box_tag(&name),
                                            method::BOX_UNFORWARD,
                                            json!({"name": name, "local_port": port}),
                                        );
                                        cx.notify();
                                    },
                                ))
                            }),
                    )
                })
                .child(text("Open", 13., INK2).flex_none())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.stabs.browser.sel = ix;
                    open_local_url(&u, cx);
                    cx.notify();
                })),
        );
    }
    for (ix, bx) in boxes.iter().enumerate() {
        let tag = box_tag(&bx.name);
        let reply = v.model.replies.get(&tag);
        if let Some(Reply::Err(e)) = reply {
            list = list.child(text(format!("{}: {e}", bx.name), 13., RED));
        }
        let name = bx.name.clone();
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .py(px(4.))
            .child(
                text(
                    if bx.auto_ports {
                        format!("Ports that open on {name} show up here by themselves.")
                    } else {
                        format!("Ports on {name} are not forwarded by themselves.")
                    },
                    13.,
                    DIM,
                )
                .flex_1()
                .min_w_0(),
            );
        if !bx.auto_ports {
            let busy = matches!(reply, Some(Reply::Pending));
            row = row.child(
                button_sm(BtnKind::Default)
                    .id(("br-auto", ix))
                    .flex_none()
                    .child(if busy { "Turning on…" } else { "Turn on" })
                    .when(!busy, |d| {
                        d.cursor_pointer().on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                rpc(
                                    this,
                                    box_tag(&name),
                                    method::BOX_AUTO_PORTS,
                                    json!({"name": name, "on": true}),
                                );
                                cx.notify();
                            },
                        ))
                    }),
            );
        }
        row = row.child(
            button_sm(BtnKind::Ghost)
                .id(("br-boxes", ix))
                .flex_none()
                .cursor_pointer()
                .child("Forward a port…")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.go(Page::Boxes, cx))),
        );
        list = list.child(row);
    }

    brw()
        .child(tool)
        .child(bstage(list))
        .child(blog(vec![
            div()
                .child(
                    "Pages open in your own browser. Mellifer lists what this session serves \
                     on localhost; it does not embed web pages.",
                )
                .into_any_element(),
        ]))
        .into_any_element()
}

/// `http://localhost:<port>/` for a scanned port.
pub fn local_url(port: u16) -> String {
    format!("http://localhost:{port}/")
}

/// `localhost:3000` of `http://localhost:3000/`.
fn short_url(u: &str) -> String {
    let u = u.strip_prefix("http://").unwrap_or(u);
    u.trim_end_matches('/').to_string()
}

/// Only plain-http loopback URLs with a numeric port and a simple path. The
/// Browser tab is the one place `http://` may be opened, and only for this.
pub fn is_local_url(u: &str) -> bool {
    let Some(rest) = u.strip_prefix("http://") else {
        return false;
    };
    let (hostport, path) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    let Some((host, port)) = hostport.split_once(':') else {
        return false;
    };
    // `shop.localhost`: a port of a box, by name.
    let named = host.strip_suffix(".localhost").is_some_and(|n| {
        !n.is_empty()
            && n.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    });
    if host != "localhost" && host != "127.0.0.1" && !named {
        return false;
    }
    let port_ok = !port.is_empty()
        && port.len() <= 5
        && port.bytes().all(|b| b.is_ascii_digit())
        && !port.starts_with('0')
        && port.parse::<u32>().is_ok_and(|p| (1..=65535).contains(&p));
    port_ok
        && !path.starts_with("//")
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-._~?=&%#".contains(&b))
}

/// Open `u` in the user's browser if it passes [`is_local_url`].
pub fn open_local_url(u: &str, cx: &mut App) {
    if is_local_url(u) {
        cx.open_url(u);
    }
}

/// Finds the dev servers of a worktree. Keeps the last answer, because
/// asking Windows about its processes takes a second.
#[derive(Default)]
struct Scanner {
    #[cfg(windows)]
    last: Option<(WinKey, Vec<Port>)>,
}

/// What the last Windows scan was for: folder, shell, and (port, pid) pairs.
#[cfg(windows)]
type WinKey = (PathBuf, Option<u32>, Vec<(u16, u32)>);

#[cfg(unix)]
impl Scanner {
    /// TCP ports in LISTEN state whose process runs in `dir` (its cwd is
    /// `dir` or below), from `lsof`.
    fn scan(&mut self, dir: &Path, _shell: Option<u32>) -> Vec<Port> {
        let bin = ["/usr/sbin/lsof", "/usr/bin/lsof"]
            .into_iter()
            .find(|p| Path::new(p).exists())
            .unwrap_or("/usr/sbin/lsof");
        let lsof = |args: &[&str]| output(Proc::new(bin).args(args));
        let listening = parse_listen(&lsof(&["-nP", "-iTCP", "-sTCP:LISTEN", "-Fpcn"]));
        if listening.is_empty() {
            return Vec::new();
        }
        let mut pids: Vec<String> = listening.iter().map(|p| p.pid.to_string()).collect();
        pids.sort();
        pids.dedup();
        let cwds = parse_cwds(&lsof(&["-a", "-d", "cwd", "-Fn", "-p", &pids.join(",")]));
        let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        by_port(
            listening
                .into_iter()
                .filter(|p| cwds.get(&p.pid).is_some_and(|c| c.starts_with(&dir)))
                .collect(),
        )
    }
}

#[cfg(windows)]
impl Scanner {
    /// TCP ports in LISTEN state that belong to `dir`. Windows doesn't tell
    /// where a process runs, so these are the ones started from the
    /// Terminal tab (`shell` or below it) or with `dir` in their command.
    fn scan(&mut self, dir: &Path, shell: Option<u32>) -> Vec<Port> {
        let sys = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into()))
            .join("System32");
        let listening = parse_netstat(&output(Proc::new(sys.join("netstat.exe")).arg("-ano")));
        if listening.is_empty() {
            return Vec::new();
        }
        let key = (dir.to_path_buf(), shell, listening);
        if let Some((k, ports)) = &self.last
            && *k == key
        {
            return ports.clone();
        }
        let table = output(
            Proc::new(sys.join(r"WindowsPowerShell\v1.0\powershell.exe")).args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::OutputEncoding=[Text.Encoding]::UTF8; \
                 Get-CimInstance Win32_Process | ForEach-Object { \
                 ($_.ProcessId,$_.ParentProcessId,$_.Name,($_.CommandLine -replace '\\s+',' ')) -join \"`t\" }",
            ]),
        );
        let procs = parse_procs(&table);
        let ports = by_port(
            key.2
                .iter()
                .filter(|(_, pid)| belongs(*pid, &procs, dir, shell))
                .map(|(port, pid)| Port {
                    port: *port,
                    pid: *pid,
                    command: procs.get(pid).map(|p| p.name.clone()).unwrap_or_default(),
                })
                .collect(),
        );
        // An empty table is a failed query: ask again next time.
        if !procs.is_empty() {
            self.last = Some((key, ports.clone()));
        }
        ports
    }
}

/// What a helper command printed; nothing if it could not run.
fn output(cmd: &mut Proc) -> String {
    mellifer_sys::quiet(cmd)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// Sorted by port, each port once (IPv4 and IPv6 are listed apart).
fn by_port(mut v: Vec<Port>) -> Vec<Port> {
    v.sort_by_key(|p| p.port);
    v.dedup_by_key(|p| p.port);
    v
}

/// Listening (port, pid) pairs from `netstat -ano`. The state's name is
/// translated, so go by the foreign address, which has port 0.
#[cfg(any(windows, test))]
fn parse_netstat(out: &str) -> Vec<(u16, u32)> {
    let port = |a: &str| a.rsplit(':').next().and_then(|p| p.parse::<u16>().ok());
    let mut v: Vec<(u16, u32)> = out
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let (Some(&"TCP"), Some(local), Some(foreign), Some(pid)) =
                (f.first(), f.get(1), f.get(2), f.last())
            else {
                return None;
            };
            if port(foreign) != Some(0) {
                return None;
            }
            Some((port(local)?, pid.parse().ok()?))
        })
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// A process in Windows' process table.
#[cfg(any(windows, test))]
struct WinProc {
    parent: u32,
    name: String,
    command: String,
}

/// Lines of pid, parent pid, name and command line, split by tabs.
#[cfg(any(windows, test))]
fn parse_procs(out: &str) -> HashMap<u32, WinProc> {
    out.lines()
        .filter_map(|l| {
            let mut f = l.trim_end().splitn(4, '\t');
            let pid = f.next()?.trim_start_matches('\u{feff}').parse().ok()?;
            Some((
                pid,
                WinProc {
                    parent: f.next()?.parse().ok()?,
                    name: f.next()?.to_string(),
                    command: f.next().unwrap_or("").to_string(),
                },
            ))
        })
        .collect()
}

/// Whether process `pid` was started below `shell`, or names `dir` in its
/// command line.
#[cfg(any(windows, test))]
fn belongs(pid: u32, procs: &HashMap<u32, WinProc>, dir: &Path, shell: Option<u32>) -> bool {
    let norm = |s: &str| s.replace('/', "\\").to_lowercase();
    let dir = norm(&dir.to_string_lossy());
    let dir = dir.trim_end_matches('\\');
    let names_dir = |cmd: &str| {
        let cmd = norm(cmd);
        // The whole folder name: C:\app is not C:\app2.
        cmd.match_indices(dir).any(|(i, _)| {
            matches!(
                cmd[i + dir.len()..].chars().next(),
                None | Some('\\' | '"' | '\'' | ' ')
            )
        })
    };
    let mut at = pid;
    // Parent ids can go in circles once Windows reuses them.
    for _ in 0..32 {
        if Some(at) == shell {
            return true;
        }
        let Some(p) = procs.get(&at) else {
            return false;
        };
        // Only the server's own command: an editor opened on the folder is
        // the parent of much that has nothing to do with it.
        if at == pid && names_dir(&p.command) {
            return true;
        }
        at = p.parent;
    }
    false
}

/// Parse `lsof -F pcn` output for listening sockets.
#[cfg(any(unix, test))]
pub fn parse_listen(out: &str) -> Vec<Port> {
    let mut res = Vec::new();
    let (mut pid, mut cmd) = (0u32, String::new());
    for line in out.lines() {
        let (tag, val) = line.split_at(line.len().min(1));
        match tag {
            "p" => pid = val.parse().unwrap_or(0),
            "c" => cmd = val.to_string(),
            "n" => {
                // "*:3000", "127.0.0.1:3000", "[::1]:3000"
                if let Some(port) = val.rsplit(':').next().and_then(|p| p.parse::<u16>().ok())
                    && pid != 0
                {
                    res.push(Port {
                        port,
                        pid,
                        command: cmd.clone(),
                    });
                }
            }
            _ => {}
        }
    }
    res
}

/// Parse `lsof -d cwd -F n` output into pid → cwd.
#[cfg(any(unix, test))]
pub fn parse_cwds(out: &str) -> HashMap<u32, PathBuf> {
    let mut res = HashMap::new();
    let mut pid = 0u32;
    for line in out.lines() {
        let (tag, val) = line.split_at(line.len().min(1));
        match tag {
            "p" => pid = val.parse().unwrap_or(0),
            "n" if pid != 0 => {
                res.insert(pid, PathBuf::from(val));
            }
            _ => {}
        }
    }
    res
}

// ---------------------------------------------------------------- history

/// The goal a crew's checkpoint stands for (live), from its "#12".
fn goal_of_turn<'a>(v: &'a MainView, t: &Turn) -> Option<&'a GoalView> {
    if !v.model.selected.as_deref()?.starts_with("crew:") {
        return None;
    }
    let id: i64 = t.kind.strip_prefix('#')?.parse().ok()?;
    find_goal(v, |g| g.goal.id == id)
}

/// The goal the selected run works on (live).
fn goal_of_run(v: &MainView) -> Option<&GoalView> {
    let id: i64 = v
        .model
        .selected
        .as_deref()?
        .strip_prefix("run:")?
        .parse()
        .ok()?;
    find_goal(v, |g| g.runs.iter().any(|r| r.id == id))
}

fn find_goal(v: &MainView, f: impl Fn(&GoalView) -> bool) -> Option<&GoalView> {
    let st = v.model.live.as_deref()?;
    st.crews.iter().flat_map(|cv| &cv.goals).find(|g| f(g))
}

/// "Open in Review", for a goal that has a card there: done, or with a pull
/// request.
fn review_button(goal: Option<&GoalView>, cx: &mut Context<MainView>) -> Option<AnyElement> {
    let g = &goal?.goal;
    let (id, branch) = (g.id, g.branch.is_some());
    (g.status == GoalStatus::Done || g.pr_url.is_some()).then(|| {
        act(
            "h-review",
            BtnKind::Default,
            "Open in Review",
            cx,
            move |v, _, cx| {
                if branch {
                    pages::review::open_diff(v, id, Page::Review, cx);
                }
                v.go(Page::Review, cx);
            },
        )
        .into_any_element()
    })
}

/// The file a turn worked on, if it is still inside the session's folder.
fn turn_file(cwd: &Path, target: &str) -> Option<PathBuf> {
    let root = mellifer_sys::canonicalize(cwd).ok()?;
    let p = mellifer_sys::canonicalize(&root.join(target)).ok()?;
    (p != root && p.starts_with(&root)).then_some(p)
}

/// What can be done with a run's selected tool call (live).
fn turn_buttons(
    v: &MainView,
    s: &SessionView,
    t: &Turn,
    cx: &mut Context<MainView>,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    if !t.target.is_empty() {
        let target = t.target.clone();
        out.push(
            act("h-copy", BtnKind::Default, "Copy", cx, move |v, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(target.clone()));
                crate::toast::push(v, "Copied");
            })
            .into_any_element(),
        );
    }
    let is_file = matches!(
        t.kind.as_str(),
        "Read" | "Edit" | "MultiEdit" | "Write" | "NotebookEdit"
    );
    if is_file
        && !t.target.is_empty()
        && s.remote.is_none()
        && let Some(cwd) = s.cwd.clone()
    {
        let target = t.target.clone();
        out.push(
            // Only shows it: opening a file an agent wrote could run it.
            act(
                "h-show",
                BtnKind::Default,
                "Show in folder",
                cx,
                move |v, _, cx| match turn_file(&cwd, &target) {
                    Some(p) => cx.reveal_path(&p),
                    None => crate::toast::push(v, "That file is not in the session's folder"),
                },
            )
            .into_any_element(),
        );
    }
    out.extend(review_button(goal_of_run(v), cx));
    out
}

/// A goal's text, summary and runs, each of which opens.
fn goal_detail(g: &GoalView, cx: &mut Context<MainView>) -> gpui::Div {
    let goal = &g.goal;
    let mut runs: Vec<_> = g.runs.iter().collect();
    runs.sort_by_key(|r| r.id);
    let mut rows = div().flex().flex_col().gap(px(8.));
    if runs.is_empty() {
        rows = rows.child(text("No runs yet.", 14., MUTE));
    }
    for r in runs {
        let key = format!("run:{}", r.id);
        rows = rows.child(
            div()
                .id(("h-run", r.id as usize))
                .h(px(44.))
                .px(px(14.))
                .rounded(rd(10.))
                .border_1()
                .border_color(c(LINE))
                .hover(|d| d.bg(mellifer_ui::hover()))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(mono_text(pages::project::run_name(r), 13.5, INK).flex_none())
                .child(
                    text(r.title.clone(), 13.5, MUTE)
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis(),
                )
                .child(
                    mono_text(
                        crate::agents::with_cost(r.status.to_string(), r.agent, r.cost_usd),
                        12.5,
                        DIM,
                    )
                    .ml_auto()
                    .flex_none(),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.select(key.clone(), cx);
                })),
        );
    }
    let section = |name: &'static str, t: &str| {
        div()
            .flex()
            .flex_col()
            .child(pages::lab(name).mb(px(8.)))
            .child(crate::view::prose(t, 15., INK2))
    };
    div()
        .flex()
        .flex_col()
        .gap(px(18.))
        .child(section("Goal", &goal.text))
        .when_some(goal.done_when.as_deref(), |d, t| {
            d.child(section("Done when", t))
        })
        .when_some(goal.plan_summary.as_deref(), |d, t| {
            d.child(section("Plan", t))
        })
        .when_some(goal.note.as_deref(), |d, t| d.child(section("Note", t)))
        .child(
            div()
                .flex()
                .flex_col()
                .child(pages::lab("Runs").mb(px(8.)))
                .child(rows),
        )
}

fn history(v: &MainView, s: &SessionView, cx: &mut Context<MainView>) -> AnyElement {
    let t = &s.turns;
    let total = t.len();
    let is_crew = !v.model.demo
        && v.model
            .selected
            .as_deref()
            .is_some_and(|k| k.starts_with("crew:"));
    if total == 0 && is_crew {
        return notice(
            "No goals yet",
            "Each goal you give this crew becomes a checkpoint here.",
            vec![
                act("h-goal", BtnKind::Primary, "New goal", cx, |v, w, cx| {
                    crate::forms::new_goal(v, w, cx);
                })
                .into_any_element(),
            ],
        )
        .into_any_element();
    }
    if total == 0 {
        return notice(
            "No checkpoints yet",
            "Every tool call the agent makes becomes one.",
            vec![
                act(
                    "h-conv",
                    BtnKind::Default,
                    "Open the conversation",
                    cx,
                    |v, _, cx| v.set_tab(0, cx),
                )
                .into_any_element(),
            ],
        )
        .into_any_element();
    }
    let pane = v.pane_id();
    let sel = v.stabs.hist_sel.unwrap_or(total).clamp(1, total);
    let pv = v.stabs.hist_pv.filter(|n| (1..=total).contains(n));

    // ---- the list (`.turns`), newest first
    let mut list = div()
        .id("hturns")
        .w(px(470.))
        .max_w(gpui::relative(0.5))
        .flex_none()
        .h_full()
        .border_r_1()
        .border_color(c(LINE))
        .overflow_y_scroll()
        .py(px(14.))
        .px(px(12.))
        .flex()
        .flex_col()
        .child(
            text(
                if is_crew {
                    "Every goal is a checkpoint. Click one to see its runs."
                } else {
                    "Every turn is a checkpoint. Click one to select it."
                },
                13.5,
                MUTE,
            )
            .pt(px(2.))
            .px(px(12.))
            .pb(px(10.)),
        );
    for (i, turn) in t.iter().enumerate().rev() {
        let n = i + 1;
        let is_sel = n == sel;
        let is_pv = pv == Some(n) && !is_sel;
        let meta_col = match turn.tone {
            Tone::Ok => DIM,
            Tone::Warn => AMB,
            Tone::Bad => RED,
        };
        list = list.child(
            div()
                .id(("tu", n))
                .relative()
                .flex_none()
                .h(px(40.))
                .px(px(12.))
                .rounded(rd(9.))
                .flex()
                .items_center()
                .gap(px(12.))
                .cursor_pointer()
                .font_family(mono())
                .text_size(cs(13.5))
                .text_color(c(if is_sel { INK } else { INK2 }))
                .when(is_sel, |d| d.bg(mellifer_ui::selected()))
                .when(is_pv, |d| d.bg(c(0x0B0B0B)))
                .when(n > sel, |d| d.opacity(0.38))
                .when(is_sel, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(-12.))
                            .top(px(9.))
                            .w(px(3.))
                            .h(px(22.))
                            .rounded_r(rd(3.))
                            .bg(c(INK)),
                    )
                })
                .child(
                    div()
                        .w(px(22.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .text_color(c(DIM))
                        .child(n.to_string()),
                )
                .child(
                    div()
                        .w(px(50.))
                        .flex_none()
                        .text_color(c(INK))
                        .font_weight(FontWeight::MEDIUM)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(turn.kind.clone()),
                )
                .child(
                    div()
                        .max_w(px(190.))
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(turn.target.clone()),
                )
                .child(
                    div()
                        .ml_auto()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_size(ts(12.5))
                        .text_color(c(meta_col))
                        .child(turn.meta.clone()),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.stabs.hist_sel = Some(n);
                    cx.notify();
                }))
                .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                    this.in_pane(pane, |this| {
                        if *h {
                            this.stabs.hist_pv = Some(n);
                        } else if this.stabs.hist_pv == Some(n) {
                            this.stabs.hist_pv = None;
                        }
                    });
                    cx.notify();
                })),
        );
    }

    // ---- the detail (`.hdet`)
    let shown = pv.unwrap_or(sel);
    let st = &t[sel - 1];
    let tu = &t[shown - 1];
    let latest = sel == total;
    let previewing = shown != sel;
    let goal = goal_of_turn(v, tu);
    let buttons = if v.model.demo {
        Vec::new()
    } else if let Some(g) = goal_of_turn(v, st) {
        let pr = g.goal.pr_url.clone().filter(|u| pages::is_web_url(u));
        pr.map(|u| {
            act(
                "h-pr",
                BtnKind::Default,
                "Open pull request",
                cx,
                move |_, _, cx| {
                    pages::open_web_url(&u, cx);
                },
            )
            .into_any_element()
        })
        .into_iter()
        .chain(review_button(Some(g), cx))
        .collect()
    } else {
        turn_buttons(v, s, st, cx)
    };

    let selbar = div()
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(16.))
        .py(px(12.))
        .rounded(rd(12.))
        .bg(c(RAI))
        .border_1()
        .border_color(c(LINE2))
        .child(pill_tone("Selected", PillTone::Sage).flex_none())
        .child(
            text(
                if is_crew {
                    format!("Goal {} · {}", st.kind, st.target)
                } else {
                    format!("Turn {sel} of {total} · {} {}", st.kind, st.target)
                },
                15.,
                INK,
            )
            .font_weight(FontWeight::SEMIBOLD)
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis(),
        )
        .map(|d| {
            if !v.model.demo {
                d.child(
                    div()
                        .ml_auto()
                        .flex()
                        .flex_none()
                        .gap(px(8.))
                        .children(buttons),
                )
            } else if latest {
                d.child(
                    text(
                        "This is the latest turn. Select an earlier one to rewind or branch.",
                        13.5,
                        MUTE,
                    )
                    .ml_auto()
                    .flex_none(),
                )
            } else {
                d.child(
                    div()
                        .ml_auto()
                        .flex()
                        .flex_none()
                        .gap(px(8.))
                        .child(button_sm(BtnKind::Default).child(format!("Rewind to turn {sel}…")))
                        .child(button_sm(BtnKind::Primary).child("Try alternatives from here…")),
                )
            }
        });

    let code: Vec<AnyElement> = if tu.diff.is_empty() {
        vec![code_line(
            'c',
            "",
            &format!("{} {}  →  {}", tu.kind, tu.target, tu.meta),
        )]
    } else {
        tu.diff
            .iter()
            .map(|(k, n, t)| {
                let sign = match k {
                    'm' => '−',
                    'p' => '+',
                    _ => ' ',
                };
                code_line(*k, n, &format!("{sign} {t}"))
            })
            .collect()
    };

    let mut det = div()
        .id("hdet")
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_y_scroll()
        .pt(px(24.))
        .px(px(28.))
        .pb(px(40.))
        .flex()
        .flex_col()
        .gap(px(18.))
        .child(selbar)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(pages::lab(format!(
                    "{} {} {}",
                    if previewing { "Previewing" } else { "Showing" },
                    if is_crew { "goal" } else { "turn" },
                    if is_crew {
                        tu.kind.clone()
                    } else {
                        shown.to_string()
                    }
                )))
                .when(previewing, |d| {
                    d.child(text("Click it to select instead.", 13., MUTE))
                }),
        );
    if let Some(g) = goal {
        det = det.child(goal_detail(g, cx));
    } else {
        det = det
            .child(
                div()
                    .flex_none()
                    .rounded(rd(12.))
                    .bg(c(BG))
                    .border_1()
                    .border_color(c(LINE))
                    .py(px(14.))
                    .overflow_hidden()
                    .font_family(mono())
                    .text_size(cs(13.))
                    .line_height(cs(24.))
                    .children(code),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(pages::lab("What the agent said").mb(px(8.)))
                    .child(match &tu.said {
                        Some(t) => crate::view::prose(t, 15., INK2).into_any_element(),
                        None => text("No message at this turn.", 15., INK2).into_any_element(),
                    }),
            );
    }
    if v.model.demo && !latest {
        det = det.child(
            div()
                .flex()
                .flex_wrap()
                .text_size(ts(14.))
                .text_color(c(MUTE))
                .child(format!(
                    "Rewinding or branching keeps turns {} to {total} as ",
                    sel + 1
                ))
                .child(
                    div()
                        .font_family(mono())
                        .child(format!("{}@{total}", s.title)),
                )
                .child(". Nothing is deleted."),
        );
    }

    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .child(list)
        .child(det)
        .into_any_element()
}

/// `.ln` inside `.code`: a line number and the text.
fn code_line(kind: char, n: &str, t: &str) -> AnyElement {
    let (bg, fg) = match kind {
        'm' => (Some(ca(RED, 0.09)), c(0xEBB3AA)),
        'p' => (Some(ca(GREEN, 0.09)), c(GREEN)),
        _ => (None, c(DIM)),
    };
    div()
        .flex()
        .gap(px(14.))
        .px(px(14.))
        .whitespace_nowrap()
        .when_some(bg, |d, b| d.bg(b))
        .text_color(fg)
        .child(
            div()
                .w(px(24.))
                .flex_none()
                .flex()
                .justify_end()
                .text_color(c(DIM))
                .child(SharedString::from(n.to_string())),
        )
        .child(t.to_string())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_http_opens() {
        assert!(is_local_url("http://localhost:3000/"));
        assert!(is_local_url("http://127.0.0.1:5173/pricing"));
        assert!(is_local_url(&local_url(8080)));
        assert!(is_local_url("http://3000-shop.localhost:1355/"));
        assert!(!is_local_url("http://.localhost:1355/"));
        assert!(!is_local_url("http://evil.com#.localhost:1355/"));
        assert!(!is_local_url("https://localhost:3000/"));
        assert!(!is_local_url("http://localhost/"));
        assert!(!is_local_url("http://localhost:0/"));
        assert!(!is_local_url("http://localhost:70000/"));
        assert!(!is_local_url("http://localhost:3000@evil.com/"));
        assert!(!is_local_url("http://user@localhost:3000/"));
        assert!(!is_local_url("http://evil.com:3000/"));
        assert!(!is_local_url("http://localhost.evil.com:3000/"));
        assert!(!is_local_url("http://localhost:3000//evil.com"));
        assert!(!is_local_url("http://localhost:3000/a b"));
        assert!(!is_local_url("file:///etc/passwd"));
    }

    #[test]
    fn lsof_output_parses() {
        let listen =
            "p101\ncnode\nf23\nn*:3000\nf24\nn[::1]:9229\np202\ncpython3\nf5\nn127.0.0.1:8888\n";
        let p = parse_listen(listen);
        assert_eq!(
            p.iter().map(|p| (p.pid, p.port)).collect::<Vec<_>>(),
            vec![(101, 3000), (101, 9229), (202, 8888)]
        );
        assert_eq!(p[2].command, "python3");
        let cwds = parse_cwds("p101\nfcwd\nn/tmp/wt\np202\nfcwd\nn/Users/x\n");
        assert_eq!(cwds[&101], PathBuf::from("/tmp/wt"));
        assert_eq!(cwds.len(), 2);
    }

    #[test]
    fn demo_terminal_skips_asks() {
        let m = crate::model::Model::demo();
        let s = m.session.unwrap();
        let p = TermPane::fixed(
            &demo_terminal(&s),
            GridSize {
                cols: 200,
                rows: 12,
            },
        );
        let l = p.lines();
        assert_eq!(l[0], "alek@gpu-box:~/fix-auth-redirect$ claude --resume");
        assert!(l[2].starts_with("> Login redirects loop forever"));
        assert_eq!(l[4], "● Read(src/auth/middleware.ts)  184 lines");
        assert_eq!(l[8], "● Bash(pnpm test auth)  14 passed");
        assert_eq!(l[10], ">");
    }

    #[test]
    fn netstat_output_parses() {
        let out = "\r\nAktive Verbindungen\r\n\r\n  Proto  Lokale Adresse  Remoteadresse  Status  PID\r\n  \
                   TCP    0.0.0.0:3000   0.0.0.0:0       ABHÖREN      101\r\n  \
                   TCP    [::]:3000      [::]:0          ABHÖREN      101\r\n  \
                   TCP    127.0.0.1:5173 127.0.0.1:50123 HERGESTELLT  7\r\n  \
                   UDP    0.0.0.0:5353   *:*                          9\r\n";
        assert_eq!(parse_netstat(out), vec![(3000, 101)]);
    }

    #[test]
    fn windows_servers_match_the_shell_or_the_folder() {
        let procs = parse_procs(
            "10\t1\tpwsh.exe\tpwsh -NoLogo\r\n\
             11\t10\tcmd.exe\tcmd /c npm run dev\r\n\
             12\t11\tnode.exe\tnode server.js\r\n\
             20\t1\tnode.exe\t\"node\" \"C:/Code/App/node_modules/vite/bin/vite.js\"\r\n\
             21\t1\tnode.exe\tnode C:\\code\\app2\\server.js\r\n\
             30\t31\ta.exe\t\r\n\
             31\t30\tb.exe\t\r\n",
        );
        let dir = Path::new("C:\\code\\app");
        assert_eq!(procs[&12].name, "node.exe");
        assert!(belongs(12, &procs, dir, Some(10)));
        assert!(!belongs(12, &procs, dir, None));
        assert!(belongs(20, &procs, dir, None));
        assert!(!belongs(21, &procs, dir, Some(10)));
        // Reused ids that point at each other.
        assert!(!belongs(30, &procs, dir, Some(10)));
    }

    #[cfg(windows)]
    #[test]
    fn finds_a_real_listener_below_the_shell() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let dir = Path::new("C:\\mellifer-no-such-folder");
        let mut sc = Scanner::default();
        let found = sc.scan(dir, Some(std::process::id()));
        assert!(found.iter().any(|p| p.port == port), "{found:?}");
        assert!(sc.scan(dir, None).iter().all(|p| p.port != port));
    }

    #[test]
    fn forwarded_ports_are_listed_after_local_ones() {
        let bx: BoxView = serde_json::from_value(json!({
            "name": "hz1", "destination": "root@h", "added_at": 0, "health": "ok",
            "forwards": [{"box": "hz1", "remote_port": 3000, "local_port": 3001, "auto": true}],
        }))
        .unwrap();
        let local = Port {
            port: 5173,
            pid: 4,
            command: "node".into(),
        };
        let v = served(&[local], &[&bx]);
        assert_eq!((v[0].port, v[0].from.as_deref()), (5173, None));
        assert_eq!((v[1].port, v[1].from.as_deref()), (3001, Some("hz1")));
        assert_eq!(v[1].what, "port 3000 on hz1");
    }

    #[test]
    fn only_files_in_the_folder_are_shown() {
        let base = std::env::temp_dir().join(format!("mellifer-tabs-{}", std::process::id()));
        let dir = base.join("wt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "").unwrap();
        std::fs::write(base.join("out.txt"), "").unwrap();
        assert!(turn_file(&dir, "a.txt").is_some());
        assert!(turn_file(&dir, "gone.txt").is_none());
        assert!(turn_file(&dir, "../out.txt").is_none());
        assert!(turn_file(&dir, "").is_none());
        let _ = std::fs::remove_dir_all(&base);
    }
}
