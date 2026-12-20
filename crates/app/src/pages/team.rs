//! The team page. Reference: docs/screenshots/prototype-team.png.
//!
//! Demo: the prototype's people (`MEMBERS`, `PEOPLE`), bot orgs (`BOTS`,
//! `SCRIPT`) and box access matrix. Live: Mellifer is single-user, so People
//! is one row for the person at this Mac; the other tabs are empty states.

use gpui::{
    AnyElement, BoxShadow, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, PathBuilder, StatefulInteractiveElement, Styled, canvas, div, point,
    prelude::FluentBuilder, px,
};
use mellifer_core::RunStatus;
use mellifer_protocol::StatusResult;
use mellifer_ui::{BtnKind, avatar, button, c, ca, color::*, hsla, icon, mono_text, text};

use super::{empty, kpi, kpis, rank, sbody, seg, select_box, top};
use crate::view::MainView;

#[derive(Default)]
pub struct State {
    /// 0 People, 1 Bot orgs, 2 Box access.
    tab: usize,
    /// Bot orgs: which crew's org chart (demo).
    org: usize,
    /// Box access cells the user flipped, as (box, team) (demo).
    flipped: Vec<(usize, usize)>,
    /// Seconds since this crew's script started (demo org chart): one
    /// conversation line every `STEP`, with a dot travelling the edge for
    /// each hand-off. Switching crews or "Wake the lead now" restarts it.
    t: f32,
    /// People table picks (demo): (member, 0 role | 1 team) → option.
    picks: std::collections::HashMap<(usize, usize), usize>,
    /// The crew conversation so far, oldest first (demo, at most `LOG_MAX`).
    alog: Vec<LogLine>,
    /// The script step whose line is already in `alog`.
    logged: Option<usize>,
    /// The crew's clock in minutes since midnight (`orgClock`).
    clock: u32,
    /// The bot whose detail aside is open (demo `botSel`).
    sel: Option<&'static str>,
    /// Bot permissions the user flipped, as (bot, perm).
    perm_flips: Vec<(&'static str, usize)>,
    /// People invited this session (demo), by address.
    invited: Vec<String>,
}

/// One crew conversation line: time, who, message, kind ("" | "up" | "you").
type LogLine = (String, String, String, &'static str);

/// The conversation keeps its newest 14 lines, like the prototype's `ALOG`.
const LOG_MAX: usize = 14;
/// 14:03, when the demo crews' clocks start.
const CLOCK0: u32 = 14 * 60 + 3;

/// One script step every 2.3 s, like the prototype's `orgTick`.
const STEP: f32 = 2.3;
/// A message dot takes 0.9 s along its edge (`travel()`).
const TRAVEL: f32 = 0.9;
/// A node glows for 0.9 s when a message lands or it wakes (`ripple()`).
const BEAT: f32 = 0.9;
/// A working node keeps a sage border for 1.8 s.
const WORK: f32 = 1.8;

/// Frames while something on the org chart moves, else sleep until the
/// next step. Only the Bot orgs tab animates.
pub fn frame_interval(st: &State, reduce_motion: bool) -> Option<std::time::Duration> {
    if st.tab != 1 {
        return None;
    }
    let phase = st.t % STEP;
    // With reduced motion nothing moves, but the conversation still fills
    // in, one line per step.
    Some(if phase < WORK && !reduce_motion {
        super::FRAME
    } else {
        std::time::Duration::from_secs_f32((STEP - phase).max(0.01))
    })
}

pub fn tick(st: &mut State, dt: f32) {
    st.t += dt;
    if st.t > STEP * 1000. {
        st.t = 0.;
        st.logged = None;
    }
    log_step(st);
}

/// Add the current script step's line to the conversation, once per step
/// (`stepOrg`), so the log fills in time with the dots on the chart.
fn log_step(st: &mut State) {
    let step = (st.t / STEP) as usize;
    if st.logged == Some(step) {
        return;
    }
    st.logged = Some(step);
    let org = st.org.min(2);
    let log = LOG[org];
    let (_, who, msg, kind) = log[step % log.len()];
    if st.clock == 0 {
        st.clock = CLOCK0;
    }
    st.clock += (step % 4) as u32 + 1;
    push_line(st, who, msg, kind);
}

fn push_line(st: &mut State, who: &str, msg: &str, kind: &'static str) {
    let tm = format!("{}:{:02}", st.clock / 60 % 24, st.clock % 60);
    st.alog.push((tm, who.to_string(), msg.to_string(), kind));
    if st.alog.len() > LOG_MAX {
        st.alog.remove(0);
    }
}

/// Start crew `org`'s script over with an empty conversation.
fn switch_org(st: &mut State, org: usize) {
    st.org = org;
    st.t = 0.;
    st.logged = None;
    st.alog.clear();
    st.clock = CLOCK0;
    st.sel = None;
}

/// Demo: the crew box's Enter or Send. The lead wakes and hands the
/// message to a worker, like the prototype's `crewMsg`.
pub fn send_to_crew(
    v: &mut MainView,
    org: usize,
    state: &gpui::Entity<gpui_component::input::InputState>,
    window: &mut gpui::Window,
    cx: &mut Context<MainView>,
) {
    let msg = state.read(cx).value().trim().to_string();
    if msg.is_empty() {
        return;
    }
    state.update(cx, |s, cx| s.set_value("", window, cx));
    if let Some((w, bx)) = crew_message(v, org, &msg) {
        crate::toast::push(v, format!("{w} is working on {bx}"));
    }
    cx.notify();
}

/// Demo: `msg` lands in crew `org`'s conversation; its lead wakes and hands
/// it to a worker. Returns the worker and the box it works on.
pub fn crew_message(
    v: &mut MainView,
    org: usize,
    msg: &str,
) -> Option<(&'static str, &'static str)> {
    let st = &mut v.pages.team;
    if st.org != org {
        switch_org(st, org);
    }
    let lead = BOTS.iter().find(|b| b.team == org && b.lead);
    let worker = BOTS
        .iter()
        .find(|b| b.team == org && !b.lead && b.on && b.perms[2])
        .or_else(|| BOTS.iter().find(|b| b.team == org && !b.lead && b.on));
    st.clock += 1;
    push_line(st, "you", msg, "");
    let (l, w) = (lead?, worker?);
    push_line(st, l.n, "woke on your message · planning", "");
    st.clock += 1;
    push_line(st, l.n, &format!("→ {}: {msg}", w.n), "");
    Some((w.n, w.boxes.first().copied().unwrap_or("gpu-box")))
}

/// The lead of crew `org` (demo).
pub fn lead_of(org: usize) -> &'static str {
    BOTS.iter()
        .find(|b| b.team == org && b.lead)
        .map(|b| b.n)
        .unwrap_or("lead")
}

/// Show the Bot orgs tab.
pub fn open_orgs(v: &mut MainView) {
    v.pages.team.tab = 1;
}

/// The demo crews' names: Platform, Web, ML.
pub fn team_names() -> [&'static str; 3] {
    TEAMS.map(|t| t.0)
}

/// Demo: "Create bot" in the New bot sheet. Shows the crew's Bot orgs tab
/// with the new bot's first line (`tmTab='bots'; orgTeam=NB.team`).
pub fn bot_created(v: &mut MainView, team: usize, name: &str, job: &str) {
    let st = &mut v.pages.team;
    st.tab = 1;
    switch_org(st, team);
    push_line(st, name, &format!("joined the crew · {job}"), "");
    crate::toast::push(v, format!("{name} joined {}", TEAMS[team].0));
}

/// People invited this session (demo).
pub fn invited_list(v: &MainView) -> &[String] {
    &v.pages.team.invited
}

/// Demo: someone was invited from the invite box.
pub fn invited(v: &mut MainView, addr: &str) {
    v.pages.team.invited.push(addr.to_string());
}

/// What the script does at its current step.
#[derive(Debug, Clone, PartialEq)]
enum Fx {
    /// A message travels `from` → `to`; `k` is 0..1 along the edge.
    Travel {
        from: &'static str,
        to: &'static str,
        k: f32,
    },
    /// The node glows (woke, or a message just landed) and its heartbeat
    /// ripples; the seconds since it started.
    Beat(&'static str, f32),
    /// The node is working.
    Work(&'static str),
    None,
}

/// The script step at `t` for crew `org`, from its `LOG` line.
fn fx(org: usize, t: f32) -> Fx {
    let log = LOG[org];
    let (_, who, msg, _) = log[(t / STEP) as usize % log.len()];
    let phase = t % STEP;
    let target = msg
        .strip_prefix("→ ")
        .or_else(|| msg.strip_prefix("↑ "))
        .and_then(|m| m.split_once(':'))
        .map(|(to, _)| to);
    if let Some(to) = target {
        if phase < TRAVEL {
            Fx::Travel {
                from: who,
                to,
                k: super::ease_in_out(phase / TRAVEL),
            }
        } else if phase < TRAVEL + BEAT {
            Fx::Beat(to, phase - TRAVEL)
        } else {
            Fx::None
        }
    } else if msg.starts_with("woke on") {
        if phase < BEAT {
            Fx::Beat(who, phase)
        } else {
            Fx::None
        }
    } else if msg.starts_with("skipped") {
        Fx::None
    } else if phase < WORK {
        Fx::Work(who)
    } else {
        Fx::None
    }
}

/// A point `u` of the way along the chart's edge curve from (x1, y1) down
/// to (x2, y2), as drawn by `edge` in `demo_orgs`.
fn edge_point((x1, y1): (f32, f32), (x2, y2): (f32, f32), u: f32) -> (f32, f32) {
    let ym = (y1 + y2) / 2.;
    let v = 1. - u;
    let (a, b, c, d) = (v * v * v, 3. * v * v * u, 3. * v * u * u, u * u * u);
    (
        a * x1 + b * x1 + c * x2 + d * x2,
        a * y1 + b * ym + c * ym + d * y2,
    )
}

const TABS: [&str; 3] = ["People", "Bot orgs", "Box access"];

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let tab = v.pages.team.tab;
    let right = seg("team-tab", &TABS, tab, 28., cx, |v, i| v.pages.team.tab = i);
    if v.model.demo {
        let sub = format!(
            "{} people · {} bots · 3 paid seats",
            MEMBERS.len() + v.pages.team.invited.len(),
            BOTS.len()
        );
        let body = match tab {
            0 => demo_people(v, cx).into_any_element(),
            1 => demo_orgs(v, cx).into_any_element(),
            _ => demo_access(v, cx).into_any_element(),
        };
        return page()
            .child(top("Team", Some(sub.into()), right))
            .child(sbody().child(body).children(bot_detail(v, cx)))
            .into_any_element();
    }
    let body = match (&v.model.live, tab) {
        (None, _) => empty(
            "Waiting for melliferd",
            v.model
                .offline
                .clone()
                .unwrap_or_else(|| "The daemon hasn't answered yet.".into()),
        )
        .into_any_element(),
        (Some(s), 0) => live_people(s).into_any_element(),
        (Some(_), 1) => live_orgs(cx).into_any_element(),
        (Some(_), _) => empty(
            "Every crew runs on this Mac",
            "Box access decides which team can use which box. This build has one box, this Mac, and one person.",
        )
        .into_any_element(),
    };
    page()
        .child(top("Team", Some("1 person · just you".into()), right))
        .child(sbody().child(body))
        .into_any_element()
}

/// Live Bot orgs: bots are crews here, so "New bot" opens the New crew
/// sheet.
fn live_orgs(cx: &mut Context<MainView>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div().flex().pt(px(26.)).px(px(30.)).child(
                div().ml_auto().child(
                    button(BtnKind::Primary)
                        .id("team-newbot")
                        .cursor_pointer()
                        .child("New bot")
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            crate::forms::new_crew(this, true, window, cx);
                        })),
                ),
            ),
        )
        .child(empty(
            "Bots are crews",
            "Mellifer doesn't run bots with their own heartbeat yet. A crew is the bot: its lead plans each goal and its workers do the work. Create one with Connect a crew.",
        ))
}

