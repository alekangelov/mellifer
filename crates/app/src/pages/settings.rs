//! The settings page. Reference: docs/screenshots/prototype-settings.png.
//!
//! Settings replaces the rail and the sidebar: it fills the whole card with
//! its own nav (260px) and the chosen section. Sections follow the
//! prototype's `renderSettings` / `secHTML`. Live, General, Agents & models,
//! Boxes and CLI & automations show what this Mellifer really has; the rest
//! keep the prototype's controls, which only change local state.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
    px,
};
use mellifer_protocol::StatusResult;
use mellifer_ui::{
    BtnKind, Tone, avatar, button, button_sm, c, color::*, icon, kbd, mono, pill_tone, tag, text,
};

use super::{drag_space, empty, say, seg, toggle};
use crate::toast;
use crate::view::MainView;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sec {
    #[default]
    General,
    Agents,
    Policies,
    Notif,
    Boxes,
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
    /// The theme from Plugins & themes, if one is on (demo).
    plug_theme: Option<usize>,
    /// Plugins installed or removed (demo), by name.
    plug_flips: HashSet<&'static str>,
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

/// Words from each section's rows, so the nav search finds a section by
/// what's in it as well as by its name.
fn keywords(sec: Sec) -> &'static str {
    match sec {
        Sec::General => {
            "workspace name theme dark light system open on launch show agent thinking reduce motion animation"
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
        Sec::Integ => "integrations github linear slack sentry",
        Sec::Cli => {
            "cli command line agents can use the cli workers schedule automations computer use crew plugin"
        }
        Sec::Team => "team billing members seats invite single sign-on sso audit log",
        Sec::Plugins => "plugins themes panels editors languages",
        Sec::Keys => "keyboard shortcuts keys",
        Sec::Start => "getting started",
    }
}

/// Does section `sec` match the nav search `q` (lower case, trimmed)?
fn matches(sec: Sec, q: &str) -> bool {
    q.is_empty() || label(sec).to_lowercase().contains(q) || keywords(sec).contains(q)
}

/// The prototype's `SET`, `RULES` and `AUTO` defaults.
fn default_on(k: &str) -> bool {
    !matches!(
        k,
        "rm" | "nSlack" | "nEmail" | "nDone" | "cliSch" | "auto3" | "ag-gemini" | "ag-opencode"
    )
}

impl State {
    fn on(&self, k: &'static str) -> bool {
        default_on(k) != self.flips.contains(k)
    }

    /// General › Reduce motion: pages stop animating.
    pub(crate) fn reduce_motion(&self) -> bool {
        self.on("rm")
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
        (w, 36.),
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
const NAV: [(Sec, &str, &str, &str); 10] = [
    (Sec::General, "General", "", "settings"),
    (Sec::Agents, "Agents & models", "Agents", "layers"),
    (Sec::Policies, "Policies", "Agents", "shield"),
    (Sec::Notif, "Notifications", "Agents", "bell"),
    (Sec::Boxes, "Boxes", "Connections", "server"),
    (Sec::Integ, "Integrations", "Connections", "integrations"),
    (Sec::Cli, "CLI & automations", "Connections", "terminal"),
    (Sec::Team, "Team & billing", "Workspace", "team"),
    (Sec::Plugins, "Plugins & themes", "Workspace", "puzzle"),
    (Sec::Keys, "Keyboard shortcuts", "Workspace", "keyboard"),
];

fn label(sec: Sec) -> &'static str {
    NAV.iter()
        .find(|n| n.0 == sec)
        .map(|n| n.1)
        .unwrap_or("Getting started")
}

/// Height of the strip above "Back to app" that leaves room for the macOS
/// traffic lights (12px from the window top, 14px tall); with the card's 8px
/// margin the Back row starts about 44px down.
const TRAFFIC_LIGHTS_H: f32 = 35.;

// ------------------------------------------------------------ page

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let st = &v.pages.settings;
    let q = v.inputs.search.read(cx).value().trim().to_lowercase();
    let hits: Vec<Sec> = NAV
        .iter()
        .map(|n| n.0)
        .chain([Sec::Start])
        .filter(|s| matches(*s, &q))
        .collect();
    // Searching shows the first matching section when the open one doesn't
    // match.
    let sec = if hits.contains(&st.sec) {
        st.sec
    } else {
        hits.first().copied().unwrap_or(st.sec)
    };
    let (done, total) = getting_started(v)
        .iter()
        .fold((0, 0), |(d, t), x| (d + usize::from(x.1), t + 1));

    // ---- nav
    let mut nav = div()
        .id("set-nav")
        .w(px(260.))
        .flex_none()
        .h_full()
        .border_r_1()
        .border_color(c(LINE))
        .pb(px(14.))
        .px(px(10.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .overflow_y_scroll()
        // There is no title bar: the traffic lights sit over this strip, so
        // it moves the window and pushes "Back to app" down to y≈44.
        .child(drag_space().flex_none().w_full().h(px(TRAFFIC_LIGHTS_H)))
        .child(
            div()
                .id("set-back")
                .h(px(36.))
                .flex_none()
                .px(px(12.))
                .mb(px(6.))
                .rounded(px(9.))
                .flex()
                .items_center()
                .cursor_pointer()
                .hover(|s| s.bg(c(RAI)))
                .child(text("← Back to app", 14., INK2).font_weight(FontWeight::MEDIUM))
                .on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.go(this.last_agent_view, cx)),
                ),
        )
        .child(
            super::text_box(v, &v.inputs.search)
                .h(px(38.))
                .flex_none()
                .mb(px(6.)),
        );
    let mut group = "";
    for (ix, (s, l, g, ic)) in NAV.iter().enumerate() {
        if !hits.contains(s) {
            continue;
        }
        if *g != group {
            group = g;
            nav = nav.child(
                text(*g, 12.5, DIM)
                    .font_weight(FontWeight::MEDIUM)
                    .pt(px(16.))
                    .px(px(12.))
                    .pb(px(6.)),
            );
        }
        nav = nav.child(
            nav_button(("set-sec", ix), *s, sec == *s, cx)
                .child(icon(ic, 16., if sec == *s { INK } else { INK2 }))
                .child(nav_label(l, sec == *s)),
        );
    }
    if hits.is_empty() {
        nav = nav.child(
            text("No settings match.", 13.5, DIM)
                .px(px(12.))
                .pt(px(10.)),
        );
    }
    nav = nav.when(hits.contains(&Sec::Start), |nav| {
        nav.child(
            div()
                .mt_auto()
                .border_t_1()
                .border_color(c(LINE))
                .pt(px(10.))
                .child(
                    nav_button(("set-sec", 99), Sec::Start, sec == Sec::Start, cx)
                        .child(super::spin(14., done as f32 / total.max(1) as f32))
                        .child(nav_label("Getting started", sec == Sec::Start))
                        .child(text(format!("{done}/{total}"), 12.5, DIM).font_family(mono())),
                ),
        )
    });

    // ---- content
    let topbar = div()
        .h(px(56.))
        .flex_none()
        .flex()
        .items_center()
        .px(px(24.))
        .border_b_1()
        .border_color(c(LINE))
        .child(
            div()
                .flex()
                .items_center()
                .child(text("Settings", 14., MUTE))
                .child(text("›", 14., DIM).mx(px(6.)))
                .child(text(label(sec), 14., INK).font_weight(FontWeight::MEDIUM)),
        )
        .child(drag_space())
        .child(
            button_sm(BtnKind::Ghost)
                .id("set-x")
                .cursor_pointer()
                .child("✕")
                .on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.go(this.last_agent_view, cx)),
                ),
        );

    let inner = section(v, sec, cx);
    let content = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(topbar)
        .child(
            div()
                .id("set-sc")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .pt(px(28.))
                .px(px(40.))
                .pb(px(60.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .w_full()
                        .max_w(px(820.))
                        .flex()
                        .flex_col()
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
        .h(px(36.))
        .flex_none()
        .px(px(12.))
        .rounded(px(9.))
        .flex()
        .items_center()
        .gap(px(10.))
        .cursor_pointer()
        .when(on, |d| d.bg(c(HI)))
        .when(!on, |d| d.hover(|h| h.bg(c(RAI))))
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.pages.settings.sec = s;
            // Picking a section ends the search, as in the prototype.
            this.inputs
                .search
                .update(cx, |i, cx| i.set_value("", window, cx));
            cx.notify();
        }))
}

