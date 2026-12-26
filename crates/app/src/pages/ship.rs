//! The ship page: pull requests, the merge train and conflicts between
//! agents. Reference: docs/screenshots/prototype-ship.png (`#v-ship`,
//! `renderShip()`, `radarSVG()`, `PRS`, `OVL`).
//!
//! Live, the KPIs and the rows come from the crews' goals: a row opens the
//! goal's diff (`review::open_diff`) or, before it has a branch, the session
//! working on it. The conflict radar, the merge train and the cost-by-person
//! panel are demo-only: Mellifer doesn't detect overlaps, run a merge train
//! or know people yet.

use gpui::{
    AnyElement, Bounds, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, PathBuilder, Pixels, SharedString, Stateful, StatefulInteractiveElement, Styled,
    canvas, div, point, prelude::FluentBuilder, quad,
};
use mellifer_core::{GoalStatus, RunStatus};
use mellifer_protocol::{GoalView, StatusResult, method};
use mellifer_ui::{
    BtnKind, Tone, button, button_sm, c, ca, color::*, mono_text, pill_tone, px, rd, text, ts,
};

use super::{Page, rank, review, top, usd};
use crate::live::Command;
use crate::model::Reply;
use crate::view::MainView;

/// Demo: what was done to the pull requests and overlaps this session.
/// Live: only the filter.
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
    /// Pull requests opened with "Draft a pull request", oldest first.
    drafted: Vec<Pr>,
    /// Reviews given in the diff view, by PR number.
    revs: Vec<(u32, Rev)>,
    /// The diff view (`#dview`) over the page.
    dv: Option<Dv>,
    /// Live: which rows are shown, an index into [`FILTERS`].
    filter: usize,
}

/// The open diff view: which PR, file and proof tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Dv {
    n: u32,
    file: usize,
    /// 0 Proof, 1 Checks, 2 Reviewer agent.
    tab: usize,
}

impl State {
    fn ci_fail(&self, p: &Pr) -> bool {
        p.ci_fail && !self.fixing.contains(&p.n) && !self.fixed.contains(&p.n)
    }

    fn rev(&self, p: &Pr) -> Rev {
        self.revs
            .iter()
            .rev()
            .find(|(n, _)| *n == p.n)
            .map(|(_, r)| *r)
            .unwrap_or(p.rev)
    }

    /// Every demo PR, newest drafts first.
    fn prs(&self) -> impl Iterator<Item = &Pr> {
        self.drafted.iter().rev().chain(PRS.iter())
    }

    fn find(&self, n: u32) -> Option<&Pr> {
        self.prs().find(|p| p.n == n)
    }
}

// ------------------------------------------------------------------ demo

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ck {
    Pass,
    Fail,
    Run,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// The demo sessions (`ORDER`), their project and what they were asked
/// (`SESS[n].asked`), for Draft a pull request.
pub const SESSIONS: [(&str, &str, &str); 8] = [
    (
        "fix-auth-redirect",
        "api-server",
        "Login redirects loop forever once the session cookie expires. Find the cause, fix it, then run the auth tests and the login smoke test.",
    ),
    ("checkout-perf", "api-server", "Make checkout 2× faster."),
    (
        "add-pagination",
        "api-server",
        "Add cursor pagination to GET /orders. Keep the old offset params working for one release.",
    ),
    (
        "webhook-retry",
        "api-server",
        "The Stripe webhook test is flaky. Make it deterministic.",
    ),
    (
        "a11y-pass",
        "web",
        "Add accessible labels to every form in web/. Keep the test suite green.",
    ),
    (
        "migrate-to-vite",
        "web",
        "Move web from webpack to Vite. Keep every route working.",
    ),
    (
        "eval-sweep",
        "ml-evals",
        "Bump the tokenizer to 0.21 and rerun the eval suite.",
    ),
    (
        "dataloader-speed",
        "ml-evals",
        "The eval dataloader is the bottleneck. Profile it and speed it up.",
    ),
];

/// The files a session changed, for the PR body and the diff view
/// (`diffFor`).
pub fn changed_files(sess: &str) -> Vec<&'static str> {
    diff_for(sess).into_iter().map(|(f, _)| f).collect()
}

/// Demo: "Commit, push and open PR". The checks go green 5 s later.
pub fn drafted(
    v: &mut MainView,
    title: &str,
    sess: &'static str,
    draft: bool,
    cx: &mut Context<MainView>,
) {
    let st = &mut v.pages.ship;
    let n = st.prs().map(|p| p.n).max().unwrap_or(419) + 1;
    let cost = SESSIONS
        .iter()
        .position(|s| s.0 == sess)
        .map(|i| 0.3 + i as f64 * 0.11)
        .unwrap_or(0.5);
    st.drafted.push(Pr {
        n,
        // Demo text the user typed; one per click, kept for the session.
        title: Box::leak(title.to_string().into_boxed_str()),
        sess,
        checks: &[Ck::Run, Ck::Run],
        ci_fail: false,
        rev: Rev::Pending,
        cmts: 0,
        cost,
        by: "Alek",
        draft,
        conflict: false,
    });
    crate::toast::push(v, format!("PR #{n} opened"));
    super::after(cx, std::time::Duration::from_secs(5), move |v| {
        if let Some(p) = v.pages.ship.drafted.iter_mut().find(|p| p.n == n) {
            p.checks = &[Ck::Pass, Ck::Pass];
        }
    });
}

