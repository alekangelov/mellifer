//! The settings page. Reference: docs/screenshots/prototype-settings.png.
//!
//! Settings replaces the rail and the sidebar: it fills the whole card with
//! its own nav (as wide as both) and the chosen section. Sections follow the
//! prototype's `renderSettings` / `secHTML`. In the demo its controls only
//! change local state. Live, a section shows only what this Mellifer really
//! has: crew settings go through `crew.update`, the app's own two settings
//! are saved in `~/.mellifer/app-settings.json`, and sections with nothing
//! behind them (see [`visible`]) are left out.

pub mod agents;
mod rows;
mod themes;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Div, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};
use mellifer_core::{Agent, Crew, RunMode, SessionKind};
use mellifer_protocol::{BoxHealth, CrewInfo, StatusResult, method};
use mellifer_ui::{
    BtnKind, Tone, avatar, button_sm, c, color::*, icon, kbd, mono, mono_text, pill_tone, px, raw,
    rd, tag, text, theme, ts,
};

use serde_json::{Value, json};

use super::{Page, drag_space, say, seg, toggle};
use crate::live::Command;
use crate::model::Reply;
use crate::prefs::{self, Group};
use crate::view::MainView;
use crate::{looks, toast};

pub use themes::Inputs as ThemeInputs;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sec {
    #[default]
    General,
    Looks,
    Terminal,
    Layout,
    Chats,
    Agents,
    Policies,
    Notif,
    Boxes,
    Reach,
    Phone,
    Integ,
    Cli,
    Team,
    Plugins,
    Keys,
    Start,
}

#[derive(Default)]
pub struct State {
    sec: Sec,
    /// Theme seg: 0 Dark, 1 Light, 2 System.
    theme: usize,
    /// Default agent seg on Agents & models.
    agent: usize,
    /// Toggles switched away from their default.
    flips: HashSet<&'static str>,
    /// "View policy.yaml" is open.
    yaml: bool,
    /// General › Open on launch, an index into `LAUNCH`.
    launch: usize,
    /// The other `<select>`s (`SET[k]`), by key, when changed from their
    /// default.
    sel: HashMap<&'static str, usize>,
    /// Agents installed from "Install on …" (demo).
    installed: HashSet<&'static str>,
    /// Automations added with "New automation" (demo).
    new_autos: usize,
    /// Plugins installed or removed (demo), by name.
    plug_flips: HashSet<&'static str>,
    /// Agents & models (live): the crew whose settings are open.
    crew: Option<String>,
    /// The crews `crew.list` was last asked about, so it is asked again when
    /// one is added.
    listed: RefCell<Option<Vec<String>>>,
    /// When a section that shows `crew.list` was last drawn: coming back to
    /// it asks again.
    drawn: Cell<Option<Instant>>,
    /// The theme being made.
    theme_edit: Option<themes::Edit>,
    /// Picked from a list and not yet set, see [`settle`].
    picked: Option<(&'static prefs::Def, String)>,
    /// Tool calls opened again although they start folded: the chat and the
    /// first one's place in it.
    pub(crate) unfolded: HashSet<(String, usize)>,
    /// How wide the sidebar is while its edge is dragged.
    pub(crate) edge: Option<f32>,
}

const MODELS_CLAUDE: [&str; 3] = ["Claude Opus", "Claude Sonnet", "Claude Haiku"];
const MODELS_CODEX: [&str; 1] = ["Codex"];
const EFFORT: [&str; 5] = [
    "Minimal · 0.4× cost",
    "Low · 0.7× cost",
    "Medium · 1× cost",
    "High · 1.6× cost",
    "Max · 2.5× cost",
];
const LOOP_N: [&str; 3] = ["after 2 repeats", "after 3 repeats", "after 5 repeats"];
const N_WAIT: [&str; 3] = ["Notify right away", "After 1 minute", "After 5 minutes"];
const IDLE: [&str; 4] = ["15 minutes", "30 minutes", "1 hour", "Never"];
const CLI_W: [&str; 3] = ["2", "4", "8"];

/// Policy rules (demo): (title, detail, toggle key).
const RULES: [(&str, &str, &str); 5] = [
    (
        "stripe-test on api-server",
        "POST /v1/checkout/* · approve once each time",
        "rule0",
    ),
    (
        "aws-prod everywhere",
        "Needs two people to approve",
        "rule1",
    ),
    (
        "Network allowlist",
        "registry.npmjs.org, github.com/acme/*",
        "rule2",
    ),
    ("infra/prod/**", "Agents can never write here", "rule3"),
    (
        "Project budgets",
        "Pause agents at 100% of the monthly cap",
        "rule4",
    ),
];

/// Automations (demo): (name, when, where, bot, next run, toggle key).
const AUTOS: [(&str, &str, &str, &str, &str, &str); 4] = [
    (
        "Bump dependencies",
        "Every night at 02:00",
        "api-server, web",
        "deps-bot",
        "in 3 h",
        "auto0",
    ),
    (
        "Triage new issues",
        "Weekdays at 09:00",
        "all projects",
        "platform-lead",
        "Mon 09:00",
        "auto1",
    ),
    (
        "Sweep flaky tests",
        "When CI flags a flaky test",
        "api-server",
        "flaky-bot",
        "on trigger",
        "auto2",
    ),
    (
        "Refresh eval baselines",
        "Sundays at 04:00",
        "ml-evals",
        "eval-bot",
        "paused",
        "auto3",
    ),
];

const LAUNCH: [&str; 4] = [
    "Next session that needs you",
    "Last session",
    "Goals",
    "Project board",
];

/// Is `sec` in the nav? Live, sections that would only hold controls this
/// build has nothing behind are left out.
fn visible(sec: Sec, demo: bool) -> bool {
    match sec {
        // The demo shows the prototype's sections.
        Sec::Looks | Sec::Terminal | Sec::Layout | Sec::Chats | Sec::Reach | Sec::Phone => !demo,
        Sec::Notif | Sec::Team | Sec::Plugins => demo,
        _ => true,
    }
}

/// [`keywords`] for the live sections, which hold other rows.
fn keywords_live(sec: Sec) -> &'static str {
    match sec {
        Sec::General => {
            "settings file json edit text background service log data folder version updates go back"
        }
        Sec::Looks => "looks appearance import export make your own theme",
        Sec::Terminal => "terminal import colours",
        Sec::Layout => "layout",
        Sec::Chats => "chats behaviour",
        Sec::Agents => {
            "default agent model budget test command proof check-in runs at once claude codex crews add your own sign in install version gemini copilot opencode goose"
        }
        Sec::Policies => "policy policies rules sandbox budgets",
        Sec::Boxes => "boxes ssh rent connect where workers run runs at once overflow",
        Sec::Reach => {
            "away reach me notifications notify phone telegram bot ntfy push quiet hours message"
        }
        Sec::Phone => "phone mobile qr code pair tailscale remote",
        Sec::Integ => "integrations github pull requests",
        Sec::Cli => "cli command line terminal crew plugin",
        Sec::Keys => "keyboard shortcuts keys",
        Sec::Start => "getting started",
        Sec::Notif | Sec::Team | Sec::Plugins => "",
    }
}

/// Words from each section's rows, so the nav search finds a section by
/// what's in it as well as by its name.
fn keywords(sec: Sec) -> &'static str {
    match sec {
        Sec::General => {
            "workspace name theme accent colour color background highlight dark light system open on launch show agent thinking reduce motion animation"
        }
        Sec::Agents => {
            "default agent model effort budget per session stop loops checkpoint every tool call swarm size provider keys claude codex gemini opencode crews"
        }
        Sec::Policies => "policy policies rules policy.yaml approve secrets paths",
        Sec::Notif => {
            "notifications desktop phone slack email wait before notifying quiet hours morning digest when an agent finishes"
        }
        Sec::Boxes => {
            "boxes max agents at once pause idle agents warm environment snapshots worker runs"
        }
        Sec::Reach | Sec::Phone => "",
        Sec::Integ => "integrations github linear slack sentry",
        Sec::Cli => {
            "cli command line agents can use the cli workers schedule automations computer use crew plugin"
        }
        Sec::Team => "team billing members seats invite single sign-on sso audit log",
        Sec::Plugins => "plugins themes panels editors languages",
        Sec::Keys => "keyboard shortcuts keys",
        Sec::Start => "getting started",
        Sec::Looks | Sec::Terminal | Sec::Layout | Sec::Chats => "",
    }
}

/// The settings of `prefs.rs` a section shows.
fn group(sec: Sec) -> Option<Group> {
    Some(match sec {
        Sec::General => Group::General,
        Sec::Looks => Group::Looks,
        Sec::Terminal => Group::Terminal,
        Sec::Layout => Group::Layout,
        Sec::Chats => Group::Chats,
        _ => return None,
    })
}

/// Does section `sec` match the nav search `q` (lower case, trimmed)?
fn matches(sec: Sec, q: &str, demo: bool) -> bool {
    let words = if demo {
        keywords(sec)
    } else {
        keywords_live(sec)
    };
    visible(sec, demo)
        && (q.is_empty()
            || label(sec, demo).to_lowercase().contains(q)
            || words.contains(q)
            || (!demo && rows::found(q).iter().any(|d| Some(d.group) == group(sec))))
}

/// The prototype's `SET`, `RULES` and `AUTO` defaults.
fn default_on(k: &str) -> bool {
    !matches!(
        k,
        "nSlack" | "nEmail" | "nDone" | "cliSch" | "auto3" | "ag-gemini" | "ag-opencode"
    )
}

impl State {
    fn on(&self, k: &'static str) -> bool {
        default_on(k) != self.flips.contains(k)
    }

    /// General › Reduce motion: pages stop animating.
    pub(crate) fn reduce_motion(&self) -> bool {
        prefs::REDUCE_MOTION.on()
    }

    /// A chat's files and changes, on the right.
    pub(crate) fn panel(&self) -> bool {
        prefs::PANEL.on()
    }

    pub(crate) fn sidebar(&self) -> bool {
        prefs::SIDEBAR.on()
    }

    pub(crate) fn flip_sidebar(&mut self) {
        // Not saved is not lost: the file is looked at again with the next.
        let _ = prefs::set(&prefs::SIDEBAR, json!(!prefs::SIDEBAR.on()));
    }

    /// The working line in the chat.
    pub(crate) fn show_working(&self) -> bool {
        prefs::WORKING.on()
    }

    fn pick(&self, key: &'static str, default: usize) -> usize {
        self.sel.get(key).copied().unwrap_or(default)
    }
}

/// A settings `<select>` (`data-sel`): picking saves, with a "Saved" toast.
fn sdrop(
    v: &MainView,
    cx: &mut Context<MainView>,
    key: &'static str,
    options: &'static [&'static str],
    default: usize,
    w: f32,
) -> gpui::Stateful<Div> {
    let on = v.pages.settings.pick(key, default).min(options.len() - 1);
    super::dropdown(
        format!("set-sel-{key}"),
        options,
        on,
        (w, CTL_H),
        v,
        cx,
        Rc::new(move |this: &mut MainView, i| {
            this.pages.settings.sel.insert(key, i);
            toast::push(this, "Saved");
        }),
    )
}

/// The toast a settings toggle shows, as in the prototype: agents and
/// automations say what changed, policy rules open a review, the rest save.
fn toggle_toast(key: &str, on: bool) -> String {
    if let Some(a) = AGENTS.iter().find(|a| a.key == key) {
        return format!("{} {}", a.name, if on { "turned on" } else { "turned off" });
    }
    if let Some(i) = key
        .strip_prefix("rule")
        .and_then(|i| i.parse::<usize>().ok())
    {
        let rule = RULES.get(i).map(|r| r.0).unwrap_or("rule");
        return format!(
            "{}: {rule} · opens a policy change for review",
            if on { "Turned on" } else { "Turned off" }
        );
    }
    if let Some(i) = key
        .strip_prefix("auto")
        .and_then(|i| i.parse::<usize>().ok())
    {
        let name = AUTOS.get(i).map(|a| a.0).unwrap_or("Automation");
        return format!("{name} {}", if on { "on" } else { "paused" });
    }
    "Saved".into()
}

/// Nav entries in the prototype's order: (section, label, group, icon).
/// Icons are the prototype's own paths, in assets/icons.
const NAV: [(Sec, &str, &str, &str); 16] = [
    (Sec::General, "General", "", "settings"),
    (Sec::Looks, "Looks", "", "pencil"),
    (Sec::Terminal, "Terminal", "", "terminal"),
    (Sec::Layout, "Layout", "", "panel-right"),
    (Sec::Chats, "Chats", "", "sessions"),
    (Sec::Agents, "Agents & models", "Agents", "layers"),
    (Sec::Policies, "Policies", "Agents", "shield"),
    (Sec::Notif, "Notifications", "Agents", "bell"),
    (Sec::Boxes, "Boxes", "Connections", "server"),
    (Sec::Reach, "When you're away", "Connections", "bell"),
    (Sec::Phone, "Phone", "Connections", "phone"),
    (Sec::Integ, "Integrations", "Connections", "integrations"),
    (Sec::Cli, "CLI & automations", "Connections", "terminal"),
    (Sec::Team, "Team & billing", "Workspace", "team"),
    (Sec::Plugins, "Plugins & themes", "Workspace", "puzzle"),
    (Sec::Keys, "Keyboard shortcuts", "Workspace", "keyboard"),
];