fn nav_label(l: &str, on: bool) -> Div {
    text(l.to_string(), 14., if on { INK } else { INK2 })
        .when(on, |d| d.font_weight(FontWeight::MEDIUM))
        .whitespace_nowrap()
}

/// (item, done) for the Getting started list.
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
    live_start(v.model.live.as_deref(), &v.model.checkins)
}

fn live_start(
    live: Option<&StatusResult>,
    checkins: &[mellifer_core::CheckIn],
) -> Vec<(&'static str, bool)> {
    let crews = live.map(|s| s.crews.as_slice()).unwrap_or(&[]);
    let goals = || crews.iter().flat_map(|c| c.goals.iter());
    vec![
        ("Add a crew", !crews.is_empty()),
        ("Give a crew a goal", goals().next().is_some()),
        (
            "Get a pull request from a goal",
            goals().any(|g| g.goal.pr_url.is_some()),
        ),
        (
            "Talk to a crew in its chat",
            checkins
                .iter()
                .any(|c| c.author == mellifer_core::Author::You),
        ),
    ]
}

// ------------------------------------------------------------ parts

fn h2(t: impl Into<SharedString>) -> Div {
    text(t, 26., INK)
        .font_weight(FontWeight::SEMIBOLD)
        .mt(px(8.))
}

