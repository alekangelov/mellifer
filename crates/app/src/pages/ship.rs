//! The ship page: pull requests, the merge train and conflicts between
//! agents. Reference: docs/screenshots/prototype-ship.png (`#v-ship`,
//! `renderShip()`, `radarSVG()`, `PRS`, `OVL`).
//!
//! Live, the KPIs and the rows come from the crews' goals. The conflict
//! radar, the merge train and the cost-by-person panel are demo-only:
//! Mellifer doesn't detect overlaps, run a merge train or know people yet.

use gpui::{
    AnyElement, Bounds, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, PathBuilder, Pixels, SharedString, StatefulInteractiveElement, Styled, canvas,
    div, point, prelude::FluentBuilder, px, quad,
};
use mellifer_core::GoalStatus;
use mellifer_protocol::StatusResult;
use mellifer_ui::{BtnKind, Tone, button, button_sm, c, ca, color::*, mono_text, pill_tone, text};

use super::{empty, rank, top, usd};
use crate::view::MainView;

/// Demo: what was done to the pull requests and overlaps this session.
#[derive(Default)]
pub struct State {
    /// Failures sent to the agent: checks rerun, then go green.
    fixing: Vec<u32>,
    fixed: Vec<u32>,
    /// Review comments sent to the agent.
    cmts_sent: Vec<u32>,
    /// Conflicts the agent is resolving, then resolved.
    resolving: Vec<u32>,
    resolved: Vec<u32>,
    /// Conflict radar rows dealt with, and what happened (`o.done`).
    ovl_done: [Option<String>; 3],
}

impl State {
    fn ci_fail(&self, p: &Pr) -> bool {
        p.ci_fail && !self.fixing.contains(&p.n) && !self.fixed.contains(&p.n)
    }
}