/// Esc: close the diff view. True if it was open.
pub fn escape(v: &mut MainView) -> bool {
    v.pages.ship.dv.take().is_some() || review::close_diff(v, Page::Ship)
}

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
    goal_id: i64,
    branch: Option<String>,
    goal: String,
    crew: String,
    status: GoalStatus,
    cost: f64,
    budget: f64,
    pr_url: Option<String>,
    /// Why it stopped, or why it has no pull request.
    note: Option<String>,
    /// The sidebar key of the session to look at.
    session: String,
}

/// The daemon's note on a goal that stopped at its budget (lifecycle.rs).
const BUDGET_NOTE: &str = "budget reached";

const FILTERS: [&str; 5] = [
    "All",
    "In progress",
    "Pull requests",
    "No pull request",
    "Failed",
];

/// Whether `r` is shown under `FILTERS[f]`.
fn shown(f: usize, r: &Row) -> bool {
    match f {
        1 => r.status.is_open(),
        2 => r.pr_url.is_some(),
        3 => r.status == GoalStatus::Done && r.pr_url.is_none(),
        4 => r.status == GoalStatus::Failed,
        _ => true,
    }
}

/// What gets a stopped goal going again.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Restart {
    /// `resume`, with the button's label.
    Resume(&'static str),
    /// `goal.budget` to this many dollars; the daemon then resumes it.
    Budget(f64),
}

fn restart(r: &Row) -> Option<Restart> {
    match r.status {
        GoalStatus::Failed => Some(Restart::Resume("Try again")),
        // Resumed as it is, it would stop at its budget again.
        GoalStatus::Paused if r.note.as_deref() == Some(BUDGET_NOTE) => {
            Some(Restart::Budget((r.budget.max(r.cost) * 1.5).ceil()))
        }
        GoalStatus::Paused => Some(Restart::Resume("Resume")),
        _ => None,
    }
}

/// The session to look at for a goal: what runs now, else the newest that
/// failed or stopped, else its newest, else the crew's chat.
fn session_key(gv: &GoalView, crew: &str) -> String {
    let newest = |want: fn(RunStatus) -> bool| {
        gv.runs
            .iter()
            .filter(|r| want(r.status))
            .map(|r| r.id)
            .max()
    };
    newest(|s| s == RunStatus::Running)
        .or_else(|| newest(|s| matches!(s, RunStatus::Failed | RunStatus::Stopped)))
        .or_else(|| newest(|_| true))
        .map(|id| format!("run:{id}"))
        .unwrap_or_else(|| format!("crew:{crew}"))
}

#[derive(Debug, Clone, PartialEq)]
struct LiveKpis {
    prs: usize,
    no_pr: usize,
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
    let (mut prs, mut no_pr, mut failing, mut done, mut spent) = (0, 0, 0, 0, 0.0);
    for g in goals {
        if g.pr_url.is_some() {
            prs += 1;
        }
        match g.status {
            GoalStatus::Done => {
                done += 1;
                spent += g.spent_usd;
                if g.pr_url.is_none() {
                    no_pr += 1;
                }
            }
            GoalStatus::Failed => failing += 1,
            _ => {}
        }
    }
    LiveKpis {
        prs,
        no_pr,
        failing,
        cost_per_done: (done > 0).then_some(spent / done as f64),
        done,
    }
}

/// One row per goal, last changed first.
fn live_rows(st: &StatusResult) -> Vec<Row> {
    let mut v: Vec<(i64, Row)> = st
        .crews
        .iter()
        .flat_map(|cv| {
            cv.goals.iter().map(move |gv| {
                let g = &gv.goal;
                (
                    g.updated_at,
                    Row {
                        goal_id: g.id,
                        branch: g.branch.clone(),
                        goal: review::clip(&g.text, 200),
                        crew: cv.crew.name.clone(),
                        status: g.status,
                        cost: g.spent_usd,
                        budget: g.budget_usd,
                        pr_url: g.pr_url.clone(),
                        note: g.note.clone(),
                        session: session_key(gv, &cv.crew.name),
                    },
                )
            })
        })
        .collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.0));
    v.into_iter().map(|(_, r)| r).collect()
}

/// Reply tag for a goal's "Try again" / "Resume" / "Raise budget".
fn restart_tag(goal: i64) -> String {
    format!("ship:restart:{goal}")
}