fn lead2(t: impl Into<SharedString>) -> Div {
    text(t, 14., MUTE)
        .mt(px(4.))
        .mb(px(18.))
        .line_height(px(21.))
}

fn h3(t: impl Into<SharedString>) -> Div {
    text(t, 15.5, INK)
        .font_weight(FontWeight::SEMIBOLD)
        .mt(px(30.))
        .mb(px(10.))
}

/// `.srow`: title, optional description, control on the right.
fn srow(t: impl Into<SharedString>, d: Option<&str>, ctl: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(24.))
        .py(px(15.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(text(t, 14.5, INK).font_weight(FontWeight::MEDIUM))
                .when_some(d, |e, d| {
                    e.child(
                        text(d.to_string(), 13.5, MUTE)
                            .mt(px(2.))
                            .line_height(px(20.)),
                    )
                }),
        )
        .child(ctl)
}

/// `.scard`: rows with hairlines between them.
fn scard(rows: Vec<Div>) -> Div {
    div()
        .flex()
        .flex_col()
        .border_1()
        .border_color(c(LINE))
        .rounded(px(14.))
        .px(px(20.))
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
        .h(px(36.))
        .flex_none()
        .px(px(12.))
        .rounded(px(9.))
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
        .rounded(px(12.))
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
                    .line_height(px(24.))
                    .whitespace_nowrap()
            };
            if l.starts_with('#') {
                line.child(t(l, DIM))
            } else if let Some(rest) = l.strip_prefix("$ ").or(l.strip_prefix("> ")) {
                line.child(t(&l[..1], SAGE))
                    .child(t(&format!(" {rest}"), 0xD6D6D0))
            } else {
                line.child(t(l, 0xD6D6D0))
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
                .child(
                    text(lead.to_string(), 14., MUTE)
                        .mt(px(4.))
                        .line_height(px(21.)),
                ),
        )
        .child(div().flex().gap(px(8.)).child(right))
}

fn btn(kind: BtnKind, t: &str) -> Div {
    button(kind).child(t.to_string())
}

fn btn_sm(kind: BtnKind, t: &str) -> Div {
    button_sm(kind).child(t.to_string())
}

// ------------------------------------------------------------ sections

fn section(v: &MainView, sec: Sec, cx: &mut Context<MainView>) -> Div {
    let demo = v.model.demo;
    match sec {
        Sec::General => general(v, cx),
        Sec::Agents if demo => agents_demo(v, cx),
        Sec::Agents => agents_live(v),
        Sec::Policies => policies(v, cx),
        Sec::Notif => notif(v, cx),
        Sec::Boxes if demo => boxes_demo(v, cx),
        Sec::Boxes => boxes_live(v, cx),
        Sec::Integ => integ(demo, cx),
        Sec::Cli if demo => cli_demo(v, cx),
        Sec::Cli => cli_live(),
        Sec::Team if demo => team_demo(v, cx),
        Sec::Team => div()
            .flex()
            .flex_col()
            .child(h2("Team & billing"))
            .child(lead2(
                "Mellifer is free and open source (MIT) and runs on this Mac. There is no account, team or bill.",
            ))
            .child(div().flex().min_h(px(260.)).child(empty(
                "Just you",
                "Each person runs Mellifer on their own machine, signed in to their own claude.",
            ))),
        Sec::Plugins if demo => plugins_demo(v, cx),
        Sec::Plugins => plugins_live(),
        Sec::Keys => keys(),
        Sec::Start => start(v),
    }
}