fn page() -> Div {
    div().flex_1().min_h_0().flex().flex_col()
}

// ----------------------------------------------------------- people table

/// `.ptbl` columns: 1.6fr 1fr 1fr .9fr .9fr 1fr, gap 12, at 1004px.
const PW: [f32; 6] = [236., 147., 147., 133., 133., 148.];

fn ptbl_row() -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .py(px(12.))
        .px(px(14.))
        .border_b_1()
        .border_color(c(LINE))
}

fn ptbl_head() -> Div {
    let h = |t: &'static str, w: f32| text(t, 13., MUTE).w(px(w)).flex_none();
    ptbl_row()
        .border_color(c(LINE2))
        .child(h("Person", PW[0]))
        .child(h("Role", PW[1]))
        .child(h("Team", PW[2]))
        .child(h("Agents now", PW[3]))
        .child(h("Spent this month", PW[4]))
        .child(h("Last active", PW[5]))
}

/// `.ptbl .who`: avatar, name and an optional email.
fn who(name: &str, email: Option<&str>) -> Div {
    let initial: String = name
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default();
    div()
        .w(px(PW[0]))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(avatar(initial, 30., false))
        .child(
            div()
                .flex()
                .flex_col()
                .child(text(name.to_string(), 14., INK).line_height(px(19.)))
                .when_some(email, |d, e| {
                    d.child(text(e.to_string(), 12.5, MUTE).line_height(px(18.)))
                }),
        )
}

/// Role choices in the people table; only the owner is the owner.
const ROLES: [&str; 4] = ["Owner", "Admin", "Member", "Viewer"];
const TEAM_NAMES: [&str; 3] = ["Platform", "Web", "ML"];