fn label(sec: Sec, demo: bool) -> &'static str {
    if sec == Sec::Cli && !demo {
        return "Command line";
    }
    NAV.iter()
        .find(|n| n.0 == sec)
        .map(|n| n.1)
        .unwrap_or("Getting started")
}

/// Height of the strip above "Back to app" that leaves room for the macOS
/// traffic lights (12px from the window top, 14px tall); with the card's 8px
/// margin the Back row starts about 44px down.
const TRAFFIC_LIGHTS_H: f32 = 35.;
/// The rail and the sidebar together, so the divider stays where it was.
const NAV_W: f32 = crate::view::RAIL_W + 248.;
/// The names of the live parts, for the palette.
pub(crate) fn parts() -> Vec<&'static str> {
    let all = NAV.iter().map(|n| n.0).filter(|s| visible(*s, false));
    all.map(|s| label(s, false)).collect()
}

/// Height of the pickers and boxes in a row.
const CTL_H: f32 = 28.;

// ------------------------------------------------------------ page

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let st = &v.pages.settings;
    let q = v.inputs.search.read(cx).value().trim().to_lowercase();
    let steps = getting_started(v);
    let hits: Vec<Sec> = NAV
        .iter()
        .map(|n| n.0)
        .chain([Sec::Start])
        .filter(|s| matches(*s, &q, v.model.demo))
        .filter(|s| *s != Sec::Start || steps.iter().any(|x| !x.1))
        .collect();
    // Searching shows the first matching section when the open one doesn't
    // match.
    let sec = if hits.contains(&st.sec) {
        st.sec
    } else {
        hits.first().copied().unwrap_or(st.sec)
    };
    let (done, total) = steps
        .iter()
        .fold((0, 0), |(d, t), x| (d + usize::from(x.1), t + 1));

    // ---- nav
    let mut nav = div()
        .id("set-nav")
        .w(px(NAV_W))
        .flex_none()
        .h_full()
        .border_r_1()
        .border_color(c(LINE))
        .pb(px(8.))
        .px(px(8.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .overflow_y_scroll()
        .when(crate::shell::TITLE_BAR, |d| d.pt(px(8.)))
        // Without a title bar the traffic lights sit over this strip, so it
        // moves the window and pushes "Back to app" down to y≈44.
        .when(!crate::shell::TITLE_BAR, |d| {
            d.child(drag_space().flex_none().w_full().h(px(TRAFFIC_LIGHTS_H)))
        })
        .child(
            div()
                .id("set-back")
                .h(px(28.))
                .flex_none()
                .px(px(8.))
                .mb(px(6.))
                .rounded(rd(6.))
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .hover(|s| s.bg(mellifer_ui::hover()))
                .active(|s| s.bg(mellifer_ui::pressed()))
                .child(icon("back", 14., INK2))
                .child(text("Back to app", 13., INK2))
                .on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.go(this.last_agent_view, cx)),
                ),
        )
        .child(
            super::text_box(v, &v.inputs.search)
                .h(px(28.))
                .px(px(8.))
                .rounded(rd(6.))
                .flex_none()
                .mb(px(6.)),
        );
    let mut group = "";
    for (ix, (s, _, g, ic)) in NAV.iter().enumerate() {
        if !hits.contains(s) {
            continue;
        }
        if *g != group {
            group = g;
            nav = nav.child(
                text(*g, 12., DIM)
                    .font_weight(FontWeight::MEDIUM)
                    .pt(px(12.))
                    .px(px(8.))
                    .pb(px(4.)),
            );
        }
        nav = nav.child(
            nav_button(("set-sec", ix), *s, sec == *s, cx)
                .child(icon(ic, 14., if sec == *s { INK } else { INK2 }))
                .child(nav_label(label(*s, v.model.demo), sec == *s)),
        );
    }
    if hits.is_empty() {
        nav = nav.child(text("No settings match.", 13.5, DIM).px(px(8.)).pt(px(8.)));
    }
    nav = nav.when(hits.contains(&Sec::Start), |nav| {
        nav.child(
            div()
                .mt_auto()
                .border_t_1()
                .border_color(c(LINE))
                .pt(px(8.))
                .child(
                    nav_button(("set-sec", 99), Sec::Start, sec == Sec::Start, cx)
                        .child(super::progress(14., done as f32 / total.max(1) as f32))
                        .child(nav_label("Getting started", sec == Sec::Start))
                        .child(
                            text(format!("{done}/{total}"), 12., DIM).font_features(super::tnum()),
                        ),
                ),
        )
    });

    // ---- content
    let single = match v.model.demo || q.is_empty() {
        true => Vec::new(),
        false => rows::found(&q),
    };
    let inner = if single.is_empty() {
        section(v, sec, cx)
    } else {
        rows::results(v, &single, cx)
    };
    let broken = rows::broken(cx);
    let content = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        // The strip beside the traffic lights moves the window here too.
        .when(!crate::shell::TITLE_BAR, |d| {
            d.child(drag_space().flex_none().w_full().h(px(TRAFFIC_LIGHTS_H)))
        })
        .child(
            div()
                .id("set-sc")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .pt(px(if crate::shell::TITLE_BAR { 26. } else { 0. }))
                .px(px(24.))
                .pb(px(60.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .w_full()
                        .max_w(px(820.))
                        .flex()
                        .flex_col()
                        .children(broken)
                        .child(inner),
                ),
        );

    div()
        .flex_1()
        .min_w_0()
        .flex()
        .child(nav)
        .child(content)
        .into_any_element()
}

fn nav_button(
    id: (&'static str, usize),
    s: Sec,
    on: bool,
    cx: &mut Context<MainView>,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .h(px(28.))
        .flex_none()
        .px(px(8.))
        .rounded(rd(6.))
        .flex()
        .items_center()
        .gap(px(8.))
        .cursor_pointer()
        .when(on, |d| d.bg(mellifer_ui::selected()))
        .when(!on, |d| {
            d.hover(|h| h.bg(mellifer_ui::hover()))
                .active(|h| h.bg(mellifer_ui::pressed()))
        })
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.pages.settings.sec = s;
            this.pages.settings.listed.replace(None);
            this.pages.menu = None;
            // Picking a section ends the search, as in the prototype.
            this.inputs
                .search
                .update(cx, |i, cx| i.set_value("", window, cx));
            cx.notify();
        }))
}

fn nav_label(l: &str, on: bool) -> Div {
    text(l.to_string(), 13., if on { INK } else { INK2 }).whitespace_nowrap()
}

/// (item, done) for the Getting started list. It is hidden once all are done,
/// and empty until the daemon has said what there is.
fn getting_started(v: &MainView) -> Vec<(&'static str, bool)> {
    if v.model.demo {
        return vec![
            ("Add a box", true),
            ("Connect a provider key", true),
            ("Start your first agent", true),
            ("Answer a request from an agent", false),
            ("Rewind or fork a session", false),
            ("Invite a teammate", false),
        ];
    }
    v.model
        .fleet
        .as_deref()
        .map(|f| match !f.history.fresh && at_home(&f.projects) {
            true => Vec::new(),
            false => live_start(&f.projects, f.history.fresh),
        })
        .unwrap_or_default()
}

/// Somebody with this many chats needs no list of first steps, whatever is
/// left on it.
fn at_home(projects: &[mellifer_protocol::ProjectView]) -> bool {
    let all = projects.iter().flat_map(|p| &p.sessions);
    all.filter(|s| s.kind.is_chat()).count() >= 5
}

/// `fresh`: chats that are here were only brought in.
fn live_start(
    projects: &[mellifer_protocol::ProjectView],
    fresh: bool,
) -> Vec<(&'static str, bool)> {
    let has = |k: SessionKind| {
        projects
            .iter()
            .flat_map(|p| &p.sessions)
            .any(|s| s.kind == k)
    };
    let mut used: Vec<SessionKind> = Vec::new();
    for s in projects.iter().flat_map(|p| &p.sessions) {
        if s.kind.is_chat() && !used.contains(&s.kind) {
            used.push(s.kind);
        }
    }
    vec![
        ("Open a folder", !projects.is_empty()),
        ("Send a first message", !used.is_empty() && !fresh),
        ("Open a terminal", has(SessionKind::Terminal)),
        ("Try another agent", used.len() > 1),
    ]
}

// ------------------------------------------------------------ parts

pub(super) fn h2(t: impl Into<SharedString>) -> Div {
    text(t, 20., INK).font_weight(FontWeight::SEMIBOLD)
}

pub(super) fn lead2(t: impl Into<SharedString>) -> Div {
    text(t, 13., MUTE).mt(px(4.)).mb(px(16.))
}

pub(super) fn h3(t: impl Into<SharedString>) -> Div {
    text(t, 15., INK)
        .font_weight(FontWeight::SEMIBOLD)
        .mt(px(24.))
        .mb(px(8.))
}

/// `.srow`: title, optional description, control on the right.
pub(crate) fn srow(t: impl Into<SharedString>, d: Option<&str>, ctl: impl IntoElement) -> Div {
    srow_with(t, d.map(|d| text(d.to_string(), 12., MUTE)), ctl)
}

/// [`srow`] with its description already made, for a path in mono.
pub(super) fn srow_with(t: impl Into<SharedString>, d: Option<Div>, ctl: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(24.))
        .py(px(10.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(text(t, 13., INK).font_weight(FontWeight::MEDIUM))
                .when_some(d, |e, d| e.child(d.line_height(ts(18.)))),
        )
        .child(ctl)
}

/// `.scard`: rows with hairlines between them.
pub(super) fn scard(rows: Vec<Div>) -> Div {
    div()
        .flex()
        .flex_col()
        .border_1()
        .border_color(c(LINE))
        .rounded(rd(12.))
        .px(px(16.))
        .bg(c(INSP))
        .children(
            rows.into_iter()
                .enumerate()
                .map(|(i, r)| r.when(i > 0, |r| r.border_t_1().border_color(c(LINE)))),
        )
}

/// A clickable `.tg` bound to `key`.
fn tg(st: &State, key: &'static str, cx: &mut Context<MainView>) -> impl IntoElement {
    div()
        .id(key)
        .flex_none()
        .cursor_pointer()
        .child(toggle(st.on(key)))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            let st = &mut this.pages.settings;
            if !st.flips.remove(key) {
                st.flips.insert(key);
            }
            let msg = toggle_toast(key, st.on(key));
            toast::push(this, msg);
            cx.notify();
        }))
}

/// A text field drawn closed (no editing yet).
fn field(value: impl Into<SharedString>, w: f32, mono_face: bool) -> Div {
    div()
        .w(px(w))
        .h(px(CTL_H))
        .flex_none()
        .px(px(10.))
        .rounded(rd(8.))
        .bg(c(SEG))
        .border_1()
        .border_color(c(LINE2))
        .flex()
        .items_center()
        .child(
            text(value, 14., INK)
                .when(mono_face, |d| d.font_family(mono()))
                .whitespace_nowrap()
                .overflow_hidden(),
        )
}

/// `input[type=range]` at `frac`, with its value.
fn slider(frac: f32, value: impl Into<SharedString>) -> Div {
    let w = 150.;
    let knob = 14.;
    let x = (w - knob) * frac.clamp(0., 1.);
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .w(px(w))
                .h(px(knob))
                .relative()
                .flex()
                .items_center()
                .child(div().w_full().h(px(4.)).rounded_full().bg(c(LINE2)))
                .child(
                    div()
                        .absolute()
                        .left(px(x))
                        .top_0()
                        .size(px(knob))
                        .rounded_full()
                        .bg(c(INK)),
                ),
        )
        .child(
            text(value, 14., INK)
                .font_weight(FontWeight::SEMIBOLD)
                .w(px(20.)),
        )
}

/// `.code` with `# comment` lines dim and a sage `$` prompt.
fn code(lines: &[&str]) -> Div {
    div()
        .mt(px(10.))
        .mb(px(22.))
        .bg(c(KBD))
        .border_1()
        .border_color(c(LINE))
        .rounded(rd(12.))
        .py(px(14.))
        .px(px(16.))
        .flex()
        .flex_col()
        .overflow_hidden()
        .children(lines.iter().map(|l| {
            let line = div().h(px(24.)).flex().items_center().whitespace_nowrap();
            let t = |s: &str, col: u32| {
                text(s.to_string(), 13., col)
                    .font_family(mono())
                    .line_height(ts(24.))
                    .whitespace_nowrap()
            };
            if l.starts_with('#') {
                line.child(t(l, DIM))
            } else if let Some(rest) = l.strip_prefix("$ ").or(l.strip_prefix("> ")) {
                line.child(t(&l[..1], SAGE))
                    .child(t(&format!(" {rest}"), 0xD4D4D4))
            } else {
                line.child(t(l, 0xD4D4D4))
            }
        }))
}