/// Open what a row stands for: its diff, or the session behind it.
fn open_row(v: &mut MainView, r: &Row, cx: &mut Context<MainView>) {
    if r.branch.is_some() {
        review::open_diff(v, r.goal_id, Page::Ship, cx);
    } else {
        v.go(Page::Session, cx);
        v.select(r.session.clone(), cx);
    }
}

// ------------------------------------------------------------------ render

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    if !v.model.demo {
        return live_page(v, cx);
    }
    let header = top(
        "Ship",
        Some(SharedString::from(
            "Pull requests, the merge train and conflicts between agents",
        )),
        draft_button(cx),
    );
    if let Some(dv) = v.pages.ship.dv
        && let Some(p) = v.pages.ship.find(dv.n)
    {
        return diff_view(v, p, dv, cx);
    }
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(header)
        .child(demo_body(v, cx))
        .into_any_element()
}

fn draft_button(cx: &mut Context<MainView>) -> Stateful<Div> {
    button_sm(BtnKind::Default)
        .id("ship-draft")
        .cursor_pointer()
        .child("Draft a pull request")
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            crate::forms::draft_pr(this, window, cx);
        }))
}

/// The ship page's KPI tile: 26px value, dim 12.5px line.
fn kpi(k: impl Into<SharedString>, v: impl Into<SharedString>, s: impl Into<SharedString>) -> Div {
    div()
        .flex_1()
        .flex_basis(px(0.))
        .min_w_0()
        .bg(c(RAI))
        .rounded(rd(14.))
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
        .rounded(rd(14.))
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
    let fail = st.prs().filter(|p| st.ci_fail(p)).count();
    let kpis = div()
        .flex()
        .gap(px(12.))
        .child(kpi(
            "Open pull requests",
            st.prs().count().to_string(),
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
                .rounded(rd(10.))
                .bg(c(0x070707))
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
                        .child(text(why, 13.5, INK2).mt(px(4.)).line_height(ts(20.)))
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
                        .rounded(rd(3.))
                        .bg(c(0x1F1F1F))
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(frac))
                                .rounded(rd(3.))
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
                        .child(text(usd_s, 13.5, INK).font_weight(FontWeight::SEMIBOLD))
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
    for (ix, p) in st.prs().enumerate() {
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
    let (rev, tone) = match st.rev(p) {
        Rev::Approved => ("Approved", Tone::Sage),
        Rev::Changes => ("Changes asked", Tone::Red),
        Rev::Pending => ("Needs review", Tone::Mute),
    };
    let chip = |t: &'static str, col: u32, border: u32| {
        div()
            .ml(px(6.))
            .px(px(6.))
            .rounded(rd(5.))
            .border_1()
            .border_color(c(border))
            .child(mono_text(t, 11.5, col).line_height(ts(16.)))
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
            Ck::Pass => d.bg(c(GREEN)),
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
                    send_failure(this, n, sess, cx);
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
    let approved = st.rev(p) == Rev::Approved;
    acts = acts.child(
        button_sm(if approved {
            BtnKind::Default
        } else {
            BtnKind::Primary
        })
        .id(("ship-dv", n as usize))
        .cursor_pointer()
        .child(if approved { "Diff" } else { "Review" })
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            // `openDiff(n)`.
            this.pages.ship.dv = Some(Dv { n, file: 0, tab: 0 });
            cx.notify();
        })),
    );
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
        row = row.child(div().w(px(10.)).h_full().flex_none().bg(c(0x292929)));
    }
    row
}

/// `.car`: one pull request in the merge train.
fn car(n: u32, state: &'static str, title: &'static str, go: bool, progress: f32) -> Div {
    div()
        .min_w(px(200.))
        .flex_none()
        .bg(c(0x070707))
        .border_1()
        .border_color(c(if go { SAGE } else { LINE2 }))
        .rounded(rd(12.))
        .py(px(10.))
        .px(px(12.))
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(mono_text(format!("#{n}"), 13., INK).font_weight(FontWeight::SEMIBOLD))
                .child(text(state, 12., MUTE)),
        )
        .child(text(title, 13., INK2).mt(px(4.)))
        .child(
            div()
                .mt(px(8.))
                .h(px(4.))
                .rounded(rd(2.))
                .bg(c(0x1F1F1F))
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
                    Tone::Sage => (GOOD, 1.5),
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
                .child(mono_text(*name, 11. * k, MUTE).line_height(ts(13.))),
        );
    }
    d
}

fn live_page(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    if let Some(d) = review::diff_page(v, Page::Ship, cx) {
        return d;
    }
    // The sheet is for finished goals that have no pull request yet.
    let can_draft = v
        .model
        .live
        .as_deref()
        .is_some_and(|st| !crate::forms::pr_candidates(st).is_empty());
    let header = top(
        "Ship",
        Some(SharedString::from(
            "Branches and pull requests from your crews",
        )),
        div().when(can_draft, |d| d.child(draft_button(cx))),
    );
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(header)
        .child(live_body(v, cx))
        .into_any_element()
}

