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
}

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
    if st.tab != 1 || reduce_motion {
        return None;
    }
    let phase = st.t % STEP;
    Some(if phase < WORK {
        super::FRAME
    } else {
        std::time::Duration::from_secs_f32((STEP - phase).max(0.01))
    })
}

pub fn tick(st: &mut State, dt: f32) {
    st.t += dt;
    if st.t > STEP * 1000. {
        st.t = 0.;
    }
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
    /// The node glows (woke, or a message just landed).
    Beat(&'static str),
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
            Fx::Beat(to)
        } else {
            Fx::None
        }
    } else if msg.starts_with("woke on") {
        if phase < BEAT {
            Fx::Beat(who)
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
            MEMBERS.len(),
            BOTS.len()
        );
        let body = match tab {
            0 => demo_people(v, cx).into_any_element(),
            1 => demo_orgs(v, cx).into_any_element(),
            _ => demo_access(v, cx).into_any_element(),
        };
        return page()
            .child(top("Team", Some(sub.into()), right))
            .child(sbody().child(body))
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
        (Some(_), 1) => empty(
            "No bot orgs",
            "Mellifer doesn't run bots with their own heartbeat yet. Each crew plans its goals with a lead run and does the work in worker runs.",
        )
        .into_any_element(),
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
    col: usize,
    options: &'static [&'static str],
    value: &str,
    v: &MainView,
    cx: &mut Context<MainView>,
) -> Div {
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
                .child(cell_select(mi, 0, &ROLES, role, v, cx))
                .child(cell_select(mi, 1, &TEAM_NAMES, team, v, cx))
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
    let invite_box = v.inputs.invite.clone();
    let invite = div()
        .flex()
        .gap(px(8.))
        .max_w(px(520.))
        .child(super::text_box(&v.inputs.invite).flex_1())
        .child(
            button(BtnKind::Default)
                .id("team-invite")
                .cursor_pointer()
                .child("Invite")
                .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                    invite_box.update(cx, |s, cx| s.set_value("", window, cx));
                })),
        );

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

/// Org chart width: rank content 1032 − 440 conversation − 14 gap.
const ORG_W: f32 = 578.;
const NODE_W: f32 = 232.;
const HUMAN_H: f32 = 48.;
const BOT_H: f32 = 112.;

