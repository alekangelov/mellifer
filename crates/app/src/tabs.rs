//! The session view's other tabs (docs/prototype.html `#sTabs`): Terminal,
//! Browser and History. Conversation stays in view.rs.
//!
//! - Terminal: a real shell in the run's worktree (term.rs); demo mode
//!   shows the prototype's static lines.
//! - Browser: no webview. Demo draws the prototype's preview natively; live
//!   lists what the worktree serves on localhost and opens it in the user's
//!   own browser.
//! - History: every tool call is a checkpoint (`renderHist`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command as Proc;
use std::time::Duration;

use gpui::{
    AnyElement, App, BoxShadow, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, ParentElement, ScrollEvent, SharedString,
    StatefulInteractiveElement, Styled, Window, div, hsla, point, prelude::FluentBuilder, px,
};
use mellifer_ui::{
    BtnKind, SANS, Tone as PillTone, button_sm, c, ca, color::*, icon, mono, mono_text, pill_tone,
    text,
};

use crate::model::{SessionView, Tone};
use crate::pages::{self, Page};
use crate::term::{self, GridSize, TermPane, Terms};
use crate::view::MainView;

pub const TAB_TERMINAL: usize = 1;
pub const TAB_BROWSER: usize = 2;

/// UI state of the three tabs.
#[derive(Default)]
pub struct TabsState {
    pub terms: Terms,
    term_ticking: bool,
    /// Focus the terminal on the next frame (after switching to its tab).
    pub focus_term: bool,
    /// Selected turn, 1-based; `None` is the latest.
    pub hist_sel: Option<usize>,
    /// Turn under the mouse (previewed).
    pub hist_pv: Option<usize>,
    hist_for: Option<String>,
    pub browser: Browser,
    /// A terminal on a whole box (Boxes › Terminal) shown in the Terminal
    /// tab instead of the session's shell, until another session is picked.
    pub box_term: Option<BoxTerm>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoxTerm {
    pub name: String,
    pub destination: String,
}

/// Boxes › Terminal: open `ssh -t <dest>` in the session's Terminal tab.
pub fn open_box_terminal(
    v: &mut MainView,
    name: &str,
    destination: &str,
    cx: &mut Context<MainView>,
) {
    v.stabs.box_term = Some(BoxTerm {
        name: name.to_string(),
        destination: destination.to_string(),
    });
    // A finished pane for this box starts over.
    let key = format!("box:{name}");
    if v.stabs.terms.get(&key).is_some_and(|p| p.exited()) {
        v.stabs.terms.remove(&key);
    }
    v.stabs.terms.errors.remove(&key);
    v.tab = TAB_TERMINAL;
    v.stabs.focus_term = true;
    v.go(Page::Session, cx);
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub port: u16,
    pub pid: u32,
    pub command: String,
}

/// Session key used for the terminal pane.
fn pane_key(v: &MainView, s: &SessionView) -> String {
    if let Some(b) = &v.stabs.box_term {
        return format!("box:{}", b.name);
    }
    if v.model.demo {
        format!("demo:{}", s.title)
    } else {
        v.model.selected.clone().unwrap_or_default()
    }
}

/// Called at the start of every frame: start the shell, timers and scans
/// the visible tab needs.
pub fn prepare(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    if v.page != Page::Session {
        return;
    }
    if v.stabs.hist_for != v.model.selected {
        if v.stabs.hist_for.is_some() {
            v.stabs.box_term = None;
        }
        v.stabs.hist_for = v.model.selected.clone();
        v.stabs.hist_sel = None;
        v.stabs.hist_pv = None;
        v.stabs.browser.ports.clear();
        v.stabs.browser.sel = 0;
        v.stabs.browser.scanned = false;
        v.stabs.browser.log.clear();
    }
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
            if v.stabs.terms.get(&key).is_none() && !v.stabs.terms.errors.contains_key(&key) {
                let size = GridSize {
                    cols: 100,
                    rows: 30,
                };
                let pane = if let Some(b) = &v.stabs.box_term {
                    TermPane::ssh(&b.destination, None, size)
                } else if v.model.demo {
                    Ok(TermPane::fixed(
                        &demo_terminal(&s),
                        GridSize {
                            cols: 240,
                            rows: 60,
                        },
                    ))
                } else if let Some(r) = &s.remote {
                    // A run on a box: a shell in its worktree there.
                    TermPane::ssh(&r.destination, r.dir.as_deref(), size)
                } else {
                    match &s.cwd {
                        Some(d) => TermPane::shell(d, s.repo.as_deref(), size),
                        None => Err(anyhow::anyhow!("This session has no folder to open.")),
                    }
                };
                match pane {
                    Ok(mut p) => {
                        p.focus = Some(cx.focus_handle());
                        v.stabs.terms.insert(key.clone(), p);
                        v.stabs.focus_term = true;
                    }
                    Err(e) => {
                        v.stabs.terms.errors.insert(key.clone(), e.to_string());
                    }
                }
            }
            if v.stabs.focus_term {
                v.stabs.focus_term = false;
                if let Some(h) = v.stabs.terms.get(&key).and_then(|p| p.focus.clone()) {
                    window.focus(&h, cx);
                }
            }
            ensure_term_ticker(v, cx);
        }
        TAB_BROWSER if !v.model.demo => ensure_port_scan(v, cx),
        _ => {}
    }
}