/// A header with a title block on the left and buttons on the right.
fn head_with(title: &str, lead: &str, right: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(16.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(h2(title.to_string()))
                .child(text(lead.to_string(), 13., MUTE).mt(px(4.))),
        )
        .child(div().flex().gap(px(8.)).child(right))
}

fn btn_sm(kind: BtnKind, t: &str) -> Div {
    button_sm(kind).child(t.to_string())
}

// ------------------------------------------------------------ sections

fn section(v: &MainView, sec: Sec, cx: &mut Context<MainView>) -> Div {
    let demo = v.model.demo;
    match sec {
        Sec::General if demo => general(v, cx),
        Sec::General => general_live(v, cx),
        Sec::Looks => {
            rows::find_mono(cx);
            rows::section(v, Group::Looks, "Looks", "Colours, fonts and sizes.", cx)
        }
        Sec::Terminal => {
            rows::find_mono(cx);
            rows::section(
                v,
                Group::Terminal,
                "Terminal",
                "Open terminals follow at once.",
                cx,
            )
        }
        Sec::Layout => rows::section(
            v,
            Group::Layout,
            "Layout",
            "What is on screen, and where.",
            cx,
        ),
        Sec::Chats => {
            v.ask_offers(cx);
            rows::section(
                v,
                Group::Chats,
                "Chats",
                "What new chats start with, and how they read.",
                cx,
            )
        }
        Sec::Agents if demo => agents_demo(v, cx),
        Sec::Agents => agents_live(v, cx),
        Sec::Policies => policies(v, cx),
        Sec::Notif => notif(v, cx),
        Sec::Boxes if demo => boxes_demo(v, cx),
        Sec::Boxes => boxes_live(v, cx),
        Sec::Reach => super::reach::section(v, cx),
        Sec::Phone => super::phone::section(v, cx),
        Sec::Integ => integ(demo, cx),
        Sec::Cli if demo => cli_demo(v, cx),
        Sec::Cli => cli_live(cx),
        Sec::Team => team_demo(v, cx),
        Sec::Plugins => plugins_demo(v, cx),
        Sec::Keys if !demo => super::shortcuts::render(v, cx),
        Sec::Keys => keys(),
        Sec::Start => start(v, cx),
    }
}

/// What was typed in the accent box. While typing, `done` is false and three
/// digits may still become six.
pub(super) fn accent_typed(v: &mut MainView, t: &str, done: bool, cx: &mut Context<MainView>) {
    let whole = t.trim().trim_start_matches('#').len() == 6;
    match theme::parse_hex(t) {
        Some(accent) if done || whole => {
            let to = looks::hex(accent);
            if !prefs::ACCENT.is(&to) {
                rows::change(v, &prefs::ACCENT, json!(to), cx);
            }
        }
        None if done => {
            toast::error(v, "A colour looks like #F5A524");
            cx.notify();
        }
        _ => {}
    }
}

/// The accent box shows the accent in use.
fn show_accent(v: &mut MainView, window: &mut gpui::Window, cx: &mut Context<MainView>) {
    let now = prefs::ACCENT.text();
    let i = v.inputs.accent.clone();
    if i.read(cx).value().as_ref() != now {
        i.update(cx, |s, cx| s.set_value(now, window, cx));
    }
}

fn general(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let st = &v.pages.settings;
    div()
        .flex()
        .flex_col()
        .child(h2("General"))
        .child(lead2("How Mellifer looks and where it opens."))
        .child(
            scard(vec![
                rows::row(v, &prefs::BACKGROUND, cx),
                rows::row(v, &prefs::ACCENT, cx),
            ])
            .mb(px(18.)),
        )
        .child(scard(vec![
            srow(
                "Workspace name",
                Some("Shown in the sidebar and in invites."),
                super::text_box(v, &v.inputs.name)
                    .w(px(240.))
                    .h(px(CTL_H))
                    .flex_none(),
            ),
            srow(
                "Mode",
                Some("Light theme ships with the web client."),
                seg(
                    "set-theme",
                    &["Dark", "Light", "System"],
                    st.theme,
                    20.,
                    cx,
                    |v, i| {
                        v.pages.settings.theme = i;
                        toast::push(v, "Saved");
                    },
                ),
            ),
            srow(
                "Open on launch",
                None,
                super::dropdown(
                    "set-launch",
                    &LAUNCH,
                    st.launch,
                    (218., CTL_H),
                    v,
                    cx,
                    Rc::new(|this: &mut MainView, i| {
                        this.pages.settings.launch = i;
                        toast::push(this, "Saved");
                    }),
                ),
            ),
            rows::row(v, &prefs::WORKING, cx),
            rows::row(v, &prefs::REDUCE_MOTION, cx),
        ]))
}

// ------------------------------------------------------------ live settings

/// The sizes Ctrl/Cmd with + and - step through, in per cent.
const ZOOMS: [u32; 11] = [70, 75, 80, 85, 90, 95, 100, 110, 125, 150, 175];
const ZOOM_DEFAULT: u32 = 90;

/// The size `by` steps from `now`; 0 is back to the default.
fn step_zoom(now: u32, by: i32) -> u32 {
    if by == 0 {
        return ZOOM_DEFAULT;
    }
    let last = ZOOMS.len() - 1;
    let at = ZOOMS.iter().position(|z| *z >= now).unwrap_or(last);
    ZOOMS[at.saturating_add_signed(by as isize).min(last)]
}

fn zoom_now() -> u32 {
    (mellifer_ui::zoom() * 100.).round() as u32
}

/// Make everything larger (1), smaller (-1) or the default size (0).
pub(crate) fn zoom_by(v: &mut MainView, by: i32, cx: &mut Context<MainView>) {
    let to = step_zoom(zoom_now(), by);
    match prefs::set(&prefs::ZOOM, json!(to)) {
        Ok(()) => toast::push(v, format!("{to}%")),
        Err(e) => toast::error(v, e),
    }
    v.follow_settings(cx);
}

/// `−  90%  +`; the number goes back to the default.
fn size_buttons(cx: &mut Context<MainView>) -> Div {
    let b = |id: &'static str, label: String, by: i32, cx: &mut Context<MainView>| {
        div()
            .id(id)
            // The number keeps its place while it changes.
            .w(px(if by == 0 { 48. } else { 28. }))
            .h_full()
            .rounded(rd(7.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(mellifer_ui::hover()))
            .active(|s| s.bg(mellifer_ui::pressed()))
            .child(text(label, 13., INK2).font_features(super::tnum()))
            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| zoom_by(v, by, cx)))
    };
    div()
        .h(px(CTL_H))
        .rounded(rd(8.))
        .border_1()
        .border_color(c(LINE2))
        .flex()
        .flex_none()
        .child(b("zoom-out", "−".into(), -1, cx))
        .child(b("zoom-reset", format!("{}%", zoom_now()), 0, cx))
        .child(b("zoom-in", "+".into(), 1, cx))
}

/// Live: apply the saved settings when the window opens. The launch page
/// gives way to `--page`, `--tab` and `--overlay`.
pub(super) fn load(v: &mut MainView, window: &mut gpui::Window, cx: &mut Context<MainView>) {
    if let Some(e) = prefs::open(mellifer_protocol::home_dir().join(prefs::FILE)) {
        toast::error(v, e);
    }
    v.chat_agent = looks::chat_agent();
    v.follow_settings(cx);
    v.watch_settings(cx);
    show_accent(v, window, cx);
    crate::shells::look();
    if prefs::AUTOSTART.on() {
        // The app may have moved since.
        cx.background_executor()
            .spawn(async { autostart_now() })
            .detach();
    }
    let asked = std::env::args().any(|a| matches!(a.as_str(), "--page" | "--tab" | "--overlay"));
    if !asked
        && v.page == Page::Session
        && let Some(p) = Page::from_name(&prefs::LAUNCH.text())
        && p != Page::Session
    {
        v.go(p, cx);
    }
    cx.notify();
}

/// Tell Windows whether to start the app, as the settings say.
fn autostart_now() -> Result<(), String> {
    mellifer_sys::start_at_login(&crate::updates::opener(), prefs::AUTOSTART.on())
        .map_err(|e| format!("Windows didn't take that: {e}"))
}

pub(crate) fn autostart(v: &mut MainView) {
    if let Err(e) = autostart_now() {
        toast::error(v, e);
    }
}

/// To the card with the updates.
pub(crate) fn open_general(v: &mut MainView) {
    v.pages.settings.sec = Sec::General;
}

/// To the user's phone, or to messages to them.
pub(crate) fn open_away(v: &mut MainView) {
    v.pages.settings.sec = Sec::Reach;
}

/// Use what was picked from a list. A list knows nothing of the window.
pub(super) fn settle(v: &mut MainView, cx: &mut Context<MainView>) {
    if let Some((d, to)) = v.pages.settings.picked.take() {
        rows::change(v, d, json!(to), cx);
    }
}

/// Open or close a chat's side panel, and keep it so.
pub(crate) fn toggle_panel(v: &mut MainView, cx: &mut Context<MainView>) {
    if let Err(e) = prefs::set(&prefs::PANEL, json!(!prefs::PANEL.on())) {
        toast::error(v, e);
    }
    cx.notify();
}

/// Open a file or folder of Mellifer's with the system's default app.
fn open_path(v: &mut MainView, p: &Path, cx: &mut Context<MainView>) {
    if p.exists() {
        cx.open_with_system(p);
    } else {
        toast::error(v, format!("{} doesn't exist yet", mellifer_sys::tilde(p)));
        cx.notify();
    }
}

fn general_live(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let daemon = match v.model.live.as_deref() {
        Some(s) => format!("Version {} · process {}", s.version, s.pid),
        None => "Not connected".into(),
    };
    let home = mellifer_sys::tilde(&mellifer_protocol::home_dir());
    div()
        .flex()
        .flex_col()
        .child(rows::section(
            v,
            Group::General,
            "General",
            "How Mellifer starts and stops, and where it keeps things.",
            cx,
        ))
        .child(h3(format!("On {}", mellifer_sys::THIS_MACHINE)))
        .child(scard(vec![
            srow(
                "Settings file",
                Some("Every setting as text. What you save there counts at once."),
                btn_sm(BtnKind::Default, "Open file")
                    .id("set-file")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        rows::open_file(this, cx);
                    })),
            ),
            srow(
                "Background service",
                Some(&daemon),
                btn_sm(BtnKind::Default, "Open log")
                    .id("set-log")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        open_path(this, &mellifer_protocol::log_path(), cx);
                    })),
            ),
            srow_with(
                "Data folder",
                Some(mono_text(home, 12., MUTE)),
                btn_sm(BtnKind::Default, "Open folder")
                    .id("set-home")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        open_path(this, &mellifer_protocol::home_dir(), cx);
                    })),
            ),
        ]))
}

/// Tag of the `crew.list` answer. `status` doesn't say which agent a crew
/// uses; this does.
const T_CREWS: &str = "set:crews";
/// The groups of crew fields saved on their own, each with its own answer.
const F_AGENTS: [&str; 5] = ["agent", "parallel", "checkin", "budget", "text"];
const F_BOXES: [&str; 2] = ["parallel", "place"];

fn crew_tag(crew: &str, field: &str) -> String {
    format!("set:crew:{crew}:{field}")
}

/// Ask for `crew.list` when a section that shows it opens, or when the crews
/// change while it is open.
fn ask_crews(v: &MainView) {
    let Some(s) = v.model.live.as_deref() else {
        return;
    };
    let st = &v.pages.settings;
    // A live page redraws about once a second, so a gap means it was away.
    let away = st
        .drawn
        .replace(Some(Instant::now()))
        .is_none_or(|t| t.elapsed() > Duration::from_secs(5));
    let names: Vec<String> = s.crews.iter().map(|c| c.crew.name.clone()).collect();
    if !away && st.listed.borrow().as_ref() == Some(&names) {
        return;
    }
    for n in &names {
        for f in ["agent", "place"] {
            v.backend.clear_reply(&crew_tag(n, f));
        }
    }
    st.listed.replace(Some(names));
    v.backend.send(Command::Rpc {
        tag: T_CREWS.into(),
        method: method::CREW_LIST.into(),
        params: json!({}),
    });
}

type Replies = std::collections::BTreeMap<String, Reply>;