/// A `select.fi` in a table cell, 32px high, that opens a menu of
/// `options` (demo).
fn cell_select(
    member: usize,
    name: &str,
    col: usize,
    options: &'static [&'static str],
    value: &str,
    v: &MainView,
    cx: &mut Context<MainView>,
) -> Div {
    let name = name.to_string();
    let w = PW[col + 1];
    let default = options.iter().position(|o| *o == value).unwrap_or(0);
    let on = v
        .pages
        .team
        .picks
        .get(&(member, col))
        .copied()
        .unwrap_or(default);
    // The owner's role can't change, and nobody else can become owner.
    let cell = div().w(px(w)).flex_none();
    if col == 0 && value == "Owner" {
        return cell.child(select_box(value.to_string(), w).h(px(32.)).bg(c(SEG)));
    }
    let options: &'static [&'static str] = if col == 0 { &options[1..] } else { options };
    let on = if col == 0 { on.saturating_sub(1) } else { on };
    cell.child(super::dropdown(
        format!("team-pick-{member}-{col}"),
        options,
        on,
        (w, 32.),
        v,
        cx,
        std::rc::Rc::new(move |this: &mut MainView, i| {
            let i = if col == 0 { i + 1 } else { i };
            this.pages.team.picks.insert((member, col), i);
            let to = if col == 0 { ROLES[i] } else { TEAM_NAMES[i] };
            let msg = if col == 0 {
                format!("{name} is now {to}")
            } else {
                format!("{name} moved to {to}")
            };
            crate::toast::push(this, msg);
        }),
    ))
}

// -------------------------------------------------------------- live

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LivePerson {
    pub name: String,
    pub agents_now: usize,
    pub spent_month: f64,
}

/// Unix time of the first second of this month, local time.
fn month_start() -> i64 {
    jiff::Zoned::now()
        .first_of_month()
        .and_then(|z| z.start_of_day())
        .map(|z| z.timestamp().as_second())
        .unwrap_or(0)
}

pub(crate) fn live_person(s: &StatusResult, user: &str, since: i64) -> LivePerson {
    let runs = s
        .crews
        .iter()
        .flat_map(|cv| cv.goals.iter())
        .flat_map(|g| g.runs.iter());
    let mut agents_now = 0;
    let mut spent = 0.;
    for r in runs {
        if r.status == RunStatus::Running {
            agents_now += 1;
        }
        if r.created_at >= since {
            spent += r.cost_usd;
        }
    }
    LivePerson {
        name: if user.is_empty() {
            "You".into()
        } else {
            user.into()
        },
        agents_now,
        spent_month: spent,
    }
}

fn live_people(s: &StatusResult) -> impl IntoElement {
    let user = std::env::var("USER").unwrap_or_default();
    let p = live_person(s, &user, month_start());
    rank("team-rank")
        .child(kpis(vec![
            kpi("People", "1", Some("Mellifer is single-user today".into())),
            kpi(
                "Agents running",
                p.agents_now.to_string(),
                Some("on this Mac".into()),
            ),
            kpi(
                "Spent this month",
                super::usd(p.spent_month),
                Some("runs of open and recent goals".into()),
            ),
        ]))
        .child(
            div().flex().flex_col().child(ptbl_head()).child(
                ptbl_row()
                    .child(who(&p.name, None))
                    .child(text("Owner", 14., INK2).w(px(PW[1])).flex_none())
                    .child(text("All crews", 14., INK2).w(px(PW[2])).flex_none())
                    .child(mono_text(p.agents_now.to_string(), 14., INK).w(px(PW[3])).flex_none())
                    .child(mono_text(super::usd(p.spent_month), 14., INK).w(px(PW[4])).flex_none())
                    .child(text("now", 13.5, INK2).w(px(PW[5])).flex_none()),
            ),
        )
        .child(text(
            "Teams come later. Today Mellifer runs for the one person signed in to this Mac, with their own claude login.",
            13.5,
            MUTE,
        ))
}

// -------------------------------------------------------------- demo data

/// (name, email, role, active this month, team, spent, last active, agents now)
type Member = (
    &'static str,
    &'static str,
    &'static str,
    bool,
    &'static str,
    f64,
    &'static str,
    usize,
);
const MEMBERS: [Member; 4] = [
    (
        "Alek",
        "alek@acme.dev",
        "Owner",
        true,
        "Platform",
        184.2,
        "now",
        1,
    ),
    (
        "Mira",
        "mira@acme.dev",
        "Admin",
        true,
        "Platform",
        212.6,
        "4 min ago",
        1,
    ),
    (
        "Jonas",
        "jonas@acme.dev",
        "Member",
        true,
        "Web",
        96.4,
        "1 h ago",
        2,
    ),
    (
        "Sara",
        "sara@acme.dev",
        "Member",
        false,
        "ML",
        12.1,
        "23 days ago",
        1,
    ),
];

struct Bot {
    n: &'static str,
    team: usize,
    lead: bool,
    role: &'static str,
    hb: &'static str,
    model: &'static str,
    used: f64,
    cap: u32,
    on: bool,
    /// What wakes it, for the detail aside.
    trig: &'static str,
    boxes: &'static [&'static str],
    /// `PERMS`: open PRs, merge on its own, write to the repo, use secrets.
    perms: [bool; 4],
    /// Pull requests so far and how they went (`b.runs`, `b.acc`).
    runs: u32,
    acc: &'static str,
}

const TEAMS: [(&str, &str); 3] = [("Platform", "Mira"), ("Web", "Jonas"), ("ML", "Sara")];

