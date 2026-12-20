//! Every view of the app besides the session view, one module each, plus
//! the parts they share. Geometry and data come from docs/prototype.html;
//! the reference captures are docs/screenshots/prototype-<page>.png.
//!
//! A page module exposes:
//! - `pub struct State` (`Default`), kept in `MainView::pages`;
//! - `pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement`,
//!   which draws everything inside the main card (below the view bar for the
//!   agent views Project, Goal and Swarm).
//!
//! With `--demo` (`v.model.demo`) a page shows the prototype's data. Live,
//! it shows what `v.model.status` (the daemon's `status`) has, or an honest
//! empty state for things Mellifer doesn't do yet.

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use mellifer_ui::{c, color::*, icon, text};

use crate::view::MainView;

pub mod access;
pub mod audit;
pub mod boxes;
pub mod goal;
pub mod project;
pub mod review;
pub mod settings;
pub mod ship;
pub mod swarm;
pub mod tasks;
pub mod team;
pub mod usage;

/// Which view fills the main card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Page {
    #[default]
    Session,
    Project,
    Goal,
    Swarm,
    Tasks,
    Review,
    Ship,
    Boxes,
    Team,
    Usage,
    Access,
    Audit,
    Settings,
}

impl Page {
    /// The agent views share the sessions rail icon and the view bar.
    pub fn is_agent_view(self) -> bool {
        matches!(
            self,
            Page::Session | Page::Project | Page::Goal | Page::Swarm
        )
    }