/// What the daemon last said about `crew`: the answer to changing `field`,
/// else its entry in `crew.list`.
fn crew_info(replies: &Replies, crew: &str, field: &str) -> Option<CrewInfo> {
    if let Some(Reply::Ok(v)) = replies.get(&crew_tag(crew, field)) {
        return serde_json::from_value(v.clone()).ok();
    }
    let Some(Reply::Ok(Value::Array(a))) = replies.get(T_CREWS) else {
        return None;
    };
    a.iter()
        .find(|c| c["name"].as_str() == Some(crew))
        .and_then(|c| serde_json::from_value(c.clone()).ok())
}

/// Send one change of `crew` to the daemon.
fn crew_update(v: &mut MainView, crew: &str, field: &str, mut params: Value) {
    params["name"] = crew.into();
    let tag = crew_tag(crew, field);
    v.model.replies.insert(tag.clone(), Reply::Pending);
    v.backend.send(Command::Rpc {
        tag,
        method: method::CREW_UPDATE.into(),
        params,
    });
}

/// How the latest changes of `crew` went: the text and whether it failed.
fn crew_note(replies: &Replies, crew: &str, fields: &[&str]) -> Option<(String, bool)> {
    let all: Vec<&Reply> = fields
        .iter()
        .filter_map(|f| replies.get(&crew_tag(crew, f)))
        .collect();
    if let Some(e) = all.iter().find_map(|r| match r {
        Reply::Err(e) => Some(e),
        _ => None,
    }) {
        return Some((format!("Not saved: {e}"), true));
    }
    if all.iter().any(|r| matches!(r, Reply::Pending)) {
        return Some(("Saving…".into(), false));
    }
    (!all.is_empty()).then(|| ("Saved".into(), false))
}

fn note_el((t, bad): (String, bool)) -> Div {
    text(t, 13., if bad { RED } else { MUTE }).line_height(ts(19.))
}

/// `list` with `cur` in it, in order.
fn with_current(list: &[u32], cur: u32) -> Vec<u32> {
    let mut v = list.to_vec();
    if !v.contains(&cur) {
        v.push(cur);
        v.sort_unstable();
    }
    v
}

fn every(min: u32) -> String {
    match min {
        60 => "Every hour".into(),
        1440 => "Every day".into(),
        1 => "Every minute".into(),
        m if m % 60 == 0 => format!("Every {} hours", m / 60),
        m => format!("Every {m} minutes"),
    }
}

fn dollars(cents: u32) -> String {
    if cents.is_multiple_of(100) {
        format!("${}", cents / 100)
    } else {
        format!("${}.{:02}", cents / 100, cents % 100)
    }
}

/// A dropdown of numbers that sends `make(picked)` as a change of `crew`.
#[allow(clippy::too_many_arguments)]
fn crew_drop(
    v: &MainView,
    cx: &mut Context<MainView>,
    crew: &str,
    field: &'static str,
    options: Vec<u32>,
    cur: u32,
    show: fn(u32) -> String,
    make: fn(u32) -> Value,
    w: f32,
) -> gpui::Stateful<Div> {
    let on = options.iter().position(|o| *o == cur).unwrap_or(0);
    let labels = options.iter().map(|o| show(*o).into()).collect();
    let crew = crew.to_string();
    super::dropdown_owned(
        format!("set-{field}-{crew}"),
        labels,
        on,
        (w, CTL_H),
        v,
        cx,
        Rc::new(move |this: &mut MainView, i| crew_update(this, &crew, field, make(options[i]))),
    )
}

fn parallel_drop(v: &MainView, cx: &mut Context<MainView>, cr: &Crew) -> gpui::Stateful<Div> {
    crew_drop(
        v,
        cx,
        &cr.name,
        "parallel",
        with_current(&[1, 2, 3, 4, 5, 6, 8], cr.max_parallel),
        cr.max_parallel,
        |n| n.to_string(),
        |n| json!({"max_parallel": n}),
        80.,
    )
}

/// Save the open crew's model and test command.
pub(super) fn save_crew_text(v: &mut MainView, cx: &mut Context<MainView>) {
    let Some(crew) = v.pages.settings.crew.clone() else {
        return;
    };
    let model = v.inputs.crew_model.read(cx).value().trim().to_string();
    let test = v.inputs.crew_test.read(cx).value().trim().to_string();
    crew_update(v, &crew, "text", json!({"model": model, "test_cmd": test}));
    cx.notify();
}

/// Open or close a crew's settings.
fn toggle_crew(v: &mut MainView, cr: &Crew, window: &mut gpui::Window, cx: &mut Context<MainView>) {
    v.pages.menu = None;
    let st = &mut v.pages.settings;
    if st.crew.as_deref() == Some(&cr.name) {
        st.crew = None;
    } else {
        st.crew = Some(cr.name.clone());
        // Not "agent": its answer also says which agent is set.
        for f in ["parallel", "checkin", "budget", "text"] {
            let tag = crew_tag(&cr.name, f);
            v.backend.clear_reply(&tag);
            v.model.replies.remove(&tag);
        }
        for (i, t) in [
            (&v.inputs.crew_model, &cr.model),
            (&v.inputs.crew_test, &cr.test_cmd),
        ] {
            let t = t.clone().unwrap_or_default();
            i.update(cx, |i, cx| i.set_value(t, window, cx));
        }
    }
    cx.notify();
}

/// One crew: a row that opens its settings.
fn crew_card(v: &MainView, cr: &Crew, row: CrewRow, cx: &mut Context<MainView>) -> Div {
    let open = v.pages.settings.crew.as_deref() == Some(&cr.name);
    let c2 = cr.clone();
    let head = srow(
        row.name,
        Some(&row.detail),
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(tag(row.model))
            .child(icon(
                if open { "chevron-up" } else { "chevron-down" },
                14.,
                INK2,
            )),
    )
    .id(SharedString::from(format!("set-crew-{}", cr.name)))
    .cursor_pointer()
    .on_click(
        cx.listener(move |this, _: &ClickEvent, window, cx| toggle_crew(this, &c2, window, cx)),
    );
    let out = div().flex().flex_col().child(head);
    if !open {
        return out;
    }
    let agent = crew_info(&v.model.replies, &cr.name, "agent").map(|i| i.agent);
    let name = cr.name.clone();
    let able = crate::agents::for_crews();
    let agent_drop = super::dropdown_owned(
        format!("set-agent-{name}"),
        able.iter()
            .map(|a| crate::agents::label(*a).into())
            .collect(),
        // Out of range until `crew.list` answers: nothing is chosen.
        able.iter()
            .position(|a| Some(*a) == agent)
            .unwrap_or(usize::MAX),
        (130., CTL_H),
        v,
        cx,
        Rc::new(move |this: &mut MainView, i| {
            crew_update(this, &name, "agent", json!({"agent": able[i]}));
        }),
    );
    let cents = (cr.default_budget_usd.max(0.) * 100.).round() as u32;
    let test_note = if mellifer_sys::LOCAL_SANDBOX {
        "Runs on the finished goal before its pull request opens. Empty runs nothing."
    } else {
        "Runs on the finished goal before its pull request opens, with your own access: there is no sandbox for it here. Empty runs nothing."
    };
    let key = format!("crew:{}", cr.name);
    out.child(
        div()
            .pl(px(16.))
            .mb(px(14.))
            .border_l_1()
            .border_color(c(LINE2))
            .flex()
            .flex_col()
            .child(srow(
                "Workers use",
                Some("The lead always plans on claude."),
                agent_drop,
            ))
            .child(srow("Workers at once", None, parallel_drop(v, cx, cr)))
            .child(srow(
                "Check in",
                Some("How often the crew posts a standup in its chat."),
                crew_drop(
                    v,
                    cx,
                    &cr.name,
                    "checkin",
                    with_current(&[30, 60, 120, 240, 480, 1440], cr.checkin_minutes),
                    cr.checkin_minutes,
                    every,
                    |m| json!({"checkin_minutes": m}),
                    170.,
                ),
            ))
            .child(srow(
                "Budget for a new goal",
                Some("Used when you don't set one. The goal pauses when it is spent."),
                crew_drop(
                    v,
                    cx,
                    &cr.name,
                    "budget",
                    with_current(&[100, 200, 500, 1000, 2000, 5000, 10000], cents),
                    cents,
                    dollars,
                    |c| json!({"default_budget_usd": f64::from(c) / 100.}),
                    110.,
                ),
            ))
            .child(srow(
                "Model",
                Some("Passed to the agent by name. Empty uses the agent's default."),
                super::text_box(v, &v.inputs.crew_model)
                    .w(px(240.))
                    .h(px(CTL_H))
                    .flex_none(),
            ))
            .child(srow(
                "Test command",
                Some(test_note),
                super::text_box(v, &v.inputs.crew_test)
                    .w(px(240.))
                    .h(px(CTL_H))
                    .flex_none(),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .pt(px(6.))
                    .child(
                        btn_sm(BtnKind::Primary, "Save model and test")
                            .id("set-crew-save")
                            .cursor_pointer()
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| save_crew_text(this, cx)),
                            ),
                    )
                    .child(
                        btn_sm(BtnKind::Default, "Open crew")
                            .id("set-crew-open")
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.go(Page::Session, cx);
                                this.select(key.clone(), cx);
                            })),
                    )
                    .when_some(crew_note(&v.model.replies, &cr.name, &F_AGENTS), |d, n| {
                        d.child(note_el(n).flex_1().min_w_0())
                    }),
            ),
    )
}

/// What a section shows until the daemon has answered once.
pub(super) fn offline(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let why = v
        .model
        .offline
        .clone()
        .unwrap_or_else(|| "Starting Mellifer’s background service…".into());
    super::empty_with("Not connected yet", why, super::retry_button(cx)).min_h(px(260.))
}

fn agents_live(v: &MainView, cx: &mut Context<MainView>) -> Div {
    ask_crews(v);
    let out = div()
        .flex()
        .flex_col()
        .child(h2("Agents & models"))
        .child(lead2(
            "Mellifer runs the agents you installed, unmodified, with your own sign-ins. You sign in inside each of them.",
        ));
    let Some(s) = v.model.live.as_deref() else {
        return out.child(offline(v, cx));
    };
    let crews = if s.crews.is_empty() {
        super::empty_with(
            "No crews yet",
            "A crew works on one git repo. Set one up to pick its agent, model and budget.",
            v.first_crew_button(cx),
        )
        .min_h(px(200.))
    } else {
        let rows = s
            .crews
            .iter()
            .zip(crew_rows(s))
            .map(|(cv, r)| crew_card(v, &cv.crew, r, cx))
            .collect();
        scard(rows)
    };
    let list_err = match v.model.replies.get(T_CREWS) {
        Some(Reply::Err(e)) => Some(e.clone()),
        _ => None,
    };
    out.child(agents::section(v, cx))
        .child(h3("Crews"))
        .when_some(list_err, |d, e| {
            d.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .mb(px(10.))
                    .child(
                        note_el((
                            format!("Couldn't read which agent each crew uses: {e}"),
                            true,
                        ))
                        .flex_1()
                        .min_w_0(),
                    )
                    .child(
                        btn_sm(BtnKind::Default, "Try again")
                            .id("set-crews-again")
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.pages.settings.listed.replace(None);
                                cx.notify();
                            })),
                    ),
            )
        })
        .child(crews)
}

const MODES: [RunMode; 3] = [RunMode::Local, RunMode::Box, RunMode::Overflow];

/// What is wrong with where a crew's workers run, if anything.
fn place_problem(
    mode: RunMode,
    picked: usize,
    boxes: usize,
    sandbox: bool,
) -> Option<&'static str> {
    if mode != RunMode::Local && picked > 0 {
        return None;
    }
    match mode {
        RunMode::Local if sandbox => None,
        RunMode::Local if boxes == 0 => Some(
            "claude has no sandbox here, so its workers run with your own access. Add a box to keep them off this computer.",
        ),
        RunMode::Local => Some(
            "claude has no sandbox here, so its workers run with your own access. Pick “Boxes only” to keep them off this computer.",
        ),
        _ => Some("Pick at least one box for this to take effect."),
    }
}