fn general(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let st = &v.pages.settings;
    let name = if v.model.demo {
        "Acme Labs"
    } else {
        "Mellifer"
    };
    div()
        .flex()
        .flex_col()
        .child(h2("General"))
        .child(lead2("How Mellifer looks and where it opens."))
        .child(scard(vec![
            srow(
                "Workspace name",
                Some(if v.model.demo {
                    "Shown in the sidebar and in invites."
                } else {
                    "Shown in the sidebar."
                }),
                // Live, the name is this Mac's; there's nothing to rename.
                if v.model.demo {
                    super::text_box(v, &v.inputs.name).w(px(240.)).flex_none()
                } else {
                    field(name, 240., false)
                },
            ),
            srow(
                "Theme",
                Some("Light theme ships with the web client."),
                seg(
                    "set-theme",
                    &["Dark", "Light", "System"],
                    st.theme,
                    30.,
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
                    (218., 36.),
                    v,
                    cx,
                    Rc::new(|this: &mut MainView, i| {
                        this.pages.settings.launch = i;
                        toast::push(this, "Saved");
                    }),
                ),
            ),
            srow(
                "Show agent thinking",
                Some("Show the working line and partial output while an agent runs."),
                tg(st, "think", cx),
            ),
            srow(
                "Reduce motion",
                Some("Turns off animation, including the swarm comb."),
                tg(st, "rm", cx),
            ),
        ]))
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
        bg: 0x2A2A28,
        fg: 0xD4D4CE,
    },
];

fn agi(ic: &str, bg: u32, fg: u32, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded(px(10.))
        .bg(c(bg))
        .flex()
        .items_center()
        .justify_center()
        .child(
            text(ic.to_string(), 13., fg)
                .font_family(mono())
                .font_weight(FontWeight::SEMIBOLD),
        )
}