// ------------------------------------------------------------------ demo

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ck {
    Pass,
    Fail,
    Run,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rev {
    Approved,
    Changes,
    Pending,
}

struct Pr {
    n: u32,
    title: &'static str,
    sess: &'static str,
    checks: &'static [Ck],
    ci_fail: bool,
    rev: Rev,
    cmts: usize,
    cost: f64,
    by: &'static str,
    draft: bool,
    conflict: bool,
}

/// `PRS` from the prototype.
const PRS: [Pr; 5] = [
    Pr {
        n: 417,
        title: "Stop the login redirect loop when the session expires",
        sess: "fix-auth-redirect",
        checks: &[Ck::Pass, Ck::Fail, Ck::Pass],
        ci_fail: true,
        rev: Rev::Changes,
        cmts: 1,
        cost: 0.84,
        by: "Alek",
        draft: false,
        conflict: false,
    },
    Pr {
        n: 415,
        title: "Memoize price per line item",
        sess: "checkout-perf",
        checks: &[Ck::Pass, Ck::Pass, Ck::Pass],
        ci_fail: false,
        rev: Rev::Approved,
        cmts: 0,
        cost: 3.12,
        by: "Mira",
        draft: false,
        conflict: false,
    },
    Pr {
        n: 416,
        title: "Back off webhook retries and fix the flaky test",
        sess: "webhook-retry",
        checks: &[Ck::Pass, Ck::Pass],
        ci_fail: false,
        rev: Rev::Approved,
        cmts: 0,
        cost: 1.40,
        by: "flaky-bot",
        draft: false,
        conflict: false,
    },
    Pr {
        n: 419,
        title: "Cursor pagination for GET /orders",
        sess: "add-pagination",
        checks: &[Ck::Run, Ck::Run],
        ci_fail: false,
        rev: Rev::Pending,
        cmts: 0,
        cost: 0.62,
        by: "Mira",
        draft: true,
        conflict: false,
    },
    Pr {
        n: 414,
        title: "Move web to Vite",
        sess: "migrate-to-vite",
        checks: &[Ck::Pass, Ck::Pass],
        ci_fail: false,
        rev: Rev::Pending,
        cmts: 1,
        cost: 1.10,
        by: "Jonas",
        draft: false,
        conflict: true,
    },
];

/// `OVL`: a × b, where, label, tone, why.
const OVL: [(&str, &str, &str, &str, Tone, &str); 3] = [
    (
        "checkout-perf",
        "add-pagination",
        "src/orders/query.ts · lines 40 to 62",
        "Will conflict",
        Tone::Red,
        "Both rewrite the same query builder. Merging #415 first means add-pagination has to rebase.",
    ),
    (
        "migrate-to-vite",
        "a11y-pass",
        "src/forms/*.tsx · imports",
        "Likely conflict",
        Tone::Amb,
        "The Vite move rewrites imports that a11y-pass also edits in 6 forms.",
    ),
    (
        "fix-auth-redirect",
        "webhook-retry",
        "src/lib/http.ts",
        "Safe",
        Tone::Sage,
        "Same file, different functions. Git merges these cleanly.",
    ),
];

/// Radar nodes, clockwise from the top, and whether each needs you.
const NODES: [(&str, bool); 6] = [
    ("fix-auth-redirect", true),
    ("checkout-perf", false),
    ("add-pagination", false),
    ("webhook-retry", false),
    ("migrate-to-vite", true),
    ("a11y-pass", true),
];

/// Cost per merged PR: who, bar fraction, is a bot, cost, count.
const COST: [(&str, f32, bool, &str, &str); 6] = [
    ("deps-bot", 0.10, true, "$0.62", "11 merged"),
    ("flaky-bot", 0.23, true, "$1.40", "4 merged"),
    ("review-bot", 0.02, true, "$0.09", "58 reviews"),
    ("Jonas", 0.82, false, "$4.90", "6 merged"),
    ("Mira", 0.85, false, "$5.10", "9 merged"),
    ("Alek", 0.95, false, "$5.70", "7 merged"),
];

/// A radar node's centre in the 400×400 viewBox (`radarSVG()`).
fn node_pos(i: usize) -> (f32, f32) {
    let a = i as f32 / NODES.len() as f32 * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
    let r = if i % 2 == 1 { 120. } else { 150. };
    (200. + r * a.cos(), 200. + r * a.sin())
}

fn node_ix(name: &str) -> usize {
    NODES.iter().position(|(n, _)| *n == name).unwrap_or(0)
}

// ------------------------------------------------------------------ live

#[derive(Debug, Clone, PartialEq)]
struct Row {
    branch: String,
    goal: String,
    crew: String,
    status: GoalStatus,
    cost: f64,
    pr_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct LiveKpis {
    open_prs: usize,
    failing: usize,
    /// Average spend of done goals, None when there are none.
    cost_per_done: Option<f64>,
    done: usize,
}

fn live_kpis(st: &StatusResult) -> LiveKpis {
    let goals = st
        .crews
        .iter()
        .flat_map(|c| c.goals.iter().map(|g| &g.goal));
    let (mut open_prs, mut failing, mut done, mut spent) = (0, 0, 0, 0.0);
    for g in goals {
        match g.status {
            GoalStatus::Done => {
                done += 1;
                spent += g.spent_usd;
                if g.pr_url.is_some() {
                    open_prs += 1;
                }
            }
            GoalStatus::Failed => failing += 1,
            _ => {}
        }
    }
    LiveKpis {
        open_prs,
        failing,
        cost_per_done: (done > 0).then(|| spent / done as f64),
        done,
    }
}

/// One row per goal that has a branch, newest first.
fn live_rows(st: &StatusResult) -> Vec<Row> {
    let mut v: Vec<(i64, Row)> = st
        .crews
        .iter()
        .flat_map(|cv| {
            cv.goals.iter().filter_map(move |gv| {
                let g = &gv.goal;
                g.branch.as_ref().map(|b| {
                    (
                        g.updated_at,
                        Row {
                            branch: b.clone(),
                            goal: g.text.clone(),
                            crew: cv.crew.name.clone(),
                            status: g.status,
                            cost: g.spent_usd,
                            pr_url: g.pr_url.clone(),
                        },
                    )
                })
            })
        })
        .collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.0));
    v.into_iter().map(|(_, r)| r).collect()
}

// ------------------------------------------------------------------ render

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let header = top(
        "Ship",
        Some(SharedString::from(
            "Pull requests, the merge train and conflicts between agents",
        )),
        button(BtnKind::Default).child("Draft a pull request"),
    );
    let body = if v.model.demo {
        demo_body(v, cx)
    } else {
        live_body(v, cx)
    };
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(header)
        .child(body)
        .into_any_element()
}