/// Where one crew's workers run: machine, how many at once, and which boxes.
fn place_row(
    v: &MainView,
    cr: &Crew,
    boxes: &[String],
    on: Vec<String>,
    mode: RunMode,
    cx: &mut Context<MainView>,
) -> Div {
    let busy = matches!(
        v.model.replies.get(&crew_tag(&cr.name, "place")),
        Some(Reply::Pending)
    );
    let name = cr.name.clone();
    let place: AnyElement = if boxes.is_empty() {
        btn_sm(BtnKind::Default, "Add a box")
            .id(SharedString::from(format!("set-addbox-{name}")))
            .cursor_pointer()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.go(Page::Boxes, cx)))
            .into_any_element()
    } else {
        let this_machine = mellifer_sys::THIS_MACHINE.replacen('t', "T", 1);
        super::dropdown_owned(
            format!("set-mode-{name}"),
            vec![
                this_machine.clone().into(),
                "Boxes only".into(),
                format!("{this_machine}, then boxes").into(),
            ],
            MODES.iter().position(|m| *m == mode).unwrap_or(0),
            (210., CTL_H),
            v,
            cx,
            Rc::new(move |this: &mut MainView, i| {
                crew_update(this, &name, "place", json!({"run_mode": MODES[i]}));
            }),
        )
        .into_any_element()
    };
    let chips = (mode != RunMode::Local && !boxes.is_empty()).then(|| {
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .children(boxes.iter().map(|b| {
                let picked = on.contains(b);
                let mut next = on.clone();
                if picked {
                    next.retain(|x| x != b);
                } else {
                    next.push(b.clone());
                }
                let crew = cr.name.clone();
                bxs(b, picked)
                    .id(SharedString::from(format!("set-pick-{crew}-{b}")))
                    .when(busy, |d| d.opacity(0.5))
                    .when(!busy, |d| {
                        d.cursor_pointer()
                            .hover(|h| h.border_color(c(BORDER_STRONG)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                crew_update(this, &crew, "place", json!({"boxes": next}));
                                cx.notify();
                            }))
                    })
            }))
    });
    let note = place_problem(mode, on.len(), boxes.len(), mellifer_sys::LOCAL_SANDBOX);
    let saved = crew_note(&v.model.replies, &cr.name, &F_BOXES);
    let extra = chips.is_some() || note.is_some() || saved.is_some();
    div()
        .flex()
        .flex_col()
        .when(extra, |d| d.pb(px(14.)))
        .child(srow(
            cr.name.clone(),
            Some("Workers at once, and the machine they run on"),
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(parallel_drop(v, cx, cr))
                .child(place),
        ))
        .when_some(chips, |d, x| d.child(x))
        .when_some(note, |d, n| d.child(text(n, 13., INK2).mt(px(8.))))
        .when_some(saved, |d, n| d.child(note_el(n).mt(px(6.))))
}

/// The command in a [`code`] line, without its prompt.
fn command(l: &str) -> Option<&str> {
    l.strip_prefix("$ ").or(l.strip_prefix("> "))
}

/// [`code`] whose commands copy themselves when clicked.
fn code_copy(id: &'static str, lines: &[&'static str], cx: &mut Context<MainView>) -> Div {
    let mut out = div()
        .mt(px(10.))
        .mb(px(22.))
        .bg(c(KBD))
        .border_1()
        .border_color(c(LINE))
        .rounded(rd(12.))
        .py(px(14.))
        .flex()
        .flex_col()
        .overflow_hidden();
    for (i, l) in lines.iter().copied().enumerate() {
        let t = |s: &str, col: u32| {
            text(s.to_string(), 13., col)
                .font_family(mono())
                .line_height(ts(24.))
                .whitespace_nowrap()
        };
        let line = div().h(px(24.)).px(px(16.)).flex().items_center();
        out = match command(l) {
            None => out.child(line.child(t(l, DIM))),
            Some(cmd) => out.child(
                line.id((id, i))
                    .cursor_pointer()
                    .hover(|h| h.bg(mellifer_ui::hover()))
                    .child(t(&l[..1], SAGE))
                    .child(t(&format!(" {cmd}"), INK2))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(cmd.to_string()));
                        toast::push(this, "Copied");
                        cx.notify();
                    })),
            ),
        };
    }
    out
}

fn cli_live(cx: &mut Context<MainView>) -> Div {
    div()
        .flex()
        .flex_col()
        .child(h2(label(Sec::Cli, false)))
        .child(lead2(
            "Everything the app does goes through its background service, so the mellifer CLI can do it too, from your terminal or from inside claude. Click a command to copy it.",
        ).mb(px(0.)))
        .child(code_copy("cli-cmd", &[
            "# give the crew for this repo a goal",
            "$ mellifer goal 'fix the flaky login test done when: tests pass budget: $2'",
            "# crews, goals, runs and today's spend",
            "$ mellifer status",
            "# follow a crew's check-ins, or talk to it",
            "$ mellifer chat <crew> -f",
            "$ mellifer chat <crew> /pause",
            "# stop a run with SIGINT; it can resume",
            "$ mellifer stop <run>",
        ], cx))
        .child(h3("The /crew plugin for claude").mt(px(0.)).mb(px(0.)))
        .child(lead2(
            "Lets claude hand a goal to a crew. It may only run mellifer goal, status and chat. Type these inside claude.",
        ).mb(px(0.)))
        .child(code_copy("cli-plug", &[
            "# install it once",
            "> /plugin marketplace add alekangelov/mellifer",
            "> /plugin install mellifer@mellifer",
            "# then, in any repo",
            "> /mellifer:crew <goal>",
        ], cx))
}

struct AgentDemo {
    key: &'static str,
    ic: &'static str,
    name: &'static str,
    mk: &'static str,
    models: &'static str,
    boxes: [bool; 2],
    auth: &'static str,
    bg: u32,
    fg: u32,
}

const AGENTS: [AgentDemo; 4] = [
    AgentDemo {
        key: "ag-claude",
        ic: "CC",
        name: "Claude Code",
        mk: "Anthropic",
        models: "Claude Opus · Claude Sonnet · Claude Haiku",
        boxes: [true, true],
        auth: "Anthropic key in the broker · mellifer://anthropic",
        bg: 0x3A2A22,
        fg: 0xF0C8B4,
    },
    AgentDemo {
        key: "ag-codex",
        ic: "CX",
        name: "Codex",
        mk: "OpenAI",
        models: "Codex · Codex mini",
        boxes: [true, true],
        auth: "OpenAI key in the broker · mellifer://openai",
        bg: 0x22303A,
        fg: 0xBFD6E8,
    },
    AgentDemo {
        key: "ag-gemini",
        ic: "GE",
        name: "Gemini CLI",
        mk: "Google",
        models: "Gemini Pro · Gemini Flash",
        boxes: [false, false],
        auth: "Needs a Google AI key",
        bg: 0x262A3C,
        fg: 0xC4CCF2,
    },
    AgentDemo {
        key: "ag-opencode",
        ic: "OC",
        name: "OpenCode",
        mk: "open source",
        models: "Any provider",
        boxes: [false, true],
        auth: "Uses your existing provider keys",
        bg: 0x1F1F1F,
        fg: 0xD2D2D2,
    },
];

fn agi(ic: &str, bg: u32, fg: u32, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded(rd(10.))
        .bg(c(bg))
        .flex()
        .items_center()
        .justify_center()
        .child(match ic {
            "CC" => crate::view::agent_logo(Agent::Claude, 18.),
            "CX" => crate::view::agent_logo(Agent::Codex, 18.),
            _ => text(ic.to_string(), 13., fg)
                .font_family(mono())
                .font_weight(FontWeight::SEMIBOLD),
        })
}

fn bxs(name: &str, ok: bool) -> Div {
    div()
        .px(px(8.))
        .py(px(2.))
        .rounded(rd(6.))
        .bg(c(WELL))
        .border_1()
        .border_color(c(LINE))
        .when(!ok, |d| d.border_dashed())
        .child(
            text(
                if ok {
                    format!("✓ {name}")
                } else {
                    name.to_string()
                },
                12.,
                if ok { INK2 } else { DIM },
            )
            .font_family(mono()),
        )
}

fn agc(
    icon_el: Div,
    name: &str,
    mk: Option<&str>,
    sub: Option<Div>,
    au: &str,
    right: impl IntoElement,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(14.))
        .py(px(16.))
        .child(icon_el)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .child(text(name.to_string(), 14.5, INK).font_weight(FontWeight::MEDIUM))
                        .when_some(mk, |d, mk| {
                            d.child(text(mk.to_string(), 13., MUTE).ml(px(6.)))
                        }),
                )
                .when_some(sub, |d, s| d.child(s))
                .child(text(au.to_string(), 13., MUTE).mt(px(6.))),
        )
        .child(right)
}

fn agents_demo(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let st = &v.pages.settings;
    let mut rows: Vec<Div> = AGENTS
        .iter()
        .map(|a| {
            let boxes = if st.installed.contains(a.key) {
                [true, true]
            } else {
                a.boxes
            };
            let sub = div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .mt(px(7.))
                .items_center()
                .child(bxs("gpu-box", boxes[0]))
                .child(bxs("build-box", boxes[1]))
                .child(text(a.models, 12.5, MUTE));
            let right = if boxes.iter().all(|b| *b) {
                tg(st, a.key, cx).into_any_element()
            } else {
                let missing: Vec<&str> = ["gpu-box", "build-box"]
                    .iter()
                    .zip(boxes)
                    .filter(|(_, ok)| !ok)
                    .map(|(n, _)| *n)
                    .collect();
                let (key, name) = (a.key, a.name);
                btn_sm(
                    BtnKind::Default,
                    &format!("Install on {}", missing.join(" and ")),
                )
                .id(key)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let st = &mut this.pages.settings;
                    st.installed.insert(key);
                    if !st.on(key) && !st.flips.remove(key) {
                        st.flips.insert(key);
                    }
                    let extra = if key == "ag-gemini" {
                        " Add a Google AI key to use it."
                    } else {
                        ""
                    };
                    toast::push(this, format!("{name} installed on every box.{extra}"));
                    cx.notify();
                }))
                .into_any_element()
            };
            agc(
                agi(a.ic, a.bg, a.fg, 36.),
                a.name,
                Some(a.mk),
                Some(sub),
                a.auth,
                right,
            )
        })
        .collect();
    rows.push(agc(
        agi("+", 0x1F1F1F, INK, 36.),
        "Custom agent",
        None,
        None,
        "Any command-line agent that takes a prompt and edits files. Mellifer adds checkpoints, the broker and budgets around it.",
        say(
            btn_sm(BtnKind::Default, "Add…"),
            "set-add-custom",
            "Point Mellifer at the command, for example: aider --yes. It runs inside a box like any other agent.",
            cx,
        ),
    ));
    let on_agents: Vec<&'static str> = ["Claude Code", "Codex"]
        .into_iter()
        .zip(["ag-claude", "ag-codex"])
        .filter(|(_, k)| st.on(k))
        .map(|(n, _)| n)
        .collect();
    let agent_opts: &[&'static str] = match on_agents.as_slice() {
        [_, _] => &["Claude Code", "Codex"],
        ["Codex"] => &["Codex"],
        _ => &["Claude Code"],
    };
    let agent_pick = st.agent.min(on_agents.len().saturating_sub(1));
    let models: &'static [&'static str] = if on_agents.get(agent_pick) == Some(&"Codex") {
        &MODELS_CODEX
    } else {
        &MODELS_CLAUDE
    };
    let keyr = |n: &'static str, r: &str, m: &str, u: &str, cx: &mut Context<MainView>| {
        div()
            .flex()
            .items_center()
            .gap(px(14.))
            .py(px(12.))
            .px(px(14.))
            .mt(px(8.))
            .border_1()
            .border_color(c(LINE))
            .rounded(rd(11.))
            .bg(c(RAI))
            .child(
                text(n.to_string(), 14., INK)
                    .font_weight(FontWeight::MEDIUM)
                    .w(px(90.)),
            )
            .child(text(r.to_string(), 13.5, INK2).font_family(mono()))
            .child(text(m.to_string(), 13.5, DIM).font_family(mono()))
            .child(div().flex_1())
            .child(text(u.to_string(), 13., MUTE))
            .child(say(
                btn_sm(BtnKind::Default, "Rotate"),
                ("set-rotate", n.len()),
                format!(
                    "{n} key rotated in the broker. Running agents pick it up on their next call."
                ),
                cx,
            ))
    };
    let loop_ctl = div()
        .flex()
        .items_center()
        .gap(px(10.))
        .when(st.on("loop"), |d| {
            d.child(sdrop(v, cx, "loopN", &LOOP_N, 1, 160.))
        })
        .child(tg(st, "loop", cx));
    div()
        .flex()
        .flex_col()
        .child(head_with(
            "Agents & models",
            "The coding agents Mellifer can run. Mellifer wraps each one with checkpoints, the broker and budgets.",
            div(),
        ))
        .child(h3("Available agents"))
        .child(scard(rows))
        .child(h3("Defaults for new agents"))
        .child(scard(vec![
            srow(
                "Default agent",
                None,
                seg("set-agent", agent_opts, agent_pick, 20., cx, |v, i| {
                    v.pages.settings.agent = i
                }),
            ),
            srow(
                "Default model",
                None,
                sdrop(
                    v,
                    cx,
                    if models.len() == 1 { "model-codex" } else { "model" },
                    models,
                    0,
                    150.,
                ),
            ),
            srow(
                "Default effort",
                Some("Higher effort thinks longer and costs more per turn."),
                sdrop(v, cx, "effort", &EFFORT, 3, 170.),
            ),
            srow(
                "Budget per session",
                Some("The agent pauses and asks you when it reaches this."),
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(text("$", 14., MUTE))
                    .child(field("5.00", 90., true)),
            ),
            srow(
                "Stop loops",
                Some("Pause an agent that repeats the same step, and suggest a rewind."),
                loop_ctl,
            ),
            srow(
                "Checkpoint every tool call",
                Some("Needed for rewind and fork. Uses copy-on-write, so it costs almost no disk."),
                tg(st, "cp", cx),
            ),
            srow(
                "Swarm size",
                Some("How many scouts a new swarm starts with."),
                slider(0.5, "5"),
            ),
        ]))
        .child(h3("Provider keys"))
        .child(lead2(
            "Stored in the broker. Agents use them through it and never see the value.",
        ).mt(px(0.)).mb(px(10.)))
        .child(keyr("Anthropic", "mellifer://anthropic", "sk-ant-…3f2a", "used 2 min ago", cx))
        .child(keyr("OpenAI", "mellifer://openai", "sk-…9c1d", "used 14 min ago", cx))
}