/// Make a KPI tile clickable.
fn kpi_link(
    tile: Div,
    id: &'static str,
    cx: &mut Context<MainView>,
    act: fn(&mut MainView, &mut Context<MainView>),
) -> Stateful<Div> {
    tile.id(id)
        .cursor_pointer()
        .hover(|s| s.border_color(c(LINE2)))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            act(this, cx);
            cx.notify();
        }))
}

fn live_body(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    if let Some(e) = review::not_ready(v, cx) {
        return e;
    }
    let Some(st) = v.model.live.as_deref() else {
        return div().into_any_element();
    };
    let rows = live_rows(st);
    if rows.is_empty() {
        return review::empty_with(
            "Nothing to ship yet",
            "Give a crew a goal. When it finishes, Mellifer merges the work into one branch and opens a pull request."
                .into(),
            review::new_goal_button(cx),
        );
    }

    let k = live_kpis(st);
    let kpis = div()
        .flex()
        .gap(px(12.))
        .child(kpi_link(
            kpi("Pull requests", k.prs.to_string(), "opened by your crews"),
            "ship-k-pr",
            cx,
            |v, _| v.pages.ship.filter = 2,
        ))
        .child(kpi_link(
            kpi(
                "No pull request",
                k.no_pr.to_string(),
                "finished on a local branch",
            ),
            "ship-k-nopr",
            cx,
            |v, _| v.pages.ship.filter = 3,
        ))
        .child(kpi_link(
            kpi(
                "Failed",
                k.failing.to_string(),
                if k.failing > 0 {
                    "goals that stopped"
                } else {
                    "no failed goals"
                },
            ),
            "ship-k-fail",
            cx,
            |v, _| v.pages.ship.filter = 4,
        ))
        .child(kpi_link(
            kpi(
                "Cost per finished goal",
                k.cost_per_done.map(usd).unwrap_or_else(|| "—".into()),
                match k.done {
                    0 => "no goals done yet".to_string(),
                    1 => "1 goal done".to_string(),
                    n => format!("average of {n} goals done"),
                },
            ),
            "ship-k-cost",
            cx,
            |v, cx| v.go(Page::Usage, cx),
        ));

    let f = v.pages.ship.filter.min(FILTERS.len() - 1);
    let mut list = panel(
        "Goals",
        Some(super::seg("ship-filter", &FILTERS, f, 26., cx, |v, i| {
            v.pages.ship.filter = i;
        })),
    );
    let rows: Vec<Row> = rows.into_iter().filter(|r| shown(f, r)).collect();
    if rows.is_empty() {
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .py(px(8.))
                .child(text("No goals match this filter.", 13.5, MUTE))
                .child(
                    button_sm(BtnKind::Default)
                        .id("ship-all")
                        .cursor_pointer()
                        .child("Show all")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.pages.ship.filter = 0;
                            cx.notify();
                        })),
                ),
        );
    }
    for (ix, r) in rows.into_iter().enumerate() {
        list = list.child(live_row(v, r, ix, cx));
    }

    let any = k.prs + k.no_pr + k.failing + k.done > 0;
    rank("ship")
        .when(any, |d| d.child(kpis))
        .child(list)
        .into_any_element()
}