/// The ship page's KPI tile: 26px value, dim 12.5px line.
fn kpi(k: impl Into<SharedString>, v: impl Into<SharedString>, s: impl Into<SharedString>) -> Div {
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
            text(v, 26., INK)
                .mt(px(4.))
                .font_weight(FontWeight::SEMIBOLD),
        )
        .child(text(s, 12.5, DIM))
}

/// `.panel` with an `h4` title and optional right-hand part.
fn panel(title: impl Into<SharedString>, right: Option<Div>) -> Div {
    div()
        .bg(c(RAI))
        .rounded(px(14.))
        .border_1()
        .border_color(c(LINE))
        .py(px(16.))
        .px(px(18.))
        .flex()
        .flex_col()
        .child(
            div()
                .mb(px(4.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    text(title, 15., INK)
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_nowrap(),
                )
                .child(div().flex_1())
                .children(right),
        )
}

fn demo_body(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let st = &v.pages.ship;
    let fail = PRS.iter().filter(|p| st.ci_fail(p)).count();
    let kpis = div()
        .flex()
        .gap(px(12.))
        .child(kpi(
            "Open pull requests",
            PRS.len().to_string(),
            "across 2 projects",
        ))
        .child(kpi(
            "Failing checks",
            fail.to_string(),
            "one click sends them to the agent",
        ))
        .child(kpi(
            "In the merge train",
            "2",
            "tested on top of each other",
        ))
        .child(kpi(
            "Cost per merged PR",
            "$4.12",
            "median this week · bots $2.80, people $5.40",
        ));

    // Conflict radar.
    let mut ovl = div().flex().flex_col().gap(px(8.)).mt(px(12.));
    for (oi, (a, b, wh, label, tone, why)) in OVL.into_iter().enumerate() {
        let done = st.ovl_done[oi].clone();
        ovl = ovl.child(
            div()
                .flex()
                .items_start()
                .gap(px(10.))
                .py(px(10.))
                .px(px(12.))
                .rounded(px(10.))
                .bg(c(0x151514))
                .child(pill_tone(label, tone))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            mono_text(format!("{a} × {b}"), 12.5, INK)
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(mono_text(wh, 12., DIM))
                        .child(text(why, 13.5, INK2).mt(px(4.)).line_height(px(20.)))
                        .when_some(done.clone(), |d, t| {
                            d.child(text(t, 12.5, SAGE).mt(px(6.)))
                        })
                        .when(tone != Tone::Sage && done.is_none(), |d| {
                            d.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .mt(px(8.))
                                    .child(
                                        button_sm(BtnKind::Default)
                                            .id(("ship-ovq", oi))
                                            .cursor_pointer()
                                            .child(format!("Queue {b} behind {a}"))
                                            .on_click(cx.listener(
                                                move |this, _: &ClickEvent, _, cx| {
                                                    this.pages.ship.ovl_done[oi] = Some(format!(
                                                        "{b} will rebase after {a} merges. Both agents know."
                                                    ));
                                                    cx.notify();
                                                },
                                            )),
                                    )
                                    .child(
                                        button_sm(BtnKind::Ghost)
                                            .id(("ship-ovt", oi))
                                            .cursor_pointer()
                                            .child("Tell both agents")
                                            .on_click(cx.listener(
                                                move |this, _: &ClickEvent, _, cx| {
                                                    this.pages.ship.ovl_done[oi] =
                                                        Some("Both agents were told.".into());
                                                    cx.notify();
                                                },
                                            )),
                                    ),
                            )
                        }),
                ),
        );
    }
    let radar_panel = panel("Conflict radar", Some(pill_tone("live", Tone::Mute)))
        .w(px(420.))
        .flex_none()
        .child(text(
            "Which running agents are about to step on each other",
            13.,
            MUTE,
        ))
        .child(div().mt(px(10.)).flex().justify_center().child(radar(380.)))
        .child(ovl);

    // Merge train.
    let train_panel = panel(
        "Merge train",
        Some(
            text(
                "Each PR is tested on top of the one ahead, then merged in order",
                12.5,
                MUTE,
            )
            .whitespace_nowrap(),
        ),
    )
    .child(
        div()
            .relative()
            .pt(px(14.))
            .px(px(2.))
            .pb(px(6.))
            .flex()
            .gap(px(10.))
            .child(dashes())
            .child(car(
                415,
                "testing on main",
                "Memoize price per line item",
                true,
                0.18,
            ))
            .child(car(
                416,
                "waits for #415",
                "Back off webhook retries and fix the flaky test",
                false,
                0.,
            )),
    );

    // Cost per merged PR.
    let mut cost = panel(
        "Cost per merged PR, by who did the work",
        Some(text("this week · model spend plus box time", 12.5, MUTE).whitespace_nowrap()),
    )
    .flex_1();
    for (who, frac, bot, usd_s, n) in COST {
        cost = cost.child(
            div()
                .mt(px(10.))
                .flex()
                .items_center()
                .gap(px(12.))
                .child(mono_text(who, 12.5, INK).w(px(110.)).flex_none())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(6.))
                        .rounded(px(3.))
                        .bg(c(0x2A2A27))
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(frac))
                                .rounded(px(3.))
                                .bg(c(if bot { SAGE } else { INK2 })),
                        ),
                )
                .child(
                    div()
                        .w(px(130.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .whitespace_nowrap()
                        .child(text(usd_s, 13.5, INK).font_weight(FontWeight::BOLD))
                        .child(text(format!(" · {n}"), 13.5, MUTE)),
                ),
        );
    }

    let grid = div()
        .flex()
        .items_start()
        .gap(px(16.))
        .child(radar_panel)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .self_stretch()
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(train_panel)
                .child(cost),
        );

    // Pull requests.
    let mut prs = panel("Pull requests", None);
    for (ix, p) in PRS.iter().enumerate() {
        prs = prs.child(pr_row(p, ix == 0, st, cx));
    }

    rank("ship")
        .child(kpis)
        .child(grid)
        .child(prs)
        .into_any_element()
}