/// One crew as a settings row: name, repo and proof command, and its model.
#[derive(Debug, Clone, PartialEq)]
struct CrewRow {
    name: String,
    detail: String,
    model: String,
}

fn crew_rows(s: &StatusResult) -> Vec<CrewRow> {
    s.crews
        .iter()
        .map(|cv| {
            let cr = &cv.crew;
            let mut detail = mellifer_sys::tilde(&cr.repo);
            detail.push_str(" · test: ");
            detail.push_str(cr.test_cmd.as_deref().unwrap_or("none"));
            detail.push_str(&format!(" · {} at once", cr.max_parallel));
            CrewRow {
                name: cr.name.clone(),
                detail,
                model: cr.model.clone().unwrap_or_else(|| "default model".into()),
            }
        })
        .collect()
}

fn policies(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let st = &v.pages.settings;
    let rule = |t: &str, s: &str, right: AnyElement| {
        div()
            .flex()
            .items_center()
            .gap(px(14.))
            .py(px(13.))
            .px(px(16.))
            .mt(px(8.))
            .border_1()
            .border_color(c(LINE))
            .rounded(rd(11.))
            .bg(c(RAI))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(text(t.to_string(), 14., INK))
                    .child(
                        text(s.to_string(), 12.5, MUTE)
                            .font_family(mono())
                            .mt(px(3.)),
                    ),
            )
            .child(right)
    };
    if !v.model.demo {
        let sb = mellifer_sys::LOCAL_SANDBOX;
        let rules = [
            (
                "Leads are read-only",
                if sb {
                    "Read, Glob, Grep, git ls-files/status · no edits"
                } else {
                    "Read, Glob, Grep · no commands, no edits"
                },
            ),
            (
                "Workers stay in their worktree",
                if sb {
                    "sandboxed · no unsandboxed retry"
                } else {
                    "sandboxed on boxes · claude has no sandbox on this computer"
                },
            ),
            (
                "No pushing from a run",
                "git push, gh, checkout, switch, worktree denied",
            ),
            (
                "Retry a failed task once",
                "two failures in a row stop the goal",
            ),
            (
                if sb {
                    "Test commands never run unsandboxed"
                } else {
                    "Test commands run with your own access"
                },
                if sb {
                    "sandbox-exec · loopback only · no ~ secrets"
                } else {
                    "no sandbox for them on this computer"
                },
            ),
        ];
        return div()
            .flex()
            .flex_col()
            .child(head_with(
                "Policies",
                "The rules every crew runs under. They are built in; only the budget is yours to set.",
                btn_sm(BtnKind::Default, "See the sandbox")
                    .id("pol-sandbox")
                    .cursor_pointer()
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.go(Page::Access, cx)),
                    ),
            ))
            .child(rule(
                "Budgets",
                "warn at 80% · pause the goal at 100%",
                btn_sm(BtnKind::Default, "Set per crew")
                    .id("pol-budget")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.pages.settings.sec = Sec::Agents;
                        this.inputs
                            .search
                            .update(cx, |i, cx| i.set_value("", window, cx));
                        cx.notify();
                    }))
                    .into_any_element(),
            ))
            .children(rules.iter().map(|(t, s)| {
                rule(t, s, pill_tone("Built in", Tone::Mute).into_any_element())
            }));
    }
    let pol = [
        "# .mellifer/policy.yaml",
        "egress:",
        "  allow:",
        "    - registry.npmjs.org",
        "    - github.com/acme/*",
        "secrets:",
        "  stripe-test:",
        "    hosts: [api.stripe.com]",
        "    methods: [POST]",
        "    paths: [/v1/checkout/*]",
        "    approve: once",
        "  aws-prod:",
        "    approve: two people",
        "paths:",
        "  deny_write: [infra/prod/**]",
    ];
    let mut out = div()
        .flex()
        .flex_col()
        .child(head_with(
            "Policies",
            "Rules that decide for you, so you're asked less. They live in .mellifer/policy.yaml and change through review.",
            btn_sm(BtnKind::Default, "View policy.yaml")
                .id("pol-yaml")
                .cursor_pointer()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.pages.settings.yaml = !this.pages.settings.yaml;
                    cx.notify();
                })),
        ));
    for (t, s, k) in RULES {
        out = out.child(rule(t, s, tg(st, k, cx).into_any_element()));
    }
    if st.yaml {
        out = out.child(code(&pol).mt(px(14.)));
    }
    out
}

fn notif(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let st = &v.pages.settings;
    div()
        .flex()
        .flex_col()
        .child(h2("Notifications"))
        .child(lead2("When an agent needs you and you aren't looking."))
        .child(h3("Send to").mt(px(12.)))
        .child(scard(vec![
            srow("Desktop", None, tg(st, "nDesk", cx)),
            srow(
                "Phone",
                Some("Through the web app. Add it to your home screen once."),
                tg(st, "nPhone", cx),
            ),
            srow(
                "Slack",
                Some("Posts to #eng-agents with Approve and Deny buttons."),
                tg(st, "nSlack", cx),
            ),
            srow("Email", None, tg(st, "nEmail", cx)),
        ]))
        .child(h3("When"))
        .child(scard(vec![
            srow(
                "Wait before notifying",
                Some("Skips requests you answer while you are already in the app."),
                sdrop(v, cx, "nWait", &N_WAIT, 0, 180.),
            ),
            srow(
                "Quiet hours",
                Some("22:00 to 08:00. Agents keep working and wait for you."),
                tg(st, "quiet", cx),
            ),
            srow(
                "Morning digest",
                Some("A summary at 09:00 of what finished overnight."),
                tg(st, "digest", cx),
            ),
            srow("When an agent finishes", None, tg(st, "nDone", cx)),
        ]))
}

fn live_dot(color: u32) -> Div {
    div().size(px(8.)).rounded_full().bg(c(color)).flex_none()
}

#[allow(clippy::too_many_arguments)]
fn bxc(
    dot: u32,
    name: &str,
    version: &str,
    right: &str,
    spec: [(&str, String); 4],
    net: &str,
    tail: Option<Div>,
) -> Div {
    div()
        .mt(px(14.))
        .py(px(18.))
        .px(px(20.))
        .border_1()
        .border_color(c(LINE))
        .rounded(rd(14.))
        .bg(c(RAI))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(live_dot(dot))
                .child(
                    text(name.to_string(), 15., INK)
                        .font_family(mono())
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(tag(version.to_string()))
                .child(div().flex_1())
                .child(text(right.to_string(), 13., MUTE).font_family(mono())),
        )
        .child(
            div()
                .flex()
                .gap(px(12.))
                .mt(px(14.))
                .children(spec.into_iter().map(|(k, v)| {
                    div()
                        .flex_1()
                        .flex_basis(px(0.))
                        .min_w_0()
                        .bg(c(WELL))
                        .rounded(rd(10.))
                        .py(px(10.))
                        .px(px(12.))
                        .flex()
                        .flex_col()
                        .child(text(k.to_string(), 12.5, MUTE))
                        .child(text(v, 13.5, INK).font_family(mono()).mt(px(3.)))
                })),
        )
        .child(
            text(net.to_string(), 13., MUTE)
                .font_family(mono())
                .mt(px(12.)),
        )
        .when_some(tail, |d, t| d.child(t.pb(px(0.))))
}

fn boxes_demo(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let st = &v.pages.settings;
    let max_row = |n: u32| {
        srow(
            "Max agents at once",
            Some("Extra agents wait in a queue. Each agent gets a fair CPU share."),
            slider((n as f32 - 1.) / 15., n.to_string()),
        )
    };
    div()
        .flex()
        .flex_col()
        .child(head_with(
            "Box defaults",
            "The machines your agents run on. Keys stay in the broker, never on a box.",
            div()
                .flex()
                .gap(px(8.))
                .child(
                    btn_sm(BtnKind::Default, "Rent or manage boxes")
                        .id("set-rent")
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.go(super::Page::Boxes, cx)
                        })),
                )
                .child(say(
                    btn_sm(BtnKind::Primary, "Connect a box"),
                    "set-connect-box",
                    "Paired. The new box shows up once its health check passes.",
                    cx,
                )),
        ))
        .child(bxc(
            SAGE,
            "gpu-box",
            "melliferd 0.4.2",
            "41 ms",
            [
                ("GPU", "A100 80 GB".into()),
                ("CPU and memory", "32 vCPU · 128 GB".into()),
                ("Load now", "62%".into()),
                ("Agents running", "1 of 8".into()),
            ],
            "Tailscale · gpu-box.tail3f2.ts.net",
            Some(max_row(8)),
        ))
        .child(bxc(
            SAGE,
            "build-box",
            "melliferd 0.4.2",
            "63 ms",
            [
                ("GPU", "none".into()),
                ("CPU and memory", "16 vCPU · 64 GB".into()),
                ("Load now", "20%".into()),
                ("Agents running", "1 of 4".into()),
            ],
            "WireGuard · 10.8.0.4",
            Some(max_row(4)),
        ))
        .child(h3("All boxes"))
        .child(scard(vec![
            srow(
                "Pause idle agents after",
                Some("A paused agent keeps its worktree and resumes where it stopped."),
                sdrop(v, cx, "idle", &IDLE, 1, 150.),
            ),
            srow(
                "Warm environment snapshots",
                Some(
                    "Keep installed dependencies between sessions so new agents start in seconds.",
                ),
                tg(st, "snap", cx),
            ),
        ]))
}

fn boxes_live(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let mut out = div().flex().flex_col().child(head_with(
        "Boxes",
        "The machines your crews run on: this computer, and any box it reaches with your own ssh.",
        div()
            .flex()
            .gap(px(8.))
            .child(
                btn_sm(BtnKind::Default, "Rent or manage boxes")
                    .id("set-rent")
                    .cursor_pointer()
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.go(super::Page::Boxes, cx)),
                    ),
            )
            .child(
                btn_sm(BtnKind::Primary, "Connect your own")
                    .id("set-connect-box")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        if this.pages.boxes.connect_open {
                            this.pages.boxes.connect_open = false;
                            this.close_overlay(window, cx);
                        } else {
                            super::boxes::open_connect(this, window, cx);
                        }
                        cx.notify();
                    })),
            ),
    ));
    let Some(s) = v.model.live.as_deref() else {
        return out.child(offline(v, cx));
    };
    ask_crews(v);
    if v.pages.boxes.connect_open {
        out = out.child(super::connect::connect_panel(v, cx).mt(px(14.)));
    }
    let max: u32 = s.crews.iter().map(|c| c.crew.max_parallel).sum();
    out = out.child(bxc(
        GOOD,
        &s.hostname,
        &format!("Mellifer's background service {}", s.version),
        mellifer_sys::THIS_MACHINE,
        [
            ("Runs now", format!("{} of {max}", s.running)),
            ("Queued", s.queued.to_string()),
            ("Crews", s.crews.len().to_string()),
            (
                "Keep awake",
                if s.keeping_awake {
                    "on".into()
                } else {
                    "off".into()
                },
            ),
        ],
        &mellifer_sys::tilde(&mellifer_protocol::socket_path()),
        None,
    ));
    let fleet = v.model.fleet.clone().unwrap_or_default();
    for fb in &fleet.boxes {
        let b = &fb.view;
        let ver = |x: &Option<String>| {
            x.as_deref()
                .map(super::boxes::short_version)
                .unwrap_or_else(|| "missing".into())
        };
        let (git, claude, codex) = match &b.check {
            Some(c) if c.reachable => (ver(&c.git), ver(&c.claude), ver(&c.codex)),
            _ => ("?".into(), "?".into(), "?".into()),
        };
        let dot = match b.health {
            _ if fb.installing() => AMB,
            BoxHealth::Ok => GOOD,
            BoxHealth::Failing => RED,
            BoxHealth::Unknown => DIM,
        };
        let card = bxc(
            dot,
            &b.name,
            if fb.rented() { "rented" } else { "your own" },
            &fb.meta(),
            [
                ("Agents running", b.running.to_string()),
                ("git", git),
                ("claude", claude),
                ("codex", codex),
            ],
            &format!("ssh {}", b.destination),
            None,
        );
        // The Boxes page has the checks, ports and release for each box.
        out = out.child(
            card.id(SharedString::from(format!("set-box-{}", b.name)))
                .cursor_pointer()
                .hover(|h| h.border_color(c(LINE2)))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.go(Page::Boxes, cx))),
        );
    }
    out = out.child(h3("Where workers run"));
    if s.crews.is_empty() {
        return out.child(
            super::empty_with(
                "No crews yet",
                "Set one up to give these machines work.",
                v.first_crew_button(cx),
            )
            .min_h(px(160.)),
        );
    }
    let boxes: Vec<String> = fleet.boxes.iter().map(|b| b.view.name.clone()).collect();
    let rows = s
        .crews
        .iter()
        .map(|cv| {
            // The answer to the last change is newer than the last status.
            let (on, mode) = match crew_info(&v.model.replies, &cv.crew.name, "place") {
                Some(i) => (i.boxes, i.run_mode),
                None => fleet
                    .crew_boxes
                    .get(&cv.crew.id)
                    .map(|cb| (cb.boxes.clone(), cb.run_mode))
                    .unwrap_or_default(),
            };
            place_row(v, &cv.crew, &boxes, on, mode, cx)
        })
        .collect();
    out.child(scard(rows))
}