fn bxs(name: &str, ok: bool) -> Div {
    div()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(6.))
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
        agi("+", 0x2A2A28, INK, 36.),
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
            .rounded(px(11.))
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
                seg("set-agent", agent_opts, agent_pick, 30., cx, |v, i| {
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
            let mut detail = cr.repo.display().to_string();
            if let Some(home) = std::env::var_os("HOME") {
                let home = home.to_string_lossy().to_string();
                if !home.is_empty()
                    && let Some(rest) = detail.strip_prefix(&home)
                {
                    detail = format!("~{rest}");
                }
            }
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

fn agents_live(v: &MainView) -> Div {
    let rows = v.model.live.as_deref().map(crew_rows).unwrap_or_default();
    let crews = if rows.is_empty() {
        div().flex().min_h(px(180.)).child(empty(
            "No crews yet",
            "Run mellifer goal '…' inside a git repo and Mellifer adds a crew for it.",
        ))
    } else {
        scard(
            rows.into_iter()
                .map(|r| srow(r.name, Some(&r.detail), tag(r.model)))
                .collect(),
        )
    };
    div()
        .flex()
        .flex_col()
        .child(h2("Agents & models"))
        .child(lead2(
            "Mellifer runs your installed claude and codex, unmodified, with your own sign-ins. Each crew picks its agent and model.",
        ))
        .child(scard(vec![
            agc(
                agi("CC", AGENT_CLAUDE_BG, AGENT_CLAUDE_FG, 36.),
                "claude",
                Some("Anthropic"),
                None,
                "Your own claude binary. Runs are sandboxed; you sign in inside claude.",
                pill_tone("In use", Tone::Sage),
            ),
            agc(
                agi("CX", 0x22303A, 0xBFD6E8, 36.),
                "codex",
                Some("OpenAI"),
                None,
                "Your own codex binary runs a crew's workers: mellifer crew set <crew> --agent codex. The lead still plans on claude. You sign in inside codex.",
                pill_tone("Workers", Tone::Sage),
            ),
        ]))
        .child(h3("Crews"))
        .child(crews)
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
            .rounded(px(11.))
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
        let rules = [
            (
                "Leads are read-only",
                "Read, Glob, Grep, git ls-files/status · no edits",
            ),
            (
                "Workers stay in their worktree",
                "claude sandbox · no unsandboxed retry",
            ),
            (
                "No pushing from a run",
                "git push, gh, checkout, switch, worktree denied",
            ),
            (
                "Retry a failed task once",
                "two failures in a row stop the goal",
            ),
            ("Budgets", "warn at 80% · pause the goal at 100%"),
            (
                "Proof command is sandboxed",
                "sandbox-exec · loopback only · no ~ secrets",
            ),
        ];
        return div()
            .flex()
            .flex_col()
            .child(h2("Policies"))
            .child(lead2(
                "The rules every crew runs under. They are built into this build of the daemon and can't be changed yet.",
            ).mb(px(10.)))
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
            btn(BtnKind::Default, "View policy.yaml")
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

fn live_dot() -> Div {
    div().size(px(8.)).rounded_full().bg(c(SAGE)).flex_none()
}

#[allow(clippy::too_many_arguments)]
fn bxc(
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
        .rounded(px(14.))
        .bg(c(RAI))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(live_dot())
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
                        .rounded(px(10.))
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
                    btn(BtnKind::Default, "Rent or manage boxes")
                        .id("set-rent")
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.go(super::Page::Boxes, cx)
                        })),
                )
                .child(say(
                    btn(BtnKind::Primary, "Connect a box"),
                    "set-connect-box",
                    "Paired. The new box shows up once its health check passes.",
                    cx,
                )),
        ))
        .child(bxc(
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
        "The machines your crews run on: this Mac, and any box it reaches with your own ssh.",
        div()
            .flex()
            .gap(px(8.))
            .child(
                btn(BtnKind::Default, "Rent or manage boxes")
                    .id("set-rent")
                    .cursor_pointer()
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.go(super::Page::Boxes, cx)),
                    ),
            )
            .child(
                btn(BtnKind::Primary, "Connect your own")
                    .id("set-connect-box")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        let st = &mut this.pages.boxes;
                        st.connect_open = !st.connect_open;
                        cx.notify();
                    })),
            ),
    ));
    let Some(s) = v.model.live.as_deref() else {
        return out.child(div().flex().min_h(px(260.)).child(empty(
            "melliferd isn't running",
            "Start it with mellifer daemon start, and this Mac shows up here.",
        )));
    };
    if v.pages.boxes.connect_open {
        out = out.child(super::boxes::connect_panel(v, cx).mt(px(14.)));
    }
    let max: u32 = s.crews.iter().map(|c| c.crew.max_parallel).sum();
    out = out.child(bxc(
        &s.hostname,
        &format!("melliferd {}", s.version),
        "this Mac",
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
        "~/.mellifer/d.sock",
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
        out = out.child(bxc(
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
        ));
    }
    if !s.crews.is_empty() {
        out = out.child(h3("Worker runs at once")).child(scard(
            s.crews
                .iter()
                .map(|cv| {
                    let placing = fleet
                        .crew_boxes
                        .get(&cv.crew.id)
                        .filter(|cb| !cb.boxes.is_empty())
                        .map(|cb| format!("{} · {}", cb.run_mode, cb.boxes.join(", ")))
                        .unwrap_or_else(|| "local".into());
                    srow(
                        cv.crew.name.clone(),
                        Some(&placing),
                        text(cv.crew.max_parallel.to_string(), 14., INK).font_family(mono()),
                    )
                })
                .collect(),
        ));
    }
    out.child(
        text(
            "Change these with mellifer crew set <name> --parallel N --boxes a,b --run overflow.",
            13.5,
            MUTE,
        )
        .mt(px(14.)),
    )
}