/// One row of the demo pull request table (`.prt`).
fn pr_row(p: &Pr, first: bool, st: &State, cx: &mut Context<MainView>) -> Div {
    let n = p.n;
    let sess = p.sess;
    let fixing = st.fixing.contains(&n);
    let fixed = st.fixed.contains(&n);
    let conflict = p.conflict && !st.resolved.contains(&n);
    let (rev, tone) = match p.rev {
        Rev::Approved => ("Approved", Tone::Sage),
        Rev::Changes => ("Changes asked", Tone::Red),
        Rev::Pending => ("Needs review", Tone::Mute),
    };
    let chip = |t: &'static str, col: u32, border: u32| {
        div()
            .ml(px(6.))
            .px(px(6.))
            .rounded(px(5.))
            .border_1()
            .border_color(c(border))
            .child(mono_text(t, 11.5, col).line_height(px(16.)))
    };
    let mut checks = div().flex().gap(px(3.)).w(px(40.)).flex_none();
    for ck in p.checks {
        let d = div().size(px(9.)).rounded_full();
        let ck = match ck {
            _ if fixed => &Ck::Pass,
            Ck::Fail if fixing => &Ck::Run,
            ck => ck,
        };
        checks = checks.child(match ck {
            Ck::Pass => d.bg(c(SAGE)),
            Ck::Fail => d.bg(c(RED)),
            Ck::Run => d.border(px(1.5)).border_color(c(MUTE)),
        });
    }
    let mut acts = div().flex().gap(px(6.)).flex_none();
    if st.ci_fail(p) {
        acts = acts.child(
            button_sm(BtnKind::Default)
                .id(("ship-fix", n as usize))
                .cursor_pointer()
                .child("Send failure to agent")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.pages.ship.fixing.push(n);
                    crate::toast::push(this, format!("Sent to {sess}"));
                    super::after(cx, std::time::Duration::from_secs(6), move |v| {
                        let st = &mut v.pages.ship;
                        st.fixing.retain(|x| *x != n);
                        st.fixed.push(n);
                        crate::toast::push(v, format!("#{n} is green again"));
                    });
                    cx.notify();
                })),
        );
    }
    if p.cmts > 0 && !st.cmts_sent.contains(&n) {
        acts = acts.child(
            button_sm(BtnKind::Default)
                .id(("ship-cm", n as usize))
                .cursor_pointer()
                .child(format!(
                    "Send {} comment{} to agent",
                    p.cmts,
                    if p.cmts > 1 { "s" } else { "" }
                ))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.pages.ship.cmts_sent.push(n);
                    crate::toast::push(this, format!("Sent to {sess}"));
                    cx.notify();
                })),
        );
    }
    if conflict {
        let busy = st.resolving.contains(&n);
        acts = acts.child(
            button_sm(BtnKind::Default)
                .id(("ship-cf", n as usize))
                .when(busy, |b| b.opacity(0.5))
                .when(!busy, |b| b.cursor_pointer())
                .child(if busy {
                    "Resolving…"
                } else {
                    "Let the agent resolve"
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if this.pages.ship.resolving.contains(&n) {
                        return;
                    }
                    this.pages.ship.resolving.push(n);
                    crate::toast::push(this, format!("Sent to {sess}"));
                    super::after(cx, std::time::Duration::from_secs(5), move |v| {
                        let st = &mut v.pages.ship;
                        st.resolving.retain(|x| *x != n);
                        st.resolved.push(n);
                        crate::toast::push(v, format!("{sess} resolved the conflict in #{n}"));
                    });
                    cx.notify();
                })),
        );
    }
    acts = acts.child(if p.rev == Rev::Approved {
        button_sm(BtnKind::Default).child("Diff")
    } else {
        button_sm(BtnKind::Primary).child("Review")
    });
    div()
        .flex()
        .items_center()
        .gap(px(16.))
        .py(px(11.))
        .px(px(8.))
        .when(!first, |d| d.border_t_1().border_color(c(LINE)))
        .child(
            mono_text(format!("#{}", p.n), 13.5, INK)
                .w(px(40.))
                .flex_none(),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(
                            text(p.title, 13.5, INK)
                                .font_weight(FontWeight::MEDIUM)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        )
                        .when(p.draft, |d| d.child(chip("draft", MUTE, LINE2)))
                        .when(conflict, |d| d.child(chip("conflict", RED, 0x5A3A34))),
                )
                .child(div().flex().child(mono_text(p.sess, 12.5, DIM)).child(text(
                    format!(" · {} · {}", p.by, usd(p.cost)),
                    12.5,
                    DIM,
                ))),
        )
        .child(checks)
        .child(pill_tone(rev, tone))
        .child(acts)
}