fn integ(demo: bool, cx: &mut Context<MainView>) -> Div {
    let ic2 = |name: &'static str| {
        div()
            .size(px(36.))
            .flex_none()
            .rounded(rd(9.))
            .bg(c(RAI))
            .border_1()
            .border_color(c(LINE))
            .flex()
            .items_center()
            .justify_center()
            .child(icon(name, 17., INK2))
    };
    let row = |ic: &'static str, n: &str, desc: &str, b: gpui::Stateful<Div>| {
        div()
            .flex()
            .items_center()
            .gap(px(24.))
            .child(ic2(ic))
            .child(srow(n.to_string(), Some(desc), b).flex_1().min_w_0())
    };
    let rows = if demo {
        vec![
            row(
                "github",
                "GitHub",
                "Pull requests, checks and merge train for acme/*",
                say(
                    btn_sm(BtnKind::Ghost, "✓ Connected"),
                    "int-gh",
                    "GitHub is connected to acme",
                    cx,
                ),
            ),
            row(
                "slack",
                "Slack",
                "Approve and deny from #eng-agents",
                say(
                    btn_sm(BtnKind::Default, "Connect"),
                    "int-slack",
                    "Opens Slack to authorize Mellifer",
                    cx,
                ),
            ),
            row(
                "linear",
                "Linear",
                "Start agents from issues, post results back",
                say(
                    btn_sm(BtnKind::Default, "Connect"),
                    "int-linear",
                    "Opens Linear to authorize Mellifer",
                    cx,
                ),
            ),
            row(
                "import",
                "Conductor",
                "Import sessions and worktrees you already have",
                say(
                    btn_sm(BtnKind::Default, "Import…"),
                    "int-conductor",
                    "Found 16 Conductor worktrees. Pick which to import from the sidebar.",
                    cx,
                ),
            ),
        ]
    } else {
        vec![row(
            "github",
            "GitHub",
            "Pushes goal branches and opens pull requests with your own gh sign-in.",
            btn_sm(BtnKind::Default, "See pull requests")
                .id("int-gh")
                .cursor_pointer()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.go(Page::Ship, cx))),
        )]
    };
    div()
        .flex()
        .flex_col()
        .child(h2("Integrations"))
        .child(lead2(
            "Where Mellifer reads work from and sends results to.",
        ))
        .child(scard(rows))
}

fn cli_demo(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let st = &v.pages.settings;
    div()
        .flex()
        .flex_col()
        .child(h2("CLI & automations"))
        .child(lead2(
            "Anything you can do in Mellifer, an agent can do from its terminal with the mellifer CLI. Every call goes through your policies and shows in the audit log.",
        ).mb(px(0.)))
        .child(code(&[
            "# start a worker in its own worktree and box",
            "$ mellifer session new \"write tests for cursor edge cases\" --repo api-server --box gpu-box",
            "# spin up a swarm from the current checkpoint",
            "$ mellifer swarm --scouts 5 --cap 5 --stop-when tests-pass",
            "# check its own work in a browser or on a phone simulator",
            "$ mellifer browser open :3000/pricing --screenshot",
            "$ mellifer device ios --open :3000 --tap \"Choose Team\"",
            "# ship",
            "$ mellifer pr draft --proof tests,screenshots",
            "# ask another bot, or put work on a schedule",
            "$ mellifer ask flaky-bot \"orders export test failed twice on main\"",
            "$ mellifer schedule \"0 2 * * *\" \"bump dependencies\" --bot deps-bot",
        ]))
        .child(scard(vec![
            srow(
                "Agents can use the CLI",
                Some("Lets agents start workers, open the browser and draft pull requests."),
                tg(st, "cliOn", cx),
            ),
            srow(
                "Workers an agent can start",
                Some("Per session, on top of your box limits."),
                sdrop(v, cx, "cliW", &CLI_W, 1, 70.),
            ),
            srow(
                "Agents can schedule automations",
                Some("New schedules from an agent wait for your approval."),
                tg(st, "cliSch", cx),
            ),
            srow(
                "Computer use",
                Some("When there is no CLI or API, agents can see and drive desktop apps on a box."),
                tg(st, "cliCu", cx),
            ),
        ]))
        .child(h3("Automations"))
        .child(scard({
            let mut rows: Vec<Div> = AUTOS
                .iter()
                .map(|(n, when, wh, bot, next, k)| {
                    let next = if st.on(k) {
                        if *next == "paused" { "on schedule" } else { next }
                    } else {
                        "paused"
                    };
                    srow(
                        n.to_string(),
                        Some(&format!("{when} · {wh} · runs as {bot} · next: {next}")),
                        tg(st, k, cx),
                    )
                })
                .collect();
            if st.new_autos > 0 {
                let next = if st.on("autoNew") { "Fri 16:00" } else { "paused" };
                rows.push(srow(
                    "Weekly dead code sweep",
                    Some(&format!(
                        "Fridays at 16:00 · web · runs as a11y-bot · next: {next}"
                    )),
                    tg(st, "autoNew", cx),
                ));
            }
            rows
        }))
        .child(
            div().mt(px(12.)).flex().child(
                btn_sm(BtnKind::Default, "New automation")
                    .id("set-auto-new")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.pages.settings.new_autos += 1;
                        toast::push(this, "Automation added");
                        cx.notify();
                    })),
            ),
        )
}

fn team_demo(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let st = &v.pages.settings;
    let members = [
        ("Alek", "alek@acme.dev", "Owner", "active"),
        ("Mira", "mira@acme.dev", "Admin", "active"),
        ("Jonas", "jonas@acme.dev", "Member", "active"),
        ("Sara", "sara@acme.dev", "Member", "inactive this month"),
    ];
    let tile = |k: &str, val: &str, vs: f32, s: Option<&str>| {
        div()
            .flex_1()
            .flex_basis(px(0.))
            .min_w_0()
            .bg(c(RAI))
            .rounded(rd(14.))
            .py(px(16.))
            .px(px(18.))
            .flex()
            .flex_col()
            .child(text(k.to_string(), 13.5, MUTE))
            .child(
                text(val.to_string(), vs, INK)
                    .font_weight(FontWeight::SEMIBOLD)
                    .mt(px(4.)),
            )
            .when_some(s, |d, s| d.child(text(s.to_string(), 13., MUTE).mt(px(2.))))
    };
    div()
        .flex()
        .flex_col()
        .child(h2("Team & billing"))
        .child(lead2("Team plan · $45 for each person active this month."))
        .child(
            div()
                .flex()
                .gap(px(12.))
                .child(tile("Active this month", "3 of 4", 28., None))
                .child(tile(
                    "This month's bill",
                    "$135",
                    28.,
                    Some("plus cloud boxes at cost + 30%"),
                ))
                .child(tile("Next invoice", "Jan 1", 22., None)),
        )
        .child(h3("Members"))
        .children(
            members
                .iter()
                .map(|(n, e, r, s)| (n.to_string(), e.to_string(), *r, *s))
                .chain(super::team::invited_list(v).iter().map(|e| {
                    let local = e.split('@').next().unwrap_or(e);
                    let mut n: String =
                        local.chars().take(1).flat_map(char::to_uppercase).collect();
                    n.extend(local.chars().skip(1));
                    (n, e.clone(), "Member", "invited")
                }))
                .map(|(n, e, r, s)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .py(px(11.))
                        .border_b_1()
                        .border_color(c(LINE))
                        .child(avatar(n.chars().take(1).collect::<String>(), 30., false))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .child(text(n.to_string(), 14., INK))
                                .child(text(e.to_string(), 13., MUTE)),
                        )
                        .child(div().flex_1())
                        .child(text(s.to_string(), 13., MUTE))
                        .child(
                            div()
                                .w(px(70.))
                                .flex()
                                .justify_center()
                                .child(tag(r.to_string())),
                        )
                }),
        )
        .child(
            div()
                .flex()
                .gap(px(8.))
                .mt(px(14.))
                .child(super::team::invite_row(v, cx).flex_1()),
        )
        .child(h3("Security"))
        .child(scard(vec![
            srow(
                "Single sign-on",
                Some("Okta · members sign in through your identity provider."),
                tg(st, "sso", cx),
            ),
            srow(
                "Audit log",
                Some("Every approval, rewind and secret use, exportable."),
                say(
                    btn_sm(BtnKind::Default, "Export CSV"),
                    "set-audit-csv",
                    "Audit log exported",
                    cx,
                ),
            ),
        ]))
}

fn plc(swatch: Option<&[u32]>, name: &str, desc: &str, foot: &str, b: impl IntoElement) -> Div {
    div()
        .flex_1()
        .flex_basis(px(0.))
        .min_w_0()
        .bg(c(RAI))
        .border_1()
        .border_color(c(LINE))
        .rounded(rd(14.))
        .p(px(14.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .when_some(swatch, |d, sw| {
            d.child(
                div()
                    .h(px(54.))
                    .rounded(rd(9.))
                    .border_1()
                    .border_color(c(LINE2))
                    .overflow_hidden()
                    .flex()
                    .children(sw.iter().map(|col| div().flex_1().h_full().bg(raw(*col)))),
            )
        })
        .child(text(name.to_string(), 14.5, INK).font_weight(FontWeight::SEMIBOLD))
        .child(text(desc.to_string(), 13., MUTE).line_height(ts(19.)))
        .child(
            div()
                .mt_auto()
                .flex()
                .items_center()
                .child(text(foot.to_string(), 12.5, DIM))
                .child(div().flex_1())
                .child(b),
        )
}

/// `.plg`: three columns, padded with empty cells.
fn plg(cards: Vec<Div>) -> Div {
    let n = cards.len();
    let mut row = div().flex().gap(px(12.)).mb(px(26.)).children(cards);
    for _ in n..3 {
        row = row.child(div().flex_1().flex_basis(px(0.)));
    }
    row
}

fn plugins_demo(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let st = &v.pages.settings;
    let theme = |ix: usize, cx: &mut Context<MainView>| {
        let name = ["Midnight", "Hive"][ix];
        let wear = |v: &mut MainView, name: &str, cx: &mut Context<MainView>| {
            let r = looks::pick(name);
            rows::done(v, r, cx);
        };
        if prefs::BACKGROUND.is(name) {
            btn_sm(BtnKind::Ghost, "✓ In use")
                .id(("plg-th", ix))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    wear(this, "Black", cx);
                }))
        } else {
            btn_sm(BtnKind::Default, "Use theme")
                .id(("plg-th", ix))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    wear(this, name, cx);
                    toast::push(this, format!("{name} theme on"));
                }))
        }
    };
    // (name, installed by default)
    let plug = |name: &'static str, default: bool, cx: &mut Context<MainView>| {
        let on = default != st.plug_flips.contains(name);
        let b = if on {
            btn_sm(BtnKind::Default, "Remove")
        } else {
            btn_sm(BtnKind::Primary, "Install")
        };
        let foot = if on { "Installed" } else { "by the community" };
        let el = b.id(name).cursor_pointer().on_click(cx.listener(
            move |this, _: &ClickEvent, _, cx| {
                let f = &mut this.pages.settings.plug_flips;
                if !f.remove(name) {
                    f.insert(name);
                }
                if !on {
                    toast::push(this, format!("{name} installed"));
                }
                cx.notify();
            },
        ));
        (foot, el)
    };
    let (f1, b1) = plug("Sentry issues", true, cx);
    let (f2, b2) = plug("Postgres explorer", false, cx);
    let (f3, b3) = plug("Vim keys", false, cx);
    let (f4, b4) = plug("Rust analyzer", false, cx);
    div()
        .flex()
        .flex_col()
        .child(h2("Plugins & themes"))
        .child(lead2(
            "Themes, panels, editors and language tools from the community. A plugin is a folder with a plugin.json, so your team can write its own.",
        ))
        .child(h3("Themes").mt(px(12.)))
        .child(plg(vec![
            plc(Some(&[0x0A0D14, 0x151A25, 0x2B3444, 0xA7C9AE]), "Midnight", "A deep blue dark theme", "by the community", theme(0, cx)),
            plc(Some(&[0x0F0C08, 0x1C170F, 0x3A3021, 0xE8C27A]), "Hive", "Warm dark theme with honey accents", "by the community", theme(1, cx)),
        ]))
        .child(h3("Panels"))
        .child(plg(vec![
            plc(None, "Sentry issues", "See the errors behind a task next to the agent", f1, b1),
            plc(None, "Postgres explorer", "Browse tables on the box the agent uses", f2, b2),
        ]))
        .child(h3("Editors"))
        .child(plg(vec![plc(None, "Vim keys", "Vim motions in the editor and the composer", f3, b3)]))
        .child(h3("Languages"))
        .child(plg(vec![plc(None, "Rust analyzer", "Go to definition and inline errors for Rust", f4, b4)]))
}