fn demo_orgs(v: &MainView, cx: &mut Context<MainView>) -> impl IntoElement {
    let org = v.pages.team.org.min(2);
    let (_, owner) = TEAMS[org];
    let lead = BOTS.iter().find(|b| b.team == org && b.lead);
    let workers: Vec<&Bot> = BOTS.iter().filter(|b| b.team == org && !b.lead).collect();

    // Node positions (centre x, top y), like `orgNodes()`.
    let owner_pos = (ORG_W / 2., 24.);
    let lead_pos = (ORG_W / 2., 140.);
    let n = workers.len().max(1) as f32;
    let wpos: Vec<(f32, f32)> = (0..workers.len())
        .map(|i| (ORG_W * (i as f32 + 0.5) / n, 340.))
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
    let step = if rm {
        Fx::None
    } else {
        fx(org, v.pages.team.t)
    };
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
        Fx::Beat(n) => Some(n),
        _ => None,
    };
    let work = match step {
        Fx::Work(n) => Some(n),
        _ => None,
    };

    let edges = {
        let wpos = wpos.clone();
        canvas(
            |_, _, _| (),
            move |b, _, window, _| {
                let o = b.origin;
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
        .when(beat == Some(owner), |d| d.shadow(beat_glow()));

    let mut chart = div()
        .relative()
        .w(px(ORG_W))
        .flex_none()
        .h(px(540.))
        .rounded(px(16.))
        .border_1()
        .border_color(c(LINE))
        .bg(c(0x0D0D0C))
        .overflow_hidden()
        .child(edges)
        .child(human);
    if let Some(l) = lead {
        chart = chart.child(org_node(l, lead_pos, beat == Some(l.n), work == Some(l.n)));
    }
    for (b, p) in workers.iter().zip(wpos.iter()) {
        chart = chart.child(org_node(b, *p, beat == Some(b.n), work == Some(b.n)));
    }

    let mut log = div().flex().flex_col().gap(px(2.));
    for (tm, w, m, kind) in LOG[org].iter().rev() {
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
                .child(mono_text(*tm, 12., DIM).w(px(42.)).flex_none().pt(px(1.)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(mono_text(*w, 12.5, INK).font_weight(FontWeight::MEDIUM))
                        .child(text(*m, 13., mc).font_weight(weight).line_height(px(19.))),
                ),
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
        .child(log)
        .child(
            div()
                .flex()
                .gap(px(8.))
                .mt(px(10.))
                .child(super::text_box(&v.inputs.crew[org]).flex_1())
                .child({
                    let crew_box = v.inputs.crew[org].clone();
                    button(BtnKind::Default)
                        .id("team-crew-send")
                        .cursor_pointer()
                        .child("Send")
                        .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                            crew_box.update(cx, |s, cx| s.set_value("", window, cx));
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
                    v.pages.team.org = i;
                    v.pages.team.t = 0.;
                }))
                .child(
                    div().ml_auto().child(
                        button(BtnKind::Default)
                            .id("team-wake")
                            .cursor_pointer()
                            .child("Wake the lead now")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.pages.team.t = 0.;
                                cx.notify();
                            })),
                    ),
                )
                .child(button(BtnKind::Primary).child("New bot")),
        )
        .child(text(
            "Each bot wakes on its heartbeat, checks its goals and inbox, delegates down and reports up. One shared conversation per crew.",
            13.5,
            MUTE,
        ))
        .child(div().flex().gap(px(14.)).child(chart).child(convo))
}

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

/// `.on2`: a bot card in the org chart, centred on `x`; `beat` and `work`
/// are the script's highlights.
fn org_node(b: &Bot, (x, y): (f32, f32), beat: bool, work: bool) -> Div {
    div()
        .absolute()
        .left(px(x - NODE_W / 2.))
        .top(px(y))
        .w(px(NODE_W))
        .py(px(11.))
        .px(px(13.))
        .rounded(px(13.))
        .border_1()
        .border_color(c(if work { SAGE } else { LINE2 }))
        .bg(ca(0x1A1A18, 0.92))
        .when(beat, |d| d.shadow(beat_glow()))
        .when(!b.on, |d| d.opacity(0.5))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(9.))
                .child(
                    div()
                        .size(px(18.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().size(px(8.)).rounded_full().bg(c(if b.on {
                            SAGE
                        } else {
                            0x5A5A55
                        }))),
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
        assert_eq!(fx(0, 0.1), Fx::Beat("platform-lead"));
        match fx(0, STEP + 0.45) {
            Fx::Travel { from, to, k } => {
                assert_eq!((from, to), ("platform-lead", "flaky-bot"));
                assert!((k - 0.5).abs() < 0.01);
            }
            o => panic!("{o:?}"),
        }
        assert_eq!(fx(0, STEP + TRAVEL + 0.1), Fx::Beat("flaky-bot"));
        assert_eq!(fx(0, 2. * STEP + 0.1), Fx::Work("flaky-bot"));
        // The last step reports up to the owner, then the script loops.
        match fx(0, 6. * STEP + 0.1) {
            Fx::Travel { to, .. } => assert_eq!(to, "Mira"),
            o => panic!("{o:?}"),
        }
        assert_eq!(fx(0, 7. * STEP + 0.1), Fx::Beat("platform-lead"));
        let st = State {
            tab: 1,
            ..State::default()
        };
        assert!(frame_interval(&st, false).is_some());
        assert!(frame_interval(&st, true).is_none());
        assert_eq!(edge_point((0., 0.), (10., 100.), 1.), (10., 100.));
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