/// Repaint while the terminal tab is open and its shell writes.
fn ensure_term_ticker(v: &mut MainView, cx: &mut Context<MainView>) {
    if v.stabs.term_ticking {
        return;
    }
    v.stabs.term_ticking = true;
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
            let go = this.update(cx, |this, cx| {
                if this.page != Page::Session || this.tab != TAB_TERMINAL {
                    this.stabs.term_ticking = false;
                    return false;
                }
                if this.stabs.terms.take_dirty() {
                    cx.notify();
                }
                true
            });
            if !matches!(go, Ok(true)) {
                break;
            }
        }
    })
    .detach();
}

/// Rescan the worktree's listening ports every few seconds while the
/// Browser tab is open (live mode).
fn ensure_port_scan(v: &mut MainView, cx: &mut Context<MainView>) {
    if v.stabs.browser.scanning {
        return;
    }
    v.stabs.browser.scanning = true;
    cx.spawn(async move |this, cx| {
        loop {
            let dir = this.update(cx, |this, _| {
                if this.page != Page::Session || this.tab != TAB_BROWSER {
                    this.stabs.browser.scanning = false;
                    return None;
                }
                Some(this.model.session.as_ref().and_then(|s| s.cwd.clone()))
            });
            let Ok(Some(dir)) = dir else { break };
            let ports = match dir {
                Some(d) => {
                    cx.background_executor()
                        .spawn(async move { scan_ports(&d) })
                        .await
                }
                None => Vec::new(),
            };
            let alive = this.update(cx, |this, cx| {
                let b = &mut this.stabs.browser;
                if b.ports != ports || !b.scanned {
                    b.ports = ports;
                    b.scanned = true;
                    if b.sel >= b.ports.len() {
                        b.sel = 0;
                    }
                    cx.notify();
                }
            });
            if alive.is_err() {
                break;
            }
            cx.background_executor()
                .timer(Duration::from_millis(2500))
                .await;
        }
    })
    .detach();
}