    /// Rail icons, top to bottom, and the page each one opens.
    pub const RAIL: [(&'static str, Page); 9] = [
        ("sessions", Page::Session),
        ("inbox", Page::Tasks),
        ("review", Page::Review),
        ("ship", Page::Ship),
        ("boxes", Page::Boxes),
        ("team", Page::Team),
        ("usage", Page::Usage),
        ("access", Page::Access),
        ("audit", Page::Audit),
    ];

    /// The four agent views in the view bar's segmented control.
    pub const AGENT_VIEWS: [(&'static str, Page); 4] = [
        ("Session", Page::Session),
        ("Project", Page::Project),
        ("Goal", Page::Goal),
        ("Swarm", Page::Swarm),
    ];

    /// The `G <key>` shortcut target.
    pub fn from_go_key(k: &str) -> Option<Page> {
        Some(match k {
            "c" => Page::Session,
            "p" => Page::Project,
            "o" => Page::Goal,
            "w" => Page::Swarm,
            "i" => Page::Tasks,
            "r" => Page::Review,
            "s" => Page::Ship,
            "b" => Page::Boxes,
            "t" => Page::Team,
            "u" => Page::Usage,
            "a" => Page::Access,
            "l" => Page::Audit,
            "," => Page::Settings,
            _ => return None,
        })
    }

    /// A page by its lower-case name ("review", "usage", …).
    pub fn from_name(n: &str) -> Option<Page> {
        let all = [
            Page::Session,
            Page::Project,
            Page::Goal,
            Page::Swarm,
            Page::Tasks,
            Page::Review,
            Page::Ship,
            Page::Boxes,
            Page::Team,
            Page::Usage,
            Page::Access,
            Page::Audit,
            Page::Settings,
        ];
        all.into_iter()
            .find(|p| format!("{p:?}").eq_ignore_ascii_case(n))
    }
}

/// Per-page UI state, one field per page module.
#[derive(Default)]
pub struct States {
    pub project: project::State,
    pub goal: goal::State,
    pub swarm: swarm::State,
    pub tasks: tasks::State,
    pub review: review::State,
    pub ship: ship::State,
    pub boxes: boxes::State,
    pub team: team::State,
    pub usage: usage::State,
    pub access: access::State,
    pub audit: audit::State,
    pub settings: settings::State,
}

/// Draw `page` (anything but Session) into the main card.
pub fn render(page: Page, v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    match page {
        Page::Session => div().into_any_element(),
        Page::Project => project::render(v, cx),
        Page::Goal => goal::render(v, cx),
        Page::Swarm => swarm::render(v, cx),
        Page::Tasks => tasks::render(v, cx),
        Page::Review => review::render(v, cx),
        Page::Ship => ship::render(v, cx),
        Page::Boxes => boxes::render(v, cx),
        Page::Team => team::render(v, cx),
        Page::Usage => usage::render(v, cx),
        Page::Access => access::render(v, cx),
        Page::Audit => audit::render(v, cx),
        Page::Settings => settings::render(v, cx),
    }
}

/// The view bar's left text for an agent view (`.vbar #vctx`).
pub fn crumb(page: Page, v: &MainView) -> SharedString {
    match page {
        Page::Project => project::crumb(v),
        Page::Goal => goal::crumb(v),
        Page::Swarm => swarm::crumb(v),
        _ => SharedString::default(),
    }
}

// ------------------------------------------------------------ shared parts

/// Empty space that moves the window (the app draws its own title bar).
/// Double-click zooms, like a native title bar.
pub fn drag_space() -> Div {
    div().flex_1().h_full().min_w(px(8.)).on_mouse_down(
        MouseButton::Left,
        |e, window: &mut Window, _| {
            if e.click_count >= 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        },
    )
}

/// `.top`: 64px header with an `h1`, a muted subtitle and right-hand
/// controls. The space between them drags the window.
pub fn top(
    title: impl Into<SharedString>,
    sub: Option<SharedString>,
    right: impl IntoElement,
) -> Div {
    div()
        .h(px(64.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(14.))
        .px(px(24.))
        .border_b_1()
        .border_color(c(LINE))
        .child(h1(title))
        .when_some(sub, |d, s| d.child(text(s, 14., MUTE).whitespace_nowrap()))
        .child(drag_space())
        .child(div().flex().items_center().gap(px(8.)).child(right))
}

/// `.top h1`: 20px semibold.
pub fn h1(t: impl Into<SharedString>) -> Div {
    text(t, 20., INK)
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
}

/// `.lab`: 13px muted medium label.
pub fn lab(t: impl Into<SharedString>) -> Div {
    text(t, 13., MUTE).font_weight(FontWeight::MEDIUM)
}

/// `.rank`: the scrolling page body (padding 26/30/40, gap 18).
pub fn rank(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .pt(px(26.))
        .px(px(30.))
        .pb(px(40.))
        .flex()
        .flex_col()
        .gap(px(18.))
}

/// `.sbody`: a row filling the rest of the card.
pub fn sbody() -> Div {
    div().flex_1().min_h_0().flex()
}

/// `.ctx`: right-hand aside, `width` wide, padding 24/22, gap 22.
pub fn ctx(id: &'static str, width: f32) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(width))
        .flex_none()
        .h_full()
        .border_l_1()
        .border_color(c(LINE))
        .overflow_y_scroll()
        .py(px(24.))
        .px(px(22.))
        .flex()
        .flex_col()
        .gap(px(22.))
}

/// `.kpi`: raised tile with a label, a big number and an optional line.
pub fn kpi(k: impl Into<SharedString>, v: impl Into<SharedString>, s: Option<SharedString>) -> Div {
    div()
        .flex_1()
        .flex_basis(px(0.))
        .min_w_0()
        .bg(c(RAI))
        .rounded(px(14.))
        .border_1()
        .border_color(gpui::transparent_black())
        .py(px(16.))
        .px(px(18.))
        .flex()
        .flex_col()
        .child(text(k, 13.5, MUTE))
        .child(
            text(v, 28., INK)
                .mt(px(4.))
                .font_weight(FontWeight::SEMIBOLD),
        )
        .when_some(s, |d, s| d.child(text(s, 13., MUTE).mt(px(2.))))
}

/// `.kpis`: a row of equal tiles, gap 12.
pub fn kpis(tiles: Vec<Div>) -> Div {
    div().flex().gap(px(12.)).children(tiles)
}

/// `.seg` with plain labels; `on` is highlighted. Clicking item `i` calls
/// `pick(view, i)`.
pub fn seg(
    id: &'static str,
    items: &[&'static str],
    on: usize,
    h: f32,
    cx: &mut Context<MainView>,
    pick: fn(&mut MainView, usize),
) -> Div {
    let mut s = div()
        .flex()
        .items_center()
        .gap(px(2.))
        .p(px(3.))
        .rounded(px(9.))
        .bg(c(SEG))
        .border_1()
        .border_color(c(LINE2));
    for (ix, label) in items.iter().enumerate() {
        let is_on = ix == on;
        s = s.child(
            div()
                .id((id, ix))
                .h(px(h))
                .px(px(12.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .cursor_pointer()
                .when(is_on, |d| d.bg(c(HI)))
                .child(
                    text(*label, 14., if is_on { INK } else { MUTE })
                        .font_weight(FontWeight::MEDIUM),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    pick(this, ix);
                    cx.notify();
                })),
        );
    }
    s
}

/// `.tog`: 38×22 switch.
pub fn toggle(on: bool) -> Div {
    div()
        .w(px(38.))
        .h(px(22.))
        .flex_none()
        .rounded_full()
        .p(px(3.))
        .flex()
        .items_center()
        .bg(c(if on { INK } else { LINE2 }))
        .when(on, |d| d.justify_end())
        .child(
            div()
                .size(px(16.))
                .rounded_full()
                .bg(c(if on { 0x121211 } else { DIM })),
        )
}

/// A closed `<select>`: bordered box with the value and a chevron.
pub fn select_box(value: impl Into<SharedString>, w: f32) -> Div {
    div()
        .w(px(w))
        .h(px(36.))
        .flex_none()
        .px(px(12.))
        .rounded(px(8.))
        .border_1()
        .border_color(c(LINE2))
        .bg(c(SEG))
        .flex()
        .items_center()
        .child(text(value, 14., INK).flex_1().whitespace_nowrap())
        .child(icon("chevron-down", 12., INK2))
}

/// A centred message for a page with nothing to show yet.
pub fn empty(title: impl Into<SharedString>, body: impl Into<SharedString>) -> Div {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .child(text(title, 17., INK).font_weight(FontWeight::SEMIBOLD))
        .child(
            text(body, 14., MUTE)
                .max_w(px(460.))
                .text_center()
                .line_height(px(22.)),
        )
}

/// `$1.23`
pub fn usd(v: f64) -> String {
    format!("${v:.2}")
}

/// Local "HH:MM" for a unix timestamp.
pub fn hhmm(ts: i64) -> String {
    jiff::Timestamp::from_second(ts)
        .map(|t| {
            t.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

/// True for a plain `https://host/...` link: no other scheme, no spaces or
/// control characters, no credentials. PR URLs come from `gh` output, and
/// the OS opener would also launch `file:` and custom-scheme handlers.
pub fn is_web_url(u: &str) -> bool {
    let Some(rest) = u.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty() && !host.contains('@') && u.chars().all(|c| c.is_ascii_graphic())
}

/// Open `u` in the browser if it passes [`is_web_url`]; ignore it otherwise.
pub fn open_web_url(u: &str, cx: &mut gpui::App) {
    if is_web_url(u) {
        cx.open_url(u);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_https_links_open() {
        assert!(is_web_url("https://github.com/acme/api/pull/12"));
        assert!(!is_web_url("http://github.com/acme/api/pull/12"));
        assert!(!is_web_url("file:///etc/passwd"));
        assert!(!is_web_url("vscode://x"));
        assert!(!is_web_url("https://user:pw@evil.example/x"));
        assert!(!is_web_url("https://github.com/a b"));
        assert!(!is_web_url("https:///x"));
    }
}