/// `.train::before`: a dashed line through the middle of the train.
fn dashes() -> Div {
    let mut row = div()
        .absolute()
        .left_0()
        .right_0()
        .top(px(47.))
        .h(px(2.))
        .overflow_hidden()
        .flex()
        .gap(px(6.));
    for _ in 0..120 {
        row = row.child(div().w(px(10.)).h_full().flex_none().bg(c(0x33332F)));
    }
    row
}

/// `.car`: one pull request in the merge train.
fn car(n: u32, state: &'static str, title: &'static str, go: bool, progress: f32) -> Div {
    div()
        .min_w(px(200.))
        .flex_none()
        .bg(c(0x151514))
        .border_1()
        .border_color(c(if go { SAGE } else { LINE2 }))
        .rounded(px(12.))
        .py(px(10.))
        .px(px(12.))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(mono_text(format!("#{n}"), 13., INK).font_weight(FontWeight::BOLD))
                .child(text(state, 12., MUTE)),
        )
        .child(text(title, 13., INK2).mt(px(4.)))
        .child(
            div()
                .mt(px(8.))
                .h(px(4.))
                .rounded(px(2.))
                .bg(c(0x2A2A27))
                .overflow_hidden()
                .child(div().h_full().w(gpui::relative(progress)).bg(c(SAGE))),
        )
}