const BOTS: [Bot; 8] = [
    Bot {
        n: "platform-lead",
        team: 0,
        lead: true,
        role: "Reads the Platform goals, CI and the inbox, then hands work to the bots below.",
        hb: "every 30 min",
        model: "Claude Opus",
        used: 14.,
        cap: 50,
        on: true,
        trig: "On its heartbeat, every 30 min",
        boxes: &["gpu-box"],
        perms: [false, false, false, false],
        runs: 0,
        acc: "plans only",
    },
    Bot {
        n: "web-lead",
        team: 1,
        lead: true,
        role: "Turns the Web goals into tasks and assigns them each heartbeat.",
        hb: "every hour",
        model: "Claude Sonnet",
        used: 6.,
        cap: 30,
        on: true,
        trig: "On its heartbeat, every hour",
        boxes: &["web-box"],
        perms: [false, false, false, false],
        runs: 0,
        acc: "plans only",
    },
    Bot {
        n: "ml-lead",
        team: 2,
        lead: true,
        role: "Watches eval drift and decides what to rerun or fix.",
        hb: "every hour",
        model: "Codex",
        used: 9.,
        cap: 30,
        on: true,
        trig: "On its heartbeat, every hour",
        boxes: &["build-box"],
        perms: [false, false, false, false],
        runs: 0,
        acc: "plans only",
    },
    Bot {
        n: "review-bot",
        team: 0,
        lead: false,
        role: "Reviews every pull request before a person does, and flags risky lines.",
        hb: "on every PR",
        model: "Claude Opus",
        used: 31.,
        cap: 60,
        on: true,
        trig: "On every pull request",
        boxes: &["gpu-box"],
        perms: [false, false, false, false],
        runs: 58,
        acc: "12 flags",
    },
    Bot {
        n: "flaky-bot",
        team: 0,
        lead: false,
        role: "Fixes tests that fail and then pass, and proves the fix over 50 runs.",
        hb: "every 15 min",
        model: "Claude Sonnet",
        used: 9.4,
        cap: 30,
        on: true,
        trig: "When CI flags a flaky test",
        boxes: &["gpu-box"],
        perms: [true, false, true, false],
        runs: 4,
        acc: "4 of 4 accepted",
    },
    Bot {
        n: "dep-bot",
        team: 1,
        lead: false,
        role: "Keeps dependencies up to date, one pull request per package.",
        hb: "nightly",
        model: "Codex",
        used: 18.,
        cap: 40,
        on: true,
        trig: "Every night at 02:00",
        boxes: &["web-box"],
        perms: [true, false, true, false],
        runs: 7,
        acc: "6 of 7 accepted",
    },
    Bot {
        n: "triage-bot",
        team: 1,
        lead: false,
        role: "Labels new Linear issues and starts an agent for the small ones.",
        hb: "on new issues",
        model: "Claude Haiku",
        used: 0.,
        cap: 15,
        on: false,
        trig: "When an issue is created",
        boxes: &["web-box"],
        perms: [false, false, false, false],
        runs: 0,
        acc: "not run yet",
    },
    Bot {
        n: "eval-bot",
        team: 2,
        lead: false,
        role: "Runs the eval suite every night and reports drift against last week.",
        hb: "nightly",
        model: "Codex",
        used: 22.,
        cap: 25,
        on: true,
        trig: "Every night at 03:00",
        boxes: &["build-box", "gpu-box"],
        perms: [true, false, true, true],
        runs: 7,
        acc: "last run failing",
    },
];

/// The crew conversation, one line per step of the prototype's `SCRIPT`,
/// oldest first: (time, who, message, kind) with kind "" | "up" | "you".
const LOG: [&[(&str, &str, &str, &str)]; 3] = [
    &[
        (
            "14:04",
            "platform-lead",
            "woke on its heartbeat · read 2 CI results and 1 open goal",
            "",
        ),
        (
            "14:06",
            "platform-lead",
            "→ flaky-bot: Fix the flaky webhook-timeout test",
            "",
        ),
        ("14:09", "flaky-bot", "reproduced it in 3 of 50 runs", ""),
        (
            "14:12",
            "flaky-bot",
            "↑ platform-lead: fixed · 50/50 runs green",
            "up",
        ),
        ("14:13", "review-bot", "woke on event · PR #482 opened", ""),
        (
            "14:15",
            "review-bot",
            "flagged 1 risky line in price.ts",
            "",
        ),
        (
            "14:18",
            "platform-lead",
            "↑ Mira: 1 change ready for your review",
            "you",
        ),
    ],
    &[
        (
            "14:03",
            "web-lead",
            "woke on its heartbeat · 3 open tasks",
            "",
        ),
        ("14:05", "web-lead", "→ dep-bot: Bump vite 6.1 → 6.2", ""),
        ("14:08", "dep-bot", "build passes, 64/64 routes", ""),
        ("14:10", "dep-bot", "↑ web-lead: PR #491 opened", "up"),
        (
            "14:11",
            "web-lead",
            "skipped triage-bot, which is off, 4 new issues waiting",
            "",
        ),
        (
            "14:14",
            "web-lead",
            "↑ Jonas: Turn triage-bot on? 4 issues are waiting",
            "you",
        ),
    ],
    &[
        (
            "14:04",
            "ml-lead",
            "woke on its heartbeat · eval drift −0.4%",
            "",
        ),
        (
            "14:06",
            "ml-lead",
            "→ eval-bot: Rerun evals after the tokenizer fix",
            "",
        ),
        ("14:09", "eval-bot", "3 unicode tests still failing", ""),
        ("14:11", "eval-bot", "↑ ml-lead: run failed", "up"),
        (
            "14:13",
            "ml-lead",
            "↑ Sara: eval-sweep needs a decision on NFC normalization",
            "you",
        ),
    ],
];

/// Boxes and the teams that can use them: (name, own, teams).
const ACCESS: [(&str, bool, [bool; 3]); 4] = [
    ("alek-mac", true, [true, false, false]),
    ("gpu-box", false, [true, true, true]),
    ("build-box", true, [false, false, true]),
    ("web-box", false, [false, true, false]),
];

// -------------------------------------------------------------- demo views

fn demo_people(v: &MainView, cx: &mut Context<MainView>) -> impl IntoElement {
    let active = MEMBERS.iter().filter(|m| m.3).count();
    let mut table = div().flex().flex_col().child(ptbl_head());
    for (mi, (name, email, role, is_active, team, spent, last, agents)) in
        MEMBERS.into_iter().enumerate()
    {
        table = table.child(
            ptbl_row()
                .child(who(name, Some(email)))
                .child(cell_select(mi, name, 0, &ROLES, role, v, cx))
                .child(cell_select(mi, name, 1, &TEAM_NAMES, team, v, cx))
                .child(
                    mono_text(agents.to_string(), 14., INK)
                        .w(px(PW[3]))
                        .flex_none(),
                )
                .child(
                    mono_text(format!("${spent:.2}"), 14., INK)
                        .w(px(PW[4]))
                        .flex_none(),
                )
                .child(
                    text(last, 13.5, if is_active { INK2 } else { DIM })
                        .w(px(PW[5]))
                        .flex_none(),
                ),
        );
    }
    // People invited this session: a Member on Web, "Invite sent".
    for (k, addr) in v.pages.team.invited.iter().enumerate() {
        let mi = MEMBERS.len() + k;
        let local = addr.split('@').next().unwrap_or(addr);
        let mut name: String = local.chars().take(1).flat_map(char::to_uppercase).collect();
        name.extend(local.chars().skip(1));
        table = table.child(
            ptbl_row()
                .child(who(&name, Some(addr)))
                .child(cell_select(mi, &name, 0, &ROLES, "Member", v, cx))
                .child(cell_select(mi, &name, 1, &TEAM_NAMES, "Web", v, cx))
                .child(mono_text("0", 14., INK).w(px(PW[3])).flex_none())
                .child(mono_text("$0.00", 14., INK).w(px(PW[4])).flex_none())
                .child(text("Invite sent", 13.5, DIM).w(px(PW[5])).flex_none()),
        );
    }
    let invite = invite_row(v, cx).max_w(px(520.));

    rank("team-rank")
        .child(kpis(vec![
            kpi(
                "Paid seats this month",
                active.to_string(),
                Some(format!("${} · only people active this month", active * 45).into()),
            ),
            kpi("Agents running", "2", Some("2 started by bots".into())),
            kpi(
                "Bots",
                format!("{} on", BOTS.iter().filter(|b| b.on).count()),
                Some("bots don't take seats".into()),
            ),
        ]))
        .child(table)
        .child(invite)
        .child(text(
            "Viewers can watch sessions and approve requests but can't start agents. Only people active in a month count as paid seats.",
            13.5,
            MUTE,
        ))
}