/// One goal. The whole row opens it; its buttons do their own thing.
fn live_row(v: &MainView, r: Row, ix: usize, cx: &mut Context<MainView>) -> Stateful<Div> {
    let (label, tone) = status_pill(r.status);
    let id = r.goal_id;
    let reply = v.model.replies.get(&restart_tag(id));
    let busy = reply == Some(&Reply::Pending);

    let mut acts = div()
        .w(px(250.))
        .flex_none()
        .flex()
        .justify_end()
        .gap(px(6.));
    if let Some(what) = restart(&r) {
        let label: SharedString = match what {
            _ if busy => "Starting…".into(),
            Restart::Resume(t) => t.into(),
            Restart::Budget(to) => format!("Raise budget to {}", usd(to)).into(),
        };
        acts = acts.child(
            button_sm(BtnKind::Default)
                .id(("ship-re", ix))
                .child(label)
                .when(busy, |b| b.opacity(0.5))
                .when(!busy, |b| b.cursor_pointer())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if busy {
                        return;
                    }
                    let (m, params) = match what {
                        Restart::Resume(_) => (method::RESUME, serde_json::json!({"goal_id": id})),
                        Restart::Budget(to) => (
                            method::GOAL_BUDGET,
                            serde_json::json!({"goal_id": id, "usd": to}),
                        ),
                    };
                    this.backend.send(Command::Rpc {
                        tag: restart_tag(id),
                        method: m.into(),
                        params,
                    });
                    cx.notify();
                })),
        );
    }
    if let Some(url) = r.pr_url.clone() {
        acts = acts.child(
            button_sm(BtnKind::Default)
                .id(("ship-pr", ix))
                .cursor_pointer()
                .child("Pull request")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    review::open_pr(this, &url, cx);
                })),
        );
    } else if r.status == GoalStatus::Done && r.branch.is_some() {
        acts = acts.child(
            button_sm(BtnKind::Default)
                .id(("ship-dr", ix))
                .cursor_pointer()
                .child("Draft PR")
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    crate::forms::draft_pr_for(this, id, window, cx);
                })),
        );
    }
    let target = r.clone();
    acts = acts.child(
        button_sm(if r.branch.is_some() {
            BtnKind::Primary
        } else {
            BtnKind::Default
        })
        .id(("ship-rv", ix))
        .cursor_pointer()
        .child(if r.branch.is_some() {
            "Review"
        } else {
            "Session"
        })
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            open_row(this, &target, cx);
        })),
    );

    // The daemon's refusal first, else why the goal stopped or has no PR.
    let line = match reply {
        Some(Reply::Err(e)) => Some((review::clip(e, 240), RED)),
        _ => r.note.as_deref().filter(|n| !n.is_empty()).map(|n| {
            (
                review::clip(n, 240),
                if tone == Tone::Red { RED } else { MUTE },
            )
        }),
    };
    let branch = match &r.branch {
        Some(b) => mono_text(b.clone(), 13., INK),
        None => mono_text("no branch yet", 13., DIM),
    };
    let target = r.clone();
    div()
        .id(("ship-row", ix))
        .flex()
        .items_center()
        .gap(px(16.))
        .py(px(11.))
        .px(px(8.))
        .when(ix > 0, |d| d.border_t_1().border_color(c(LINE)))
        .cursor_pointer()
        .hover(|s| s.bg(mellifer_ui::hover()))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            open_row(this, &target, cx);
        }))
        .child(
            branch
                .w(px(230.))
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
                .child(mono_text(format!("#{id} · {}", r.crew), 12.5, DIM))
                .when_some(line, |d, (t, col)| d.child(text(t, 12.5, col).mt(px(2.)))),
        )
        .child(pill_tone(label, tone).flex_none())
        .child(
            mono_text(usd(r.cost), 13., MUTE)
                .w(px(60.))
                .flex_none()
                .flex()
                .justify_end(),
        )
        .child(acts)
}

// ------------------------------------------------------------- diff view

/// A diff line: `'c'` context, `'m'` removed, `'p'` added; line number; code.
type Line = (char, &'static str, &'static str);

const MIDDLEWARE: &[Line] = &[
    (
        'c',
        "18",
        "export function requireSession(req, res, next) {",
    ),
    (
        'm',
        "19",
        "  if (!req.session) return res.redirect('/login')",
    ),
    (
        'p',
        "19",
        "  if (PUBLIC_ROUTES.has(req.path)) return next()",
    ),
    ('p', "20", "  if (!req.session) {"),
    ('p', "21", "    const depth = Number(req.query.r ?? 0)"),
    ('p', "22", "    if (depth > 2) return res.status(401).end()"),
    (
        'p',
        "23",
        "    return res.redirect(`/login?r=${depth + 1}`)",
    ),
    ('p', "24", "  }"),
    ('c', "25", "  next()"),
    ('c', "26", "}"),
];
const ROUTES: &[Line] = &[
    ('c', "4", "import { Router } from 'express'"),
    (
        'p',
        "5",
        "export const PUBLIC_ROUTES = new Set(['/login', '/logout', '/callback'])",
    ),
    ('c', "6", "const r = Router()"),
];
const AUTH_SPEC: &[Line] = &[
    (
        'p',
        "41",
        "it('does not loop when the cookie has expired', async () => {",
    ),
    (
        'p',
        "42",
        "  const res = await agent.get('/dashboard').set('Cookie', expired)",
    ),
    ('p', "43", "  expect(res.status).toBe(302)"),
    (
        'p',
        "44",
        "  const next = await agent.get(res.headers.location)",
    ),
    ('p', "45", "  expect(next.status).toBe(200)"),
    ('p', "46", "})"),
];
const CART: &[Line] = &[
    ('c', "18", "export function onLineChange(cart, line) {"),
    ('m', "19", "  cart.total = priceCart(cart)"),
    (
        'p',
        "19",
        "  cart.total = cart.total - line.prev + priceLine(line)",
    ),
    ('c', "20", "}"),
];
const PRICE: &[Line] = &[
    ('c', "3", "import Decimal from 'decimal.js'"),
    ('p', "4", "const cache = new Map<string, Decimal>()"),
    ('c', "12", "export function priceLine(item) {"),
    ('m', "13", "  return compute(item)"),
    ('p', "13", "  return cache.get(item.sku) ?? remember(item)"),
    ('c', "14", "}"),
];
const ORDERS_SPEC: &[Line] = &[
    ('p', "1", "describe('GET /orders cursor', () => {"),
    ('p', "2", "  it('returns the next page after the cursor')"),
];
const LOADER: &[Line] = &[
    ('m', "22", "    rows = [json.loads(l) for l in f]"),
    ('p', "22", "    with Pool(4) as pool:"),
    (
        'p',
        "23",
        "        rows = pool.map(json.loads, f, chunksize=512)",
    ),
];