/// The conflict radar (`radarSVG()`), `size` px square: rings, a static
/// sweep wedge, the overlap lines, the agents and their names.
fn radar(size: f32) -> Div {
    let k = size / 400.;
    let draw = canvas(
        |_, _, _| (),
        move |b: Bounds<Pixels>, _, window, _| {
            let o = b.origin;
            let at = |x: f32, y: f32| point(o.x + px(x * k), o.y + px(y * k));
            let circle = |cx: f32, cy: f32, r: f32| Bounds {
                origin: at(cx - r, cy - r),
                size: gpui::size(px(2. * r * k), px(2. * r * k)),
            };
            // Rings.
            for r in [60., 120., 180.] {
                window.paint_quad(quad(
                    circle(200., 200., r),
                    px(r * k),
                    gpui::transparent_black(),
                    px(1.),
                    c(LINE),
                    gpui::BorderStyle::Solid,
                ));
            }
            // Sweep wedge from 12 o'clock towards (327, 73): stacked wedges
            // of growing radius fake the radial gradient (0.25 → 0 alpha).
            let (ex, ey) = (327. - 200., 73. - 200.);
            let el = f32::sqrt(ex * ex + ey * ey);
            let steps = 14;
            for i in (1..=steps).rev() {
                let r = 180. * i as f32 / steps as f32;
                let mut p = PathBuilder::fill();
                p.move_to(at(200., 200.));
                p.line_to(at(200., 200. - r));
                p.arc_to(
                    point(px(r * k), px(r * k)),
                    px(0.),
                    false,
                    true,
                    at(200. + ex / el * r, 200. + ey / el * r),
                );
                p.close();
                if let Ok(path) = p.build() {
                    window.paint_path(path, ca(SAGE, 0.02));
                }
            }
            // Overlap lines.
            for (a, bn, _, _, tone, _) in OVL {
                let (x1, y1) = node_pos(node_ix(a));
                let (x2, y2) = node_pos(node_ix(bn));
                let (col, w) = match tone {
                    Tone::Red => (RED, 2.5),
                    Tone::Sage => (SAGE, 1.5),
                    _ => (AMB, 1.5),
                };
                let mut p = PathBuilder::stroke(px(w * k));
                if tone == Tone::Sage {
                    p = p.dash_array(&[px(4. * k), px(4. * k)]);
                }
                p.move_to(at(x1, y1));
                p.line_to(at(x2, y2));
                if let Ok(path) = p.build() {
                    window.paint_path(path, ca(col, 0.85));
                }
            }
            // Agents.
            for (i, (_, needs)) in NODES.iter().enumerate() {
                let (x, y) = node_pos(i);
                window.paint_quad(quad(
                    circle(x, y, 7.),
                    px(7. * k),
                    c(if *needs { INK } else { SAGE }),
                    px(0.),
                    gpui::transparent_black(),
                    gpui::BorderStyle::Solid,
                ));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();

    let mut d = div().relative().size(px(size)).flex_none().child(draw);
    for (i, (name, _)) in NODES.iter().enumerate() {
        let (x, y) = node_pos(i);
        // SVG text baseline, 11px: above the dot in the top half.
        let base = if y < 200. { y - 14. } else { y + 22. };
        d = d.child(
            div()
                .absolute()
                .left(px((x - 90.) * k))
                .w(px(180. * k))
                .top(px((base - 10.) * k))
                .flex()
                .justify_center()
                .child(mono_text(*name, 11. * k, MUTE).line_height(px(13.))),
        );
    }
    d
}

fn live_body(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let Some(st) = v.model.live.as_ref() else {
        return empty(
            "Not connected",
            "Mellifer can't reach melliferd yet. Pull requests show up here once it's running.",
        )
        .into_any_element();
    };
    let k = live_kpis(st);
    let kpis = div()
        .flex()
        .gap(px(12.))
        .child(kpi(
            "Open pull requests",
            k.open_prs.to_string(),
            "from goals the crews finished",
        ))
        .child(kpi(
            "Failing",
            k.failing.to_string(),
            if k.failing > 0 {
                "goals that stopped"
            } else {
                "no failed goals"
            },
        ))
        .child(kpi("In the merge train", "0", "not in this build"))
        .child(kpi(
            "Cost per merged goal",
            k.cost_per_done.map(usd).unwrap_or_else(|| "—".into()),
            match k.done {
                0 => "no goals done yet".to_string(),
                1 => "1 goal done".to_string(),
                n => format!("average of {n} goals done"),
            },
        ));

    let rows = live_rows(st);
    let mut list = panel("Goal branches", None);
    if rows.is_empty() {
        list = list.child(
            text(
                "No branches yet. A goal gets one when its crew merges the work.",
                13.5,
                MUTE,
            )
            .py(px(8.)),
        );
    }
    for (ix, r) in rows.into_iter().enumerate() {
        let (label, tone) = status_pill(r.status);
        let pr = r.pr_url.clone().map(|url| {
            button_sm(BtnKind::Default)
                .id(("ship-pr", ix))
                .cursor_pointer()
                .child("Pull request")
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    super::open_web_url(&url, cx);
                }))
        });
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap(px(16.))
                .py(px(11.))
                .px(px(8.))
                .when(ix > 0, |d| d.border_t_1().border_color(c(LINE)))
                .child(
                    mono_text(r.branch, 13., INK)
                        .w(px(300.))
                        .flex_none()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            text(r.goal, 13.5, INK)
                                .font_weight(FontWeight::MEDIUM)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        )
                        .child(mono_text(r.crew, 12.5, DIM)),
                )
                .child(pill_tone(label, tone))
                .child(
                    mono_text(usd(r.cost), 13., MUTE)
                        .w(px(60.))
                        .flex_none()
                        .flex()
                        .justify_end(),
                )
                .child(
                    div()
                        .w(px(110.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .children(pr),
                ),
        );
    }

    rank("ship").child(kpis).child(list).into_any_element()
}