/// The invite box and its button (Team › People, Settings › Team).
pub fn invite_row(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let invite_box = v.inputs.invite.clone();
    div()
        .flex()
        .gap(px(8.))
        .child(super::text_box(v, &v.inputs.invite).flex_1())
        .child(
            button(BtnKind::Default)
                .id("team-invite")
                .cursor_pointer()
                .child("Invite")
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    super::invite_from(this, &invite_box, window, cx);
                })),
        )
}

/// Org chart width: rank content 1032 − 440 conversation − 14 gap.
const ORG_W: f32 = 578.;
/// With a bot's detail open the conversation makes way and the chart
/// fills the rank beside the 380px aside: 1032 − 380.
const ORG_W_SEL: f32 = 652.;
/// The heartbeat ripple (`PULSES`) and the dot's ping (`.hbr.ping`).
const RIPPLE: f32 = 0.9;
const NODE_W: f32 = 232.;
const HUMAN_H: f32 = 48.;
const BOT_H: f32 = 112.;

fn demo_orgs(v: &MainView, cx: &mut Context<MainView>) -> impl IntoElement {
    let st = &v.pages.team;
    let org = st.org.min(2);
    let sel = st.sel;
    let org_w = if sel.is_some() { ORG_W_SEL } else { ORG_W };
    let (_, owner) = TEAMS[org];
    let lead = BOTS.iter().find(|b| b.team == org && b.lead);
    let workers: Vec<&Bot> = BOTS.iter().filter(|b| b.team == org && !b.lead).collect();

    // Node positions (centre x, top y), like `orgNodes()`.
    let owner_pos = (org_w / 2., 24.);
    let lead_pos = (org_w / 2., 140.);
    let n = workers.len().max(1) as f32;
    let wpos: Vec<(f32, f32)> = (0..workers.len())
        .map(|i| (org_w * (i as f32 + 0.5) / n, 340.))
        .collect();

    // Where each node is: name → (centre x, top y, height).
    let mut nodes: Vec<(&'static str, (f32, f32, f32))> =
        vec![(owner, (owner_pos.0, owner_pos.1, HUMAN_H))];
    if let Some(l) = lead {
        nodes.push((l.n, (lead_pos.0, lead_pos.1, BOT_H)));
    }
    for (b, p) in workers.iter().zip(wpos.iter()) {
        nodes.push((b.n, (p.0, p.1, BOT_H)));
    }
    let find = |n: &str| nodes.iter().find(|(k, _)| *k == n).map(|(_, p)| *p);
    let rm = v.pages.settings.reduce_motion();
    let step = if rm { Fx::None } else { fx(org, st.t) };
    // A travelling message: the edge it's on (top end, bottom end) and
    // where along it the dot is, measured from the top.
    let travel = match step {
        Fx::Travel { from, to, k } => match (find(from), find(to)) {
            (Some(a), Some(b)) => {
                let (top, bottom, u) = if a.1 < b.1 { (a, b, k) } else { (b, a, 1. - k) };
                Some(((top.0, top.1 + top.2), (bottom.0, bottom.1), u))
            }
            _ => None,
        },
        _ => None,
    };
    let beat = match step {
        Fx::Beat(n, age) => Some((n, age)),
        _ => None,
    };
    let work = match step {
        Fx::Work(n) => Some(n),
        _ => None,
    };
    // `ripple()`: a ring spreads from the node that woke (`nodeXY`).
    let pulse = beat.and_then(|(n, age)| {
        let (x, y, _) = find(n)?;
        let dy = if n == owner { 22. } else { 55. };
        Some(((x, y + dy), (age / RIPPLE).clamp(0., 1.)))
    });

    let edges = {
        let wpos = wpos.clone();
        canvas(
            |_, _, _| (),
            move |b, _, window, _| {
                let o = b.origin;
                // The heartbeat ripple, under the edges and the cards.
                if let Some(((x, y), k)) = pulse {
                    let e = super::ease_out(k);
                    for (r, a, w) in [(30. + 150. * e, 0.35, 1.5), (14. + 90. * e, 0.2, 1.)] {
                        let at = |deg: f32| {
                            let t = deg.to_radians();
                            point(o.x + px(x + r * t.cos()), o.y + px(y + r * t.sin()))
                        };
                        let mut ring = PathBuilder::stroke(px(w));
                        ring.move_to(at(0.));
                        ring.arc_to(point(px(r), px(r)), px(0.), false, true, at(180.));
                        ring.arc_to(point(px(r), px(r)), px(0.), false, true, at(360.));
                        if let Ok(path) = ring.build() {
                            window.paint_path(path, ca(SAGE, a * (1. - k)));
                        }
                    }
                }
                let edge = |(x1, y1): (f32, f32), (x2, y2): (f32, f32), w: f32| {
                    let mut pb = PathBuilder::stroke(px(w));
                    let ym = (y1 + y2) / 2.;
                    pb.move_to(point(o.x + px(x1), o.y + px(y1)));
                    pb.cubic_bezier_to(
                        point(o.x + px(x2), o.y + px(y2)),
                        point(o.x + px(x1), o.y + px(ym)),
                        point(o.x + px(x2), o.y + px(ym)),
                    );
                    pb.build().ok()
                };
                let col = hsla(0x3A3A37);
                let mut all = vec![((owner_pos.0, owner_pos.1 + HUMAN_H), lead_pos)];
                for w in &wpos {
                    all.push(((lead_pos.0, lead_pos.1 + BOT_H), *w));
                }
                for (a, z) in all {
                    if let Some(p) = edge(a, z, 1.5) {
                        window.paint_path(p, col);
                    }
                }
                // `.ed path.hot` and the message dot with its glow.
                if let Some((a, z, u)) = travel {
                    if let Some(p) = edge(a, z, 2.) {
                        window.paint_path(p, hsla(SAGE));
                    }
                    let (x, y) = edge_point(a, z, u);
                    for (r, color) in [(9., ca(SAGE, 0.18)), (4.5, c(0xE4F0E6))] {
                        let at = point(o.x + px(x - r), o.y + px(y - r));
                        window.paint_quad(
                            gpui::fill(
                                gpui::Bounds::new(at, gpui::size(px(2. * r), px(2. * r))),
                                color,
                            )
                            .corner_radii(px(r)),
                        );
                    }
                }
            },
        )
        .absolute()
        .left_0()
        .top_0()
        .size_full()
    };

    let human = div()
        .absolute()
        .left(px(owner_pos.0 - NODE_W / 2.))
        .top(px(owner_pos.1))
        .w(px(NODE_W))
        .py(px(11.))
        .px(px(13.))
        .rounded(px(13.))
        .border_1()
        .border_dashed()
        .border_color(c(LINE2))
        .bg(ca(0x141413, 0.92))
        .flex()
        .items_center()
        .gap(px(9.))
        .child(avatar(
            owner.chars().next().unwrap_or('?').to_string(),
            24.,
            false,
        ))
        .child(text(owner, 13.5, INK).font_weight(FontWeight::SEMIBOLD))
        .child(text("owner · gets escalations", 11.5, MUTE).ml_auto())
        .when(beat.is_some_and(|b| b.0 == owner), |d| {
            d.shadow(beat_glow())
        });

    let mut chart = div()
        .relative()
        .w(px(org_w))
        .flex_none()
        .h(px(540.))
        .rounded(px(16.))
        .border_1()
        .border_color(c(LINE))
        .bg(c(0x0D0D0C))
        .overflow_hidden()
        .child(edges)
        .child(human);
    let node_fx = |b: &Bot| {
        let age = beat.filter(|x| x.0 == b.n).map(|x| x.1);
        (age, work == Some(b.n), sel == Some(b.n))
    };
    if let Some(l) = lead {
        chart = chart.child(org_node(l, lead_pos, node_fx(l), cx));
    }
    for (b, p) in workers.iter().zip(wpos.iter()) {
        chart = chart.child(org_node(b, *p, node_fx(b), cx));
    }

    let mut log = div().flex().flex_col().gap(px(2.));
    for (tm, w, m, kind) in st.alog.iter().rev() {
        let (mc, weight) = match *kind {
            "you" => (INK, FontWeight::MEDIUM),
            "up" => (SAGE, FontWeight::NORMAL),
            _ => (INK2, FontWeight::NORMAL),
        };
        log = log.child(
            div()
                .flex()
                .gap(px(10.))
                .py(px(7.))
                .px(px(4.))
                .border_b_1()
                .border_color(c(LINE))
                .child(
                    mono_text(tm.clone(), 12., DIM)
                        .w(px(42.))
                        .flex_none()
                        .pt(px(1.)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(mono_text(w.clone(), 12.5, INK).font_weight(FontWeight::MEDIUM))
                        .child(
                            text(m.clone(), 13., mc)
                                .font_weight(weight)
                                .line_height(px(19.)),
                        ),
                ),
        );
    }
    if st.alog.is_empty() {
        log = log.child(
            div()
                .py(px(7.))
                .px(px(4.))
                .border_b_1()
                .border_color(c(LINE))
                .child(text("Waiting for the next heartbeat…", 13., DIM)),
        );
    }
    let convo = div()
        .w(px(440.))
        .flex_none()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .mb(px(6.))
                .child(super::lab("Crew conversation"))
                .child(mono_text("live", 13., DIM).ml_auto()),
        )
        .child(log.max_h(px(440.)).overflow_hidden())
        .child(
            div()
                .flex()
                .gap(px(8.))
                .mt(px(10.))
                .child(super::text_box(v, &v.inputs.crew[org]).flex_1())
                .child({
                    let crew_box = v.inputs.crew[org].clone();
                    button(BtnKind::Default)
                        .id("team-crew-send")
                        .cursor_pointer()
                        .child("Send")
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            send_to_crew(this, org, &crew_box, window, cx);
                        }))
                }),
        );

    let crews: [&'static str; 3] = ["Platform crew", "Web crew", "ML crew"];
    rank("team-rank")
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(seg("team-org", &crews, org, 28., cx, |v, i| {
                    switch_org(&mut v.pages.team, i);
                }))
                .child(
                    div().ml_auto().child(
                        button(BtnKind::Default)
                            .id("team-wake")
                            .cursor_pointer()
                            .child("Wake the lead now")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                // `scriptI=0; stepOrg()`: the script starts
                                // over and its first line lands now.
                                let st = &mut this.pages.team;
                                st.t = 0.;
                                st.logged = None;
                                log_step(st);
                                cx.notify();
                            })),
                    ),
                )
                .child(
                    button(BtnKind::Primary)
                        .id("team-newbot")
                        .cursor_pointer()
                        .child("New bot")
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            crate::forms::new_bot(this, window, cx);
                        })),
                ),
        )
        .child(text(
            "Each bot wakes on its heartbeat, checks its goals and inbox, delegates down and reports up. One shared conversation per crew.",
            13.5,
            MUTE,
        ))
        .child(
            div()
                .flex()
                .gap(px(14.))
                .child(chart)
                .when(sel.is_none(), |d| d.child(convo)),
        )
}