/// The body under the tab bar for tabs other than Conversation.
pub fn body(v: &MainView, s: &SessionView, cx: &mut Context<MainView>) -> AnyElement {
    match v.tab {
        TAB_TERMINAL => terminal(v, s, cx),
        TAB_BROWSER if v.model.demo => browser_demo(v, s, cx),
        TAB_BROWSER => browser_live(v, s, cx),
        _ => history(v, s, cx),
    }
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

fn terminal(v: &MainView, s: &SessionView, cx: &mut Context<MainView>) -> AnyElement {
    let key = pane_key(v, s);
    let Some(pane) = v.stabs.terms.get(&key) else {
        let why = v
            .stabs
            .terms
            .errors
            .get(&key)
            .cloned()
            .unwrap_or_else(|| "Starting your shell…".into());
        return div()
            .flex_1()
            .bg(c(term::BG))
            .px(px(term::PAD_X))
            .py(px(term::PAD_Y))
            .child(mono_text(why, 14., DIM))
            .into_any_element();
    };
    let exited = pane.is_live() && pane.exited();
    let k1 = key.clone();
    let k2 = key.clone();
    let k3 = key.clone();
    let mut d = div()
        .id("term")
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .bg(c(term::BG))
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
            if p.key(&ev.keystroke, cx) {
                cx.stop_propagation();
                cx.notify();
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                if let Some(h) = this.stabs.terms.get(&k2).and_then(|p| p.focus.clone()) {
                    window.focus(&h, cx);
                }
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
    d.child(pane.element())
        .when(exited, |d| {
            d.child(
                div()
                    .flex_none()
                    .px(px(term::PAD_X))
                    .py(px(10.))
                    .border_t_1()
                    .border_color(c(LINE))
                    .child(mono_text(
                        "The shell exited. Press Enter to start a new one.",
                        13.,
                        DIM,
                    )),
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
        .rounded(px(8.))
        .border_1()
        .border_color(c(if on { INK } else { LINE2 }))
        .bg(c(if on { INK } else { RAI }))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .child(icon(name, 15., if on { 0x121211 } else { MUTE }))
}

/// `.burl`: the address bar.
fn burl(children: Vec<AnyElement>) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(32.))
        .rounded(px(8.))
        .bg(c(0x151514))
        .border_1()
        .border_color(c(LINE2))
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .overflow_hidden()
        .font_family(mono())
        .text_size(px(13.))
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
        .text_size(px(12.5))
        .line_height(px(21.25))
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
        .bg(c(term::BG))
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
                .text_size(px(11.5))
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
    const DARK: u32 = 0x1B1B19;
    const SOFT: u32 = 0x5D5D57;
    const RULE: u32 = 0xE6E5DF;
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
        .text_size(px(13.5))
        .when(design, |d| d.border_1().border_color(ca(0x5B8DEF, 0.6)))
        .child(
            div()
                .font_weight(FontWeight::BOLD)
                .text_size(px(16.))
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
                .rounded(px(8.))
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
                .text_size(px(30.))
                .line_height(px(36.))
                .font_weight(FontWeight::BOLD)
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
            .rounded(px(12.))
            .p(px(16.))
            .bg(c(WHITE))
            .flex()
            .flex_col()
            .child(
                div()
                    .text_size(px(15.))
                    .font_weight(FontWeight::BOLD)
                    .child(name),
            )
            .child(
                div()
                    .my(px(6.))
                    .text_size(px(26.))
                    .line_height(px(32.))
                    .font_weight(FontWeight::BOLD)
                    .child(price),
            )
            .child(div().text_size(px(13.)).text_color(c(0x6A6A64)).child(note))
            .child(
                div()
                    .mt(px(10.))
                    .rounded(px(8.))
                    .p(px(8.))
                    .flex()
                    .justify_center()
                    .font_weight(FontWeight::MEDIUM)
                    .bg(c(if hl { DARK } else { 0xF0EFEA }))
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
            .rounded(px(8.))
            .px(px(10.))
            .py(px(8.))
            .text_size(px(13.))
            .text_color(c(0x8A8A84))
            .child(t)
    };
    let login = div()
        .w(px(300.))
        .mx_auto()
        .mb(px(34.))
        .border_1()
        .border_color(c(RULE))
        .rounded(px(12.))
        .p(px(18.))
        .bg(c(WHITE))
        .flex()
        .flex_col()
        .child(div().font_weight(FontWeight::BOLD).child("Sign in"))
        .child(inp("Email"))
        .child(inp("Password"))
        .child(
            div()
                .mt(px(12.))
                .rounded(px(8.))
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
        .rounded(px(radius))
        .when(border > 0., |d| {
            d.border(px(border)).border_color(c(HI)).min_h(px(640.))
        })
        .bg(c(0xFAFAF7))
        .overflow_hidden()
        .shadow(vec![BoxShadow {
            color: hsla(0., 0., 0., 0.4),
            offset: point(px(0.), px(20.)),
            blur_radius: px(60.),
            spread_radius: px(0.),
            inset: false,
        }])
        .font_family(SANS)
        .text_size(px(14.))
        .line_height(px(21.))
        .text_color(c(DARK))
        .flex()
        .flex_col()
        .child(nav)
        .child(hero)
        .child(plans)
        .child(login)
}

fn browser_live(v: &MainView, s: &SessionView, cx: &mut Context<MainView>) -> AnyElement {
    let b = &v.stabs.browser;
    let cur = b.ports.get(b.sel).cloned();
    let url = cur.as_ref().map(|p| local_url(p.port));
    let tool = btool(vec![
        bicon("back", false).into_any_element(),
        bicon("reload", false)
            .id("brre")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.stabs.browser.scanned = false;
                cx.notify();
            }))
            .into_any_element(),
        burl(vec![
            div()
                .text_color(c(if cur.is_some() { SAGE } else { DIM }))
                .child("●")
                .into_any_element(),
            match &cur {
                Some(p) => div()
                    .child(format!("localhost:{}", p.port))
                    .into_any_element(),
                None => div()
                    .text_color(c(DIM))
                    .child("Nothing is being served yet")
                    .into_any_element(),
            },
            div()
                .ml_auto()
                .text_color(c(DIM))
                .text_size(px(11.5))
                .child(format!("on {}", s.host))
                .into_any_element(),
        ])
        .into_any_element(),
        button_sm(if url.is_some() {
            BtnKind::Primary
        } else {
            BtnKind::Default
        })
        .id("bropen")
        .when(url.is_some(), |d| d.cursor_pointer())
        .child("Open in your browser")
        .when_some(url, |d, u| {
            d.on_click(move |_: &ClickEvent, _, cx: &mut App| open_local_url(&u, cx))
        })
        .into_any_element(),
    ]);

    let mut list = div().w_full().max_w(px(720.)).flex().flex_col().gap(px(8.));
    if b.ports.is_empty() {
        list = list.child(
            div()
                .pt(px(80.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .child(text(
                    if b.scanned {
                        "Nothing in this worktree is listening on a port."
                    } else {
                        "Looking for dev servers…"
                    },
                    15.,
                    INK2,
                ))
                .child(text(
                    "Start a dev server in the Terminal tab and it shows up here.",
                    13.5,
                    DIM,
                )),
        );
    }
    for (ix, p) in b.ports.iter().enumerate() {
        let on = ix == b.sel;
        let u = local_url(p.port);
        list = list.child(
            div()
                .id(("port", ix))
                .h(px(48.))
                .flex_none()
                .px(px(14.))
                .rounded(px(10.))
                .border_1()
                .border_color(c(if on { LINE2 } else { LINE }))
                .bg(c(if on { RAI } else { 0x151514 }))
                .flex()
                .items_center()
                .gap(px(12.))
                .cursor_pointer()
                .child(div().size(px(7.)).rounded_full().bg(c(SAGE)).flex_none())
                .child(mono_text(format!("localhost:{}", p.port), 13.5, INK).flex_none())
                .child(
                    text(p.command.clone(), 13.5, MUTE)
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis(),
                )
                .child(
                    mono_text(format!("pid {}", p.pid), 12., DIM)
                        .ml_auto()
                        .flex_none(),
                )
                .child(
                    button_sm(BtnKind::Ghost)
                        .id(("portopen", ix))
                        .cursor_pointer()
                        .child("Open")
                        .on_click(move |_: &ClickEvent, _, cx: &mut App| open_local_url(&u, cx)),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.stabs.browser.sel = ix;
                    cx.notify();
                })),
        );
    }

    brw()
        .child(tool)
        .child(bstage(list))
        .child(blog(vec![
            div()
                .child(
                    "Pages open in your own browser. Mellifer lists what this worktree serves \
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
    if host != "localhost" && host != "127.0.0.1" {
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

/// TCP ports in LISTEN state whose process runs in `dir` (its cwd is `dir`
/// or below), from `lsof`.
pub fn scan_ports(dir: &Path) -> Vec<Port> {
    let lsof = |args: &[&str]| -> String {
        Proc::new("/usr/sbin/lsof")
            .args(args)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    };
    let listening = parse_listen(&lsof(&["-nP", "-iTCP", "-sTCP:LISTEN", "-Fpcn"]));
    if listening.is_empty() {
        return Vec::new();
    }
    let mut pids: Vec<String> = listening.iter().map(|p| p.pid.to_string()).collect();
    pids.sort();
    pids.dedup();
    let cwds = parse_cwds(&lsof(&["-a", "-d", "cwd", "-Fn", "-p", &pids.join(",")]));
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut out: Vec<Port> = listening
        .into_iter()
        .filter(|p| cwds.get(&p.pid).is_some_and(|c| c.starts_with(&dir)))
        .collect();
    out.sort_by_key(|p| p.port);
    out.dedup_by_key(|p| p.port);
    out
}

/// Parse `lsof -F pcn` output for listening sockets.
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

fn history(v: &MainView, s: &SessionView, cx: &mut Context<MainView>) -> AnyElement {
    let t = &s.turns;
    let total = t.len();
    if total == 0 {
        return div()
            .flex_1()
            .flex()
            .justify_center()
            .pt(px(120.))
            .child(text(
                "No checkpoints yet. Every tool call the agent makes becomes one.",
                14.5,
                DIM,
            ))
            .into_any_element();
    }
    let sel = v.stabs.hist_sel.unwrap_or(total).clamp(1, total);
    let pv = v.stabs.hist_pv.filter(|n| (1..=total).contains(n));

    // ---- the list (`.turns`), newest first
    let mut list = div()
        .id("hturns")
        .w(px(470.))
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
                "Every turn is a checkpoint. Click one to select it.",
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
                .rounded(px(9.))
                .flex()
                .items_center()
                .gap(px(12.))
                .cursor_pointer()
                .font_family(mono())
                .text_size(px(13.5))
                .text_color(c(if is_sel { INK } else { INK2 }))
                .when(is_sel, |d| d.bg(c(HI)))
                .when(is_pv, |d| d.bg(c(0x181817)))
                .when(n > sel, |d| d.opacity(0.38))
                .when(is_sel, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(-12.))
                            .top(px(9.))
                            .w(px(3.))
                            .h(px(22.))
                            .rounded_r(px(3.))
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
                        .text_size(px(12.5))
                        .text_color(c(meta_col))
                        .child(turn.meta.clone()),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.stabs.hist_sel = Some(n);
                    cx.notify();
                }))
                .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                    if *h {
                        this.stabs.hist_pv = Some(n);
                    } else if this.stabs.hist_pv == Some(n) {
                        this.stabs.hist_pv = None;
                    }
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

    let selbar = div()
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(16.))
        .py(px(12.))
        .rounded(px(12.))
        .bg(c(RAI))
        .border_1()
        .border_color(c(LINE2))
        .child(pill_tone("Selected", PillTone::Sage).flex_none())
        .child(
            text(
                format!("Turn {sel} of {total} · {} {}", st.kind, st.target),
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
            if latest {
                d.child(
                    text(
                        "This is the latest turn. Select an earlier one to rewind or branch.",
                        13.5,
                        MUTE,
                    )
                    .ml_auto()
                    .flex_none(),
                )
            } else if v.model.demo {
                d.child(
                    div()
                        .ml_auto()
                        .flex()
                        .flex_none()
                        .gap(px(8.))
                        .child(button_sm(BtnKind::Default).child(format!("Rewind to turn {sel}…")))
                        .child(button_sm(BtnKind::Primary).child("Try alternatives from here…")),
                )
            } else {
                d.child(
                    text(
                        "Rewinding and branching are not in this build yet.",
                        13.5,
                        MUTE,
                    )
                    .ml_auto()
                    .flex_none(),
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
                    "{} turn {shown}",
                    if previewing { "Previewing" } else { "Showing" }
                )))
                .when(previewing, |d| {
                    d.child(text("Click it to select instead.", 13., MUTE))
                }),
        )
        .child(
            div()
                .flex_none()
                .rounded(px(12.))
                .bg(c(term::BG))
                .border_1()
                .border_color(c(LINE))
                .py(px(14.))
                .overflow_hidden()
                .font_family(mono())
                .text_size(px(13.))
                .line_height(px(24.))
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
    if !latest {
        det = det.child(
            div()
                .flex()
                .flex_wrap()
                .text_size(px(14.))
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
        'p' => (Some(ca(SAGE, 0.09)), c(SAGE)),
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
                .text_color(c(0x6A6A65))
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
}