fn status_pill(s: GoalStatus) -> (&'static str, Tone) {
    match s {
        GoalStatus::Planning => ("Planning", Tone::Mute),
        GoalStatus::Running => ("Running", Tone::Amb),
        GoalStatus::Paused => ("Paused", Tone::Amb),
        GoalStatus::Merging => ("Merging", Tone::Amb),
        GoalStatus::Done => ("Done", Tone::Sage),
        GoalStatus::Failed => ("Failed", Tone::Red),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::{Crew, Goal};
    use mellifer_protocol::{CrewView, GoalView};

    fn goal(id: i64, status: GoalStatus, spent: f64, branch: bool, pr: bool) -> GoalView {
        GoalView {
            goal: Goal {
                id,
                crew_id: 1,
                text: format!("goal {id}"),
                done_when: None,
                budget_usd: 1.0,
                spent_usd: spent,
                status,
                plan_summary: None,
                branch: branch.then(|| format!("mellifer/goal-{id}")),
                pr_url: pr.then(|| format!("https://x/pull/{id}")),
                note: None,
                created_at: 0,
                updated_at: id,
            },
            runs: Vec::new(),
        }
    }

    fn status(goals: Vec<GoalView>) -> StatusResult {
        StatusResult {
            version: "0".into(),
            pid: 1,
            hostname: "mac".into(),
            crews: vec![CrewView {
                crew: Crew {
                    id: 1,
                    name: "stats".into(),
                    repo: "/tmp/stats".into(),
                    test_cmd: None,
                    checkin_minutes: 30,
                    max_parallel: 2,
                    default_budget_usd: 1.0,
                    model: None,
                    created_at: 0,
                },
                goals,
            }],
            running: 0,
            queued: 0,
            needs_you: 0,
            today_usd: 0.0,
            keeping_awake: false,
        }
    }

    #[test]
    fn kpis_from_goals() {
        let st = status(vec![
            goal(1, GoalStatus::Done, 0.20, true, true),
            goal(2, GoalStatus::Done, 0.40, true, false),
            goal(3, GoalStatus::Failed, 0.10, false, false),
            goal(4, GoalStatus::Running, 0.05, false, false),
        ]);
        let k = live_kpis(&st);
        assert_eq!(k.open_prs, 1);
        assert_eq!(k.failing, 1);
        assert_eq!(k.done, 2);
        assert!((k.cost_per_done.unwrap() - 0.30).abs() < 1e-9);
        assert_eq!(live_kpis(&status(vec![])).cost_per_done, None);
    }

    #[test]
    fn rows_are_goal_branches_newest_first() {
        let st = status(vec![
            goal(1, GoalStatus::Done, 0.2, true, true),
            goal(2, GoalStatus::Running, 0.1, false, false),
            goal(3, GoalStatus::Merging, 0.3, true, false),
        ]);
        let rows = live_rows(&st);
        let br: Vec<&str> = rows.iter().map(|r| r.branch.as_str()).collect();
        assert_eq!(br, ["mellifer/goal-3", "mellifer/goal-1"]);
        assert_eq!(rows[1].pr_url.as_deref(), Some("https://x/pull/1"));
    }

    #[test]
    fn radar_nodes_match_the_prototype() {
        let (x, y) = node_pos(0);
        assert!((x - 200.).abs() < 1e-3 && (y - 50.).abs() < 1e-3);
        let (x, y) = node_pos(3);
        assert!((x - 200.).abs() < 1e-3 && (y - 320.).abs() < 1e-3);
    }
}