/// `#botd`: the selected bot's detail, a 380px aside right of the page.
fn bot_detail(v: &MainView, cx: &mut Context<MainView>) -> Option<Div> {
    let st = &v.pages.team;
    if st.tab != 1 {
        return None;
    }
    let b = BOTS.iter().find(|b| Some(b.n) == st.sel)?;
    let (team, owner) = TEAMS[b.team];
    let boss = if b.lead {
        format!("{owner} (person)")
    } else {
        BOTS.iter()
            .find(|x| x.team == b.team && x.lead)
            .map(|x| x.n.to_string())
            .unwrap_or_default()
    };
    let kv: [(&str, String); 8] = [
        ("Team", format!("{team} crew")),
        ("Reports to", boss),
        ("Owner", owner.to_string()),
        ("Heartbeat", b.hb.to_string()),
        ("Trigger", b.trig.to_string()),
        (
            "Agent",
            format!(
                "{} · {}",
                if b.model == "Codex" {
                    "Codex"
                } else {
                    "Claude Code"
                },
                b.model
            ),
        ),
        ("Boxes", b.boxes.join(", ")),
        ("Budget", format!("${:.2} of ${} this month", b.used, b.cap)),
    ];
    let mut body = div()
        .id("team-botd")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(18.))
        .pb(px(20.))
        .flex()
        .flex_col()
        .child(
            text(b.role, 14., INK2)
                .mt(px(4.))
                .mb(px(14.))
                .line_height(px(21.7)),
        );
    for (k, val) in kv {
        body = body.child(
            div()
                .flex()
                .py(px(4.5))
                .child(text(k, 14., MUTE).w(px(100.)).flex_none())
                .child(mono_text(val, 13.5, INK).flex_1().min_w_0()),
        );
    }
    body = body.child(super::lab("Permissions").mt(px(20.)).mb(px(2.)));
    for (pi, (title, desc)) in PERMS.iter().enumerate() {
        let on = b.perms[pi] != st.perm_flips.contains(&(b.n, pi));
        let name = b.n;
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .py(px(11.))
                .border_b_1()
                .border_color(c(LINE))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(text(*title, 14., INK))
                        .child(text(*desc, 12.5, MUTE)),
                )
                .child(
                    div()
                        .id(("team-perm", pi))
                        .cursor_pointer()
                        .child(super::toggle(on))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            let f = &mut this.pages.team.perm_flips;
                            if let Some(p) = f.iter().position(|x| *x == (name, pi)) {
                                f.remove(p);
                            } else {
                                f.push((name, pi));
                            }
                            let msg = if pi == 1 && !on {
                                format!("{name} can now merge without a person. This change is logged and needs an admin's approval.")
                            } else {
                                format!(
                                    "{name}: {} {}",
                                    PERMS[pi].0.to_lowercase(),
                                    if on { "turned off" } else { "allowed" }
                                )
                            };
                            crate::toast::push(this, msg);
                            cx.notify();
                        })),
                ),
        );
    }
    body = body.child(super::lab("Recent runs").mt(px(20.)).mb(px(6.)));
    let runs: Vec<(&str, String, &str, u32)> = if b.n == "eval-bot" {
        vec![
            ("tonight 03:00", "eval-sweep".into(), "3 tests failing", RED),
            ("yesterday", "eval-sweep".into(), "score −0.1%", DIM),
            ("Dec 17", "eval-sweep".into(), "score +0.2%", DIM),
        ]
    } else if b.runs > 0 {
        let back = b.acc.starts_with('6');
        vec![
            ("today", format!("#{}", 400 + b.runs), "accepted", DIM),
            (
                "yesterday",
                format!("#{}", 399 + b.runs),
                if back { "sent back" } else { "accepted" },
                if back { INK } else { DIM },
            ),
            ("Dec 17", format!("#{}", 398 + b.runs), "accepted", DIM),
        ]
    } else {
        vec![]
    };
    if runs.is_empty() {
        body = body.child(text("No runs yet.", 13.5, MUTE));
    }
    for (w, what, res, col) in runs {
        body = body.child(
            div()
                .min_h(px(40.))
                .mb(px(6.))
                .px(px(14.))
                .py(px(6.))
                .rounded(px(10.))
                .bg(c(RAI))
                .flex()
                .items_center()
                .gap(px(12.))
                .child(mono_text(what, 13.5, INK).font_weight(FontWeight::MEDIUM))
                .child(mono_text(w, 13.5, DIM))
                .child(mono_text(res, 13.5, col).ml_auto()),
        );
    }
    let head = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .pt(px(18.))
        .pb(px(8.))
        .px(px(16.))
        .child(
            div()
                .size(px(30.))
                .rounded(px(8.))
                .bg(c(HI))
                .border_1()
                .border_color(c(LINE2))
                .flex()
                .items_center()
                .justify_center()
                .child(icon("bot", 15., INK2)),
        )
        .child(mono_text(b.n, 14., INK).font_weight(FontWeight::SEMIBOLD))
        .child(
            mellifer_ui::button_sm(BtnKind::Ghost)
                .id("team-botx")
                .ml_auto()
                .cursor_pointer()
                .child("✕")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.pages.team.sel = None;
                    cx.notify();
                })),
        );
    Some(
        div()
            .w(px(380.))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(c(LINE))
            .bg(c(INSP))
            .flex()
            .flex_col()
            .child(head)
            .child(body),
    )
}