fn integ(demo: bool, cx: &mut Context<MainView>) -> Div {
    let ic2 = |name: &'static str| {
        div()
            .size(px(36.))
            .flex_none()
            .rounded(px(9.))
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
        vec![
            row(
                "github",
                "GitHub",
                "Pushes goal branches and opens pull requests with your own gh sign-in.",
                btn_sm(BtnKind::Ghost, "Uses gh").id("int-gh"),
            ),
            row(
                "slack",
                "Slack",
                "Not in this build yet.",
                btn_sm(BtnKind::Default, "Not yet")
                    .opacity(0.5)
                    .id("int-slack"),
            ),
            row(
                "linear",
                "Linear",
                "Not in this build yet.",
                btn_sm(BtnKind::Default, "Not yet")
                    .opacity(0.5)
                    .id("int-linear"),
            ),
        ]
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
                btn(BtnKind::Default, "New automation")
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

fn cli_live() -> Div {
    div()
        .flex()
        .flex_col()
        .child(h2("CLI & automations"))
        .child(lead2(
            "Everything the app does goes through melliferd, so the mellifer CLI can do it too, from your terminal or from inside claude.",
        ).mb(px(0.)))
        .child(code(&[
            "# give the crew for this repo a goal",
            "$ mellifer goal 'fix the flaky login test done when: tests pass budget: $2'",
            "# crews, goals, runs and today's spend",
            "$ mellifer status",
            "# follow a crew's check-ins, or talk to it",
            "$ mellifer chat <crew> -f",
            "$ mellifer chat <crew> /pause",
            "# stop a run with SIGINT; it can resume",
            "$ mellifer stop <run>",
            "# from inside claude, with the /crew plugin",
            "> /mellifer:crew <goal>",
        ]))
        .child(scard(vec![
            srow(
                "/crew plugin for claude",
                Some("Lets claude hand a goal to a crew. It may only run mellifer goal, status and chat."),
                tag("plugin-claude/"),
            ),
            srow(
                "Automations",
                Some("Scheduled goals aren't in this build yet. Crews post a standup every few hours on their own."),
                pill_tone("Coming", Tone::Mute),
            ),
        ]))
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
            .rounded(px(14.))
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
        .rounded(px(14.))
        .p(px(14.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .when_some(swatch, |d, sw| {
            d.child(
                div()
                    .h(px(54.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(c(LINE2))
                    .overflow_hidden()
                    .flex()
                    .children(sw.iter().map(|col| div().flex_1().h_full().bg(c(*col)))),
            )
        })
        .child(text(name.to_string(), 14.5, INK).font_weight(FontWeight::SEMIBOLD))
        .child(text(desc.to_string(), 13., MUTE).line_height(px(19.)))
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
        if st.plug_theme == Some(ix) {
            btn_sm(BtnKind::Ghost, "✓ In use")
                .id(("plg-th", ix))
                .cursor_pointer()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.pages.settings.plug_theme = None;
                    cx.notify();
                }))
        } else {
            btn_sm(BtnKind::Default, "Use theme")
                .id(("plg-th", ix))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.pages.settings.plug_theme = Some(ix);
                    toast::push(this, format!("{name} theme on"));
                    cx.notify();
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

fn plugins_live() -> Div {
    div()
        .flex()
        .flex_col()
        .child(h2("Plugins & themes"))
        .child(lead2(
            "Mellifer ships one plugin, for claude. App plugins and themes come later.",
        ))
        .child(h3("For claude").mt(px(12.)))
        .child(plg(vec![plc(
            None,
            "Mellifer crew",
            "/mellifer:crew <goal> hands a goal to the crew for the repo you're in.",
            "ships with Mellifer",
            div(),
        )]))
}

fn keys() -> Div {
    type Keys = &'static [(&'static str, &'static [&'static str])];
    let groups: [(&str, Keys); 4] = [
        (
            "Everywhere",
            &[
                ("Command palette", &["⌘K"]),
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
    ];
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
            text(h, 13., MUTE)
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

fn start(v: &MainView) -> Div {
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
                .map(|(t, d)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .py(px(14.))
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
                        .child(text(t.to_string(), 14.5, if *d { MUTE } else { INK }))
                })
                .collect(),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_finds_sections_by_name_and_contents() {
        assert!(matches(Sec::General, ""));
        assert!(matches(Sec::General, "reduce motion"));
        assert!(matches(Sec::Notif, "quiet"));
        assert!(matches(Sec::Keys, "keyboard"));
        assert!(!matches(Sec::Keys, "quiet"));
        assert!(NAV.iter().all(|n| !matches(n.0, "zzz")));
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
    fn toggles_flip_from_their_defaults() {
        let mut st = State::default();
        assert!(st.on("think"));
        assert!(!st.on("rm"));
        st.flips.insert("rm");
        assert!(st.on("rm"));
    }
}