type Keys = &'static [(&'static str, &'static [&'static str])];

/// The demo's list, from the prototype. The real one is in shortcuts.rs.
fn keys() -> Div {
    keys_list(&[
        (
            "Everywhere",
            &[
                ("Command palette", &[mellifer_ui::PALETTE_KEY]),
                ("New agent", &["C"]),
                ("Tasks · Ship · Audit", &["G I", "G S", "G L"]),
                ("Dictate", &["Ctrl Space"]),
                ("This list", &["?"]),
                ("Next session that needs you", &["N"]),
            ],
        ),
        (
            "Agent views",
            &[
                ("Next view", &["V"]),
                ("Session", &["G C"]),
                ("Project board", &["G P"]),
                ("Goals", &["G O"]),
                ("Swarm", &["G W"]),
                ("", &[]),
                ("Go to Review", &["G R"]),
                ("Go to Sessions", &["G S"]),
                ("Go to Usage", &["G U"]),
            ],
        ),
        (
            "Decision cards, inside a session",
            &[
                ("Approve (hold)", &["A"]),
                ("Deny a request", &["D"]),
                ("Dismiss, keep it as is", &["X"]),
                ("Rewind and try again", &["R"]),
            ],
        ),
        (
            "Review",
            &[
                ("Approve", &["→"]),
                ("Send back", &["←"]),
                ("Open every change", &["↑"]),
                ("Step changes", &["J K"]),
            ],
        ),
    ])
}

fn keys_list(groups: &[(&'static str, Keys)]) -> Div {
    let r = |t: &str, ks: &[&str]| {
        div()
            .flex_1()
            .flex_basis(px(0.))
            .min_w_0()
            .h(px(32.))
            .flex()
            .items_center()
            .gap(px(4.))
            .border_b_1()
            .border_color(c(LINE))
            .child(text(t.to_string(), 14., INK2).flex_1())
            .children(ks.iter().map(|k| kbd(k.to_string())))
    };
    let mut out = div()
        .flex()
        .flex_col()
        .child(h2("Keyboard shortcuts"))
        .child(lead2("They work whenever you aren't typing. Esc leaves a text box.").mb(px(0.)));
    for (h, rows) in groups {
        out = out.child(
            text(*h, 13., MUTE)
                .font_weight(FontWeight::MEDIUM)
                .mt(px(14.))
                .mb(px(2.)),
        );
        for pair in rows.chunks(2) {
            let mut line = div().flex().gap(px(32.)).mb(px(6.));
            for (t, ks) in pair {
                line = line.child(r(t, ks));
            }
            if pair.len() == 1 {
                line = line.child(div().flex_1().flex_basis(px(0.)));
            }
            out = out.child(line);
        }
    }
    out
}

/// Live: do the `ix`th step of [`live_start`].
fn start_step(v: &mut MainView, ix: usize, window: &mut gpui::Window, cx: &mut Context<MainView>) {
    match ix {
        0 => v.go(super::Page::Start, cx),
        1 => v.new_chat(window, cx),
        2 => v.new_terminal_here(window, cx),
        _ => {
            // One that has no chat yet: those never used come last.
            let (on, _) = v.agents_at("");
            let mut chats = on.iter().rev().filter(|a| a.agent.can.chat);
            match chats.next() {
                Some(a) => {
                    v.chat_agent = a.agent.id.into();
                    v.new_chat(window, cx);
                }
                None => {
                    v.agents.more = true;
                    v.pages.settings.sec = Sec::Agents;
                    cx.notify();
                }
            }
        }
    }
}

fn start(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let demo = v.model.demo;
    let items = getting_started(v);
    let done = items.iter().filter(|x| x.1).count();
    div()
        .flex()
        .flex_col()
        .child(h2("Getting started"))
        .child(lead2(format!(
            "{done} of {} done. Each one unlocks a bit more of Mellifer.",
            items.len()
        )))
        .child(scard(
            items
                .iter()
                .enumerate()
                .map(|(ix, (t, d))| {
                    let row = div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .py(px(10.))
                        .child(
                            div()
                                .size(px(20.))
                                .flex_none()
                                .rounded_full()
                                .border(px(1.5))
                                .border_color(c(if *d { SAGEB } else { BORDER_HOLD }))
                                .when(*d, |b| b.bg(c(SAGEB)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(*d, |b| b.child(icon("check-done", 11., SAGE))),
                        )
                        .child(text(t.to_string(), 13., if *d { MUTE } else { INK }));
                    if demo {
                        return row;
                    }
                    div().child(
                        row.id(("set-start", ix))
                            .cursor_pointer()
                            .child(div().flex_1())
                            .child(icon("chevron-right", 14., INK2))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                start_step(this, ix, window, cx)
                            })),
                    )
                })
                .collect(),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_finds_sections_by_name_and_contents() {
        assert!(matches(Sec::General, "", true));
        assert!(matches(Sec::General, "reduce motion", true));
        assert!(matches(Sec::Notif, "quiet", true));
        assert!(matches(Sec::Keys, "keyboard", true));
        assert!(!matches(Sec::Keys, "quiet", true));
        assert!(NAV.iter().all(|n| !matches(n.0, "zzz", true)));
        // Live: nothing that isn't there.
        assert!(matches(Sec::Agents, "codex", false));
        assert!(!matches(Sec::Notif, "", false));
        let quiet = NAV.iter().filter(|n| matches(n.0, "quiet", false));
        assert!(quiet.eq(NAV.iter().filter(|n| n.0 == Sec::Reach)));
        assert!(matches(Sec::Looks, "accent", false));
        assert!(!matches(Sec::General, "accent", false));
        assert!(matches(Sec::Chats, "ctrl+enter", false) || cfg!(target_os = "macos"));
        assert!(!matches(Sec::Looks, "", true));
        assert!(!matches(Sec::General, "workspace", false));
    }

    #[test]
    fn getting_started_follows_real_sessions() {
        let project = |kinds: &[&str]| {
            let sessions: Vec<_> = kinds
                .iter()
                .enumerate()
                .map(|(i, k)| {
                    json!({"id": i, "project_id": 1, "kind": k, "title": "t", "state": "idle",
                        "created_at": 0, "updated_at": 0})
                })
                .collect();
            serde_json::from_value::<mellifer_protocol::ProjectView>(
                json!({"id": 1, "name": "shop", "path": "/shop", "sessions": sessions}),
            )
            .unwrap()
        };
        let done = |p: &[mellifer_protocol::ProjectView]| -> Vec<bool> {
            live_start(p, false).iter().map(|x| x.1).collect()
        };
        assert_eq!(done(&[]), [false; 4]);
        assert_eq!(done(&[project(&[])]), [true, false, false, false]);
        assert_eq!(done(&[project(&["codex"])]), [true, true, false, false]);
        assert_eq!(
            done(&[project(&["claude", "terminal"]), project(&["codex"])]),
            [true; 4]
        );
        // Brought in isn't written, and somebody who is used to it all isn't
        // shown first steps.
        assert!(!live_start(&[project(&["codex"])], true)[1].1);
        assert!(!at_home(&[project(&["claude"; 4])]));
        assert!(at_home(&[project(&["claude"; 5])]));
    }

    #[test]
    fn crew_answers_beat_the_list_and_errors_beat_success() {
        let crew = |agent: &str| {
            json!({"id": 1, "name": "web", "repo": "/r", "test_cmd": null, "checkin_minutes": 60,
                "max_parallel": 3, "default_budget_usd": 10.0, "model": null, "created_at": 0,
                "agent": agent})
        };
        let agent_of = |r: &Replies, n: &str| crew_info(r, n, "agent").map(|i| i.agent);
        let mut r = Replies::new();
        assert_eq!(agent_of(&r, "web"), None);
        assert!(crew_note(&r, "web", &F_AGENTS).is_none());
        r.insert(T_CREWS.into(), Reply::Ok(json!([crew("claude")])));
        assert_eq!(agent_of(&r, "web"), Some(Agent::Claude));
        r.insert(crew_tag("web", "agent"), Reply::Ok(crew("codex")));
        assert_eq!(agent_of(&r, "web"), Some(Agent::Codex));
        assert_eq!(agent_of(&r, "api"), None);
        let note = |r: &Replies| crew_note(r, "web", &F_AGENTS).unwrap();
        assert_eq!(note(&r), ("Saved".into(), false));
        r.insert(crew_tag("web", "budget"), Reply::Pending);
        assert_eq!(note(&r), ("Saving…".into(), false));
        r.insert(crew_tag("web", "text"), Reply::Err("no".into()));
        assert_eq!(note(&r), ("Not saved: no".into(), true));
    }

    #[test]
    fn picker_values_keep_the_current_one() {
        assert_eq!(with_current(&[1, 2, 4], 3), [1, 2, 3, 4]);
        assert_eq!(with_current(&[1, 2, 4], 2), [1, 2, 4]);
        assert_eq!(every(240), "Every 4 hours");
        assert_eq!(every(45), "Every 45 minutes");
        assert_eq!(dollars(1000), "$10");
        assert_eq!(dollars(250), "$2.50");
    }

    #[test]
    fn placing_says_what_is_missing() {
        assert!(place_problem(RunMode::Local, 0, 0, true).is_none());
        assert!(place_problem(RunMode::Box, 1, 1, false).is_none());
        assert!(place_problem(RunMode::Box, 0, 1, true).is_some());
        assert!(place_problem(RunMode::Box, 0, 1, false).is_some());
        assert!(place_problem(RunMode::Local, 1, 1, false).is_some());
        let none = place_problem(RunMode::Local, 0, 0, false).unwrap();
        assert!(none.contains("your own access") && none.contains("Add a box"));
    }

    #[test]
    fn commands_copy_without_their_prompt() {
        assert_eq!(command("$ mellifer status"), Some("mellifer status"));
        assert_eq!(command("> /mellifer:crew x"), Some("/mellifer:crew x"));
        assert_eq!(command("# a comment"), None);
    }

    #[test]
    fn toggles_say_what_changed() {
        assert_eq!(toggle_toast("ag-codex", false), "Codex turned off");
        assert_eq!(
            toggle_toast("rule3", true),
            "Turned on: infra/prod/** · opens a policy change for review"
        );
        assert_eq!(toggle_toast("auto0", false), "Bump dependencies paused");
        assert_eq!(toggle_toast("quiet", true), "Saved");
    }

    #[test]
    fn zoom_steps_and_stops_at_the_ends() {
        assert_eq!(step_zoom(90, 1), 95);
        assert_eq!(step_zoom(90, -1), 85);
        assert_eq!(step_zoom(70, -1), 70);
        assert_eq!(step_zoom(175, 1), 175);
        assert_eq!(step_zoom(150, 0), ZOOM_DEFAULT);
        // One set in the file goes on from there.
        assert_eq!(step_zoom(103, 1), 125);
        assert_eq!(i64::from(ZOOM_DEFAULT), prefs::ZOOM.num());
    }

    #[test]
    fn toggles_flip_from_their_defaults() {
        let mut st = State::default();
        assert!(st.on("nQuiet"));
        assert!(!st.on("nSlack"));
        st.flips.insert("nSlack");
        assert!(st.on("nSlack"));
    }
}