/// `PERMS`: (title, description).
const PERMS: [(&str, &str); 4] = [
    (
        "Open pull requests",
        "It pushes a branch and opens a PR for review.",
    ),
    (
        "Merge on its own",
        "Off means a person approves every merge.",
    ),
    ("Write to the repo", "Edit files in its worktree."),
    ("Use secrets", "Through the broker, under your policies."),
];

/// `.on2.beat`: a sage ring and soft glow while a node wakes or receives.
fn beat_glow() -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: ca(SAGE, 0.6).into(),
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.),
            inset: false,
        },
        BoxShadow {
            color: ca(SAGE, 0.25).into(),
            offset: point(px(0.), px(0.)),
            blur_radius: px(34.),
            spread_radius: px(0.),
            inset: false,
        },
    ]
}

/// `.on2`: a bot card in the org chart, centred on `x`. `beat` is how long
/// ago its heartbeat rippled, `work` and `sel` are the script's highlight
/// and the selection. Clicking it opens (or closes) its detail.
fn org_node(
    b: &Bot,
    (x, y): (f32, f32),
    (beat, work, sel): (Option<f32>, bool, bool),
    cx: &mut Context<MainView>,
) -> gpui::Stateful<Div> {
    let name = b.n;
    // `.hbr.ping::after`: a sage ring that grows from .4× to 2.4× and fades.
    let ping = beat.map(|age| {
        let k = super::ease_out((age / RIPPLE).clamp(0., 1.));
        let d = 18. * (0.4 + 2. * k);
        div()
            .absolute()
            .left(px((18. - d) / 2.))
            .top(px((18. - d) / 2.))
            .size(px(d))
            .rounded_full()
            .border(px(1.5))
            .border_color(ca(SAGE, 1. - k))
    });
    div()
        .id((
            "team-node",
            BOTS.iter().position(|x| x.n == name).unwrap_or(0),
        ))
        .absolute()
        .left(px(x - NODE_W / 2.))
        .top(px(y))
        .w(px(NODE_W))
        .py(px(11.))
        .px(px(13.))
        .rounded(px(13.))
        .border_1()
        .border_color(c(if work {
            SAGE
        } else if sel {
            0x6E6E69
        } else {
            LINE2
        }))
        .when(!work && !sel, |d| d.hover(|s| s.border_color(c(0x6E6E69))))
        .bg(ca(0x1A1A18, 0.92))
        .when(beat.is_some(), |d| d.shadow(beat_glow()))
        .when(!b.on, |d| d.opacity(0.5))
        .cursor_pointer()
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            let s = &mut this.pages.team.sel;
            *s = if *s == Some(name) { None } else { Some(name) };
            cx.notify();
        }))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(9.))
                .child(
                    div()
                        .relative()
                        .size(px(18.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().size(px(8.)).rounded_full().bg(c(if b.on {
                            SAGE
                        } else {
                            0x5A5A55
                        })))
                        .children(ping),
                )
                .child(mono_text(b.n, 13.5, INK).font_weight(FontWeight::SEMIBOLD))
                .child(text(b.model, 11.5, MUTE).ml_auto()),
        )
        .child(text(b.role, 12.5, INK2).mt(px(6.)).line_height(px(17.5)))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .mt(px(8.))
                .child(mono_text(format!("♥ {}", b.hb), 11.5, MUTE))
                .child(div().flex_1().h(px(3.)).rounded(px(2.)).bg(c(0x2A2A28)))
                .child(mono_text(format!("${:.0}/{}", b.used, b.cap), 11.5, MUTE)),
        )
}