/// `diffFor(p)`: the files a session changed. Sessions without recorded
/// edits fall back to the auth fix, like the prototype.
fn diff_for(sess: &str) -> Vec<(&'static str, &'static [Line])> {
    match sess {
        "checkout-perf" => vec![
            ("src/checkout/cart.ts", CART),
            ("src/checkout/price.ts", PRICE),
        ],
        "add-pagination" => vec![("test/orders.spec.ts", ORDERS_SPEC)],
        "dataloader-speed" => vec![("evals/loader.py", LOADER)],
        _ => vec![
            ("src/auth/middleware.ts", MIDDLEWARE),
            ("src/auth/routes.ts", ROUTES),
            ("test/auth.spec.ts", AUTH_SPEC),
        ],
    }
}

/// The checks' names and what a failing one said (`p.checks`).
fn check_names(n: u32) -> &'static [(&'static str, &'static str)] {
    match n {
        417 => &[
            ("unit", ""),
            ("e2e", "login smoke test timed out after 30 s on /checkout"),
            ("lint", ""),
        ],
        415 => &[("unit", ""), ("e2e", ""), ("bench", "")],
        416 => &[("unit", ""), ("50× flaky run", "")],
        414 => &[("build", ""), ("routes", "")],
        _ => &[("unit", ""), ("e2e", "")],
    }
}

/// A check's state as shown now: a fix in flight reruns it, a fix done
/// makes it pass.
fn shown_check(st: &State, p: &Pr, ck: Ck) -> Ck {
    if st.fixed.contains(&p.n) {
        Ck::Pass
    } else if ck == Ck::Fail && st.fixing.contains(&p.n) {
        Ck::Run
    } else {
        ck
    }
}

/// "Send failure to agent": the checks rerun and go green 6 s later.
fn send_failure(v: &mut MainView, n: u32, sess: &'static str, cx: &mut Context<MainView>) {
    v.pages.ship.fixing.push(n);
    crate::toast::push(v, format!("Sent to {sess}"));
    super::after(cx, std::time::Duration::from_secs(6), move |v| {
        let st = &mut v.pages.ship;
        st.fixing.retain(|x| *x != n);
        st.fixed.push(n);
        crate::toast::push(v, format!("#{n} is green again"));
    });
    cx.notify();
}