fn demo_access(v: &MainView, cx: &mut Context<MainView>) -> impl IntoElement {
    let flipped = &v.pages.team.flipped;
    let cell = |w: Option<f32>| {
        let d = div()
            .py(px(13.))
            .px(px(16.))
            .border_b_1()
            .border_color(c(LINE))
            .flex()
            .items_center();
        match w {
            Some(w) => d.w(px(w)).flex_none(),
            None => d.flex_1().min_w_0(),
        }
    };
    let mut head = div()
        .flex()
        .bg(c(INSP))
        .child(cell(Some(BOX_COL)).child(mono_text("Box", 13., MUTE)));
    for (t, _) in TEAMS {
        head = head.child(cell(None).child(mono_text(t, 13., MUTE)));
    }
    let mut grid = div()
        .flex()
        .flex_col()
        .rounded(px(13.))
        .border_1()
        .border_color(c(LINE))
        .overflow_hidden()
        .child(head);
    for (bi, (name, own, teams)) in ACCESS.iter().enumerate() {
        let badge = div()
            .ml(px(6.))
            .px(px(8.))
            .py(px(2.))
            .rounded(px(6.))
            .border_1()
            .border_color(c(LINE2))
            .when(*own, |d| d.border_dashed())
            .child(
                text(
                    if *own { "Your own" } else { "Rented" },
                    12.,
                    if *own { MUTE } else { INK2 },
                )
                .line_height(px(15.)),
            );
        let mut row = div().flex().child(
            cell(Some(BOX_COL))
                .gap(px(4.))
                .child(mono_text(*name, 14., INK))
                .child(badge),
        );
        for (ti, has) in teams.iter().enumerate() {
            let on = *has != flipped.contains(&(bi, ti));
            let ck = div()
                .id(("team-acc", bi * 8 + ti))
                .size(px(22.))
                .rounded(px(6.))
                .border(px(1.5))
                .border_color(c(if on { INK } else { BORDER_STRONG }))
                .when(on, |d| d.bg(c(INK)))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(on, |d| d.child(icon("check", 12., WELL)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let f = &mut this.pages.team.flipped;
                    if let Some(p) = f.iter().position(|x| *x == (bi, ti)) {
                        f.remove(p);
                    } else {
                        f.push((bi, ti));
                    }
                    cx.notify();
                }));
            row = row.child(cell(None).child(ck));
        }
        grid = grid.child(row);
    }
    rank("team-rank")
        .child(text(
            "Which team can run agents on which box. People and bots inherit their team's access.",
            14.,
            INK2,
        ))
        .child(grid)
}

/// `.amx` first column: 1.4fr of (1.4 + 3) at 1030px.
const BOX_COL: f32 = 328.;

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::{Agent, Crew, Goal, GoalStatus, Run, RunKind};
    use mellifer_protocol::{CrewView, GoalView};

    fn run(status: RunStatus, cost: f64, at: i64) -> Run {
        Run {
            id: 1,
            crew_id: 1,
            goal_id: Some(1),
            kind: RunKind::Worker,
            agent: Agent::Claude,
            title: "t".into(),
            prompt: "p".into(),
            status,
            session_id: None,
            worktree: None,
            branch: None,
            cost_usd: cost,
            result_text: None,
            denials: serde_json::Value::Null,
            error: None,
            attempt: 1,
            created_at: at,
            started_at: None,
            finished_at: None,
        }
    }

    #[test]
    fn the_script_sends_dots_along_the_edges() {
        // Platform: step 0 wakes the lead, step 1 hands work to flaky-bot.
        assert!(matches!(fx(0, 0.1), Fx::Beat("platform-lead", _)));
        match fx(0, STEP + 0.45) {
            Fx::Travel { from, to, k } => {
                assert_eq!((from, to), ("platform-lead", "flaky-bot"));
                assert!((k - 0.5).abs() < 0.01);
            }
            o => panic!("{o:?}"),
        }
        assert!(matches!(
            fx(0, STEP + TRAVEL + 0.1),
            Fx::Beat("flaky-bot", _)
        ));
        assert_eq!(fx(0, 2. * STEP + 0.1), Fx::Work("flaky-bot"));
        // The last step reports up to the owner, then the script loops.
        match fx(0, 6. * STEP + 0.1) {
            Fx::Travel { to, .. } => assert_eq!(to, "Mira"),
            o => panic!("{o:?}"),
        }
        assert!(matches!(
            fx(0, 7. * STEP + 0.1),
            Fx::Beat("platform-lead", _)
        ));
        let st = State {
            tab: 1,
            ..State::default()
        };
        assert_eq!(frame_interval(&st, false), Some(super::super::FRAME));
        // Reduced motion: no frames, but it still wakes for the next line.
        assert!(frame_interval(&st, true).is_some_and(|d| d > super::super::FRAME));
        assert_eq!(edge_point((0., 0.), (10., 100.), 1.), (10., 100.));
    }

    #[test]
    fn the_conversation_fills_one_line_per_step() {
        let mut st = State {
            tab: 1,
            ..State::default()
        };
        assert!(st.alog.is_empty());
        tick(&mut st, 0.01);
        assert_eq!(st.alog.len(), 1);
        assert_eq!(st.alog[0].1, "platform-lead");
        tick(&mut st, 0.5);
        assert_eq!(st.alog.len(), 1);
        tick(&mut st, STEP);
        assert_eq!(st.alog.len(), 2);
        assert_eq!(st.alog[1].2, LOG[0][1].2);
        for _ in 0..40 {
            tick(&mut st, STEP);
        }
        assert_eq!(st.alog.len(), LOG_MAX);
        switch_org(&mut st, 2);
        assert!(st.alog.is_empty());
        tick(&mut st, 0.01);
        assert_eq!(st.alog[0].1, "ml-lead");
    }

    #[test]
    fn one_row_for_the_local_user() {
        let s = StatusResult {
            version: "0.1.0".into(),
            pid: 1,
            hostname: "mac".into(),
            crews: vec![CrewView {
                crew: Crew {
                    id: 1,
                    name: "c".into(),
                    repo: "/r".into(),
                    test_cmd: None,
                    checkin_minutes: 240,
                    max_parallel: 2,
                    default_budget_usd: 5.,
                    model: None,
                    created_at: 0,
                },
                goals: vec![GoalView {
                    goal: Goal {
                        id: 1,
                        crew_id: 1,
                        text: "g".into(),
                        done_when: None,
                        budget_usd: 5.,
                        spent_usd: 0.,
                        status: GoalStatus::Running,
                        plan_summary: None,
                        branch: None,
                        pr_url: None,
                        note: None,
                        created_at: 0,
                        updated_at: 0,
                    },
                    runs: vec![
                        run(RunStatus::Running, 0.25, 200),
                        run(RunStatus::Succeeded, 0.5, 150),
                        // Last month: not counted.
                        run(RunStatus::Failed, 9., 50),
                    ],
                }],
            }],
            running: 1,
            queued: 0,
            needs_you: 0,
            today_usd: 0.,
            keeping_awake: false,
        };
        let p = live_person(&s, "alek", 100);
        assert_eq!(p.name, "alek");
        assert_eq!(p.agents_now, 1);
        assert!((p.spent_month - 0.75).abs() < 1e-9);
        assert_eq!(live_person(&s, "", 100).name, "You");
    }
}