/// `#dview`: a pull request's diff with its proof, over the ship page.
fn diff_view(v: &MainView, p: &Pr, dv: Dv, cx: &mut Context<MainView>) -> AnyElement {
    let st = &v.pages.ship;
    let n = p.n;
    let sess = p.sess;
    let files = diff_for(sess);
    let fi = dv.file.min(files.len().saturating_sub(1));
    let ci_fail = st.ci_fail(p);
    let ci_pass = !ci_fail && p.checks.iter().all(|c| shown_check(st, p, *c) == Ck::Pass);

    let mut dots = div().flex().gap(px(3.));
    for ck in p.checks {
        let d = div().size(px(9.)).rounded_full();
        dots = dots.child(match shown_check(st, p, *ck) {
            Ck::Pass => d.bg(c(GREEN)),
            Ck::Fail => d.bg(c(RED)),
            Ck::Run => d.border(px(1.5)).border_color(c(MUTE)),
        });
    }
    let head = super::top_row()
        .child(
            button_sm(BtnKind::Ghost)
                .id("dv-x")
                .cursor_pointer()
                .child("← Ship")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.pages.ship.dv = None;
                    cx.notify();
                })),
        )
        .child(
            mono_text(format!("#{n}"), 17., INK)
                .font_weight(FontWeight::SEMIBOLD)
                .flex_none(),
        )
        .child(
            text(p.title, 14., MUTE)
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis(),
        )
        .child(super::drag_space())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .flex_none()
                .child(dots)
                .child(mono_text(format!("{sess} · {}", p.by), 12.5, MUTE)),
        );

    // `.dfiles`
    let mut nav = div()
        .id("dv-files")
        .w(px(250.))
        .flex_none()
        .h_full()
        .overflow_y_scroll()
        .border_r_1()
        .border_color(c(LINE))
        .py(px(14.))
        .px(px(10.))
        .flex()
        .flex_col()
        .child(
            super::lab(format!("{} files", files.len()))
                .px(px(8.))
                .pb(px(8.)),
        );
    for (ix, (f, lines)) in files.iter().enumerate() {
        let on = ix == fi;
        let add = lines.iter().filter(|l| l.0 == 'p').count();
        let del = lines.iter().filter(|l| l.0 == 'm').count();
        let name = f.rsplit('/').next().unwrap_or(f);
        nav = nav.child(
            div()
                .id(("dv-f", ix))
                .flex_none()
                .flex()
                .gap(px(8.))
                .py(px(7.))
                .px(px(8.))
                .rounded(rd(7.))
                .cursor_pointer()
                .when(on, |d| d.bg(mellifer_ui::selected()))
                .child(mono_text(name, 12.5, if on { INK } else { INK2 }).whitespace_nowrap())
                .child(div().flex_1())
                .child(mono_text(format!("+{add} −{del}"), 12.5, DIM).whitespace_nowrap())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(d) = &mut this.pages.ship.dv {
                        d.file = ix;
                    }
                    cx.notify();
                })),
        );
    }

    // `.dcode`
    let (fname, lines) = files.get(fi).copied().unwrap_or(("", &[]));
    let mut code = div()
        .id("dv-code")
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_y_scroll()
        .py(px(10.))
        .flex()
        .flex_col()
        .child(
            mono_text(fname, 12.5, MUTE)
                .flex_none()
                .pt(px(4.))
                .px(px(20.))
                .pb(px(10.)),
        );
    for (k, d, l) in lines.iter().copied() {
        let (bg, sg, sgc) = match k {
            'p' => (Some(ca(GREEN, 0.07)), "+", GREEN),
            'm' => (Some(ca(RED, 0.07)), "−", RED),
            _ => (None, " ", DIM),
        };
        code = code.child(
            div()
                .flex_none()
                .h(px(22.))
                .flex()
                .items_center()
                .whitespace_nowrap()
                .when_some(bg, |el, bg| el.bg(bg))
                .child(
                    mono_text(d, 13., DIM)
                        .w(px(54.))
                        .flex_none()
                        .pr(px(14.))
                        .flex()
                        .justify_end(),
                )
                .child(mono_text(sg, 13., sgc).w(px(18.)).flex_none())
                .child(mono_text(l, 13., INK)),
        );
    }

    // `aside.proof`
    let ov = |pill: Div, body: Div| {
        div()
            .flex()
            .items_start()
            .gap(px(10.))
            .py(px(10.))
            .px(px(12.))
            .rounded(rd(10.))
            .bg(c(0x070707))
            .child(pill)
            .child(body.flex_1().min_w_0())
    };
    let mut proof = div()
        .id("dv-proof")
        .w(px(340.))
        .flex_none()
        .h_full()
        .overflow_y_scroll()
        .border_l_1()
        .border_color(c(LINE))
        .p(px(18.))
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(div().flex().child(super::seg(
            "dv-tab",
            &["Proof", "Checks", "Reviewer agent"],
            dv.tab,
            26.,
            cx,
            |v, i| {
                if let Some(d) = &mut v.pages.ship.dv {
                    d.tab = i;
                }
            },
        )));
    match dv.tab {
        1 => {
            for ((name, why), ck) in check_names(n).iter().zip(p.checks) {
                let (label, tone) = match shown_check(st, p, *ck) {
                    Ck::Pass => ("Passed", Tone::Sage),
                    Ck::Fail => ("Failed", Tone::Red),
                    Ck::Run => ("Running", Tone::Mute),
                };
                let failing = shown_check(st, p, *ck) == Ck::Fail;
                proof = proof.child(ov(
                    pill_tone(label, tone),
                    div()
                        .flex()
                        .flex_col()
                        .child(mono_text(*name, 13., INK).font_weight(FontWeight::SEMIBOLD))
                        .when(failing && !why.is_empty(), |d| {
                            d.child(text(*why, 13., INK2).line_height(ts(19.)))
                        }),
                ));
            }
            if ci_fail {
                proof = proof.child(
                    button(BtnKind::Default)
                        .id("dv-fix")
                        .cursor_pointer()
                        .child(format!("Send the failure to {sess}"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            send_failure(this, n, sess, cx);
                        })),
                );
            }
        }
        2 => {
            proof = proof
                .child(ov(
                    pill_tone("1 flag", Tone::Amb),
                    text(
                        "Line 22 returns 401 with no body. The web client shows a blank page on 401. Suggest redirecting to /login?expired=1.",
                        13.5,
                        INK2,
                    )
                    .line_height(ts(20.)),
                ))
                .child(ov(
                    pill_tone("OK", Tone::Sage),
                    text(
                        "No secrets, no new dependencies, nothing outside src/auth and its tests.",
                        13.5,
                        INK2,
                    )
                    .line_height(ts(20.)),
                ))
                .child(text("review-bot · Claude Opus · $0.09", 12.5, MUTE));
        }
        _ => {
            proof = proof
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(super::lab("Tests"))
                        .child(
                            div()
                                .flex()
                                .items_end()
                                .gap(px(6.))
                                .mt(px(2.))
                                .child(
                                    text(if ci_fail { "47 of 48" } else { "48 of 48" }, 24., INK)
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(text("passed · 1 new test", 13., MUTE).pb(px(4.))),
                        ),
                )
                .child(
                    text(
                        "Every pull request from an agent carries this proof, so you can approve on evidence instead of reading every line.",
                        12.5,
                        MUTE,
                    )
                    .line_height(ts(19.)),
                );
        }
    }

    // `.tray`
    let tray = div()
        .flex_none()
        .border_t_1()
        .border_color(c(LINE))
        .py(px(12.))
        .px(px(20.))
        .flex()
        .items_center()
        .gap(px(12.))
        .bg(c(INSP))
        .child(text("No notes yet", 13.5, MUTE))
        .child(div().flex_1())
        .child(
            button(BtnKind::Default)
                .id("dv-ch")
                .cursor_pointer()
                .child("Request changes")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let st = &mut this.pages.ship;
                    st.revs.push((n, Rev::Changes));
                    st.dv = None;
                    crate::toast::push(this, format!("Changes requested on #{n}. Sent to {sess}"));
                    cx.notify();
                })),
        )
        .child(
            button(BtnKind::Primary)
                .id("dv-ok")
                .cursor_pointer()
                .child(if ci_pass {
                    "Approve and add to merge train"
                } else {
                    "Approve"
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let st = &mut this.pages.ship;
                    st.revs.push((n, Rev::Approved));
                    st.dv = None;
                    crate::toast::push(
                        this,
                        if ci_pass {
                            format!("#{n} approved and added to the merge train")
                        } else {
                            format!("#{n} approved")
                        },
                    );
                    cx.notify();
                })),
        );

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .bg(c(BG))
        .child(head)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(nav)
                .child(code)
                .child(proof),
        )
        .child(tray)
        .into_any_element()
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
    use mellifer_protocol::CrewView;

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
        assert_eq!((k.prs, k.no_pr), (1, 1));
        assert_eq!(k.failing, 1);
        assert_eq!(k.done, 2);
        assert!((k.cost_per_done.unwrap() - 0.30).abs() < 1e-9);
        assert_eq!(live_kpis(&status(vec![])).cost_per_done, None);
    }

    #[test]
    fn rows_are_goals_newest_first() {
        let st = status(vec![
            goal(1, GoalStatus::Done, 0.2, true, true),
            goal(2, GoalStatus::Running, 0.1, false, false),
            goal(3, GoalStatus::Merging, 0.3, true, false),
            goal(4, GoalStatus::Failed, 0.3, false, false),
            goal(5, GoalStatus::Done, 0.3, true, false),
        ]);
        let rows = live_rows(&st);
        let ids = |f: usize| -> Vec<i64> {
            rows.iter()
                .filter(|r| shown(f, r))
                .map(|r| r.goal_id)
                .collect()
        };
        assert_eq!(ids(0), [5, 4, 3, 2, 1]);
        assert_eq!(ids(1), [3, 2]);
        assert_eq!(ids(2), [1]);
        assert_eq!(ids(3), [5]);
        assert_eq!(ids(4), [4]);
        assert_eq!(rows[4].pr_url.as_deref(), Some("https://x/pull/1"));
        // No runs yet: the crew's chat.
        assert_eq!(rows[3].session, "crew:stats");
    }

    #[test]
    fn stopped_goals_can_restart() {
        let row = |status, note: Option<&str>| {
            let mut gv = goal(1, status, 1.2, false, false);
            gv.goal.note = note.map(String::from);
            restart(&live_rows(&self::status(vec![gv]))[0])
        };
        assert_eq!(row(GoalStatus::Running, None), None);
        assert_eq!(
            row(GoalStatus::Failed, None),
            Some(Restart::Resume("Try again"))
        );
        assert_eq!(
            row(GoalStatus::Paused, Some("paused by you")),
            Some(Restart::Resume("Resume"))
        );
        // Above both the $1.00 budget and the $1.20 spent.
        assert_eq!(
            row(GoalStatus::Paused, Some(BUDGET_NOTE)),
            Some(Restart::Budget(2.0))
        );
    }

    #[test]
    fn radar_nodes_match_the_prototype() {
        let (x, y) = node_pos(0);
        assert!((x - 200.).abs() < 1e-3 && (y - 50.).abs() < 1e-3);
        let (x, y) = node_pos(3);
        assert!((x - 200.).abs() < 1e-3 && (y - 320.).abs() < 1e-3);
    }
}
