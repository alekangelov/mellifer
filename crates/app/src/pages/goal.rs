//! The goals page: every goal, the ones that need you first.
//! Reference: docs/screenshots/prototype-goal.png (`#v-goal`,
//! `renderGoals()` in docs/prototype.html).

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
    px, relative,
};
use mellifer_core::{GoalStatus, RunKind, RunStatus};
use mellifer_protocol::StatusResult;
use mellifer_ui::{
    BtnKind, Dot, Tone, button, c, color::*, dot, icon, mono, mono_text, pill_tone, text,
};

use super::project::{open_session, run_name};
use super::{Page, lab, rank, top};
use crate::view::MainView;

/// Demo: goals made with New goal this session, newest first
/// (`GOALS.unshift`).
#[derive(Default)]
pub struct State {
    added: Vec<Added>,
}

/// A goal made in the demo: title, project, budget, done-when lines and
/// the session working on it.
struct Added {
    title: String,
    repo: String,
    budget: f64,
    crit: Vec<String>,
    session: String,
}

/// Demo: a goal was created with `session` working on it.
pub fn add_demo(
    v: &mut MainView,
    title: &str,
    repo: &str,
    budget: f64,
    crit: Vec<String>,
    session: &str,
) {
    v.pages.goal.added.insert(
        0,
        Added {
            title: title.into(),
            repo: repo.into(),
            budget,
            crit,
            session: session.into(),
        },
    );
}

fn added_row(a: &Added) -> Row {
    let crit: Vec<(String, Mark)> = if a.crit.is_empty() {
        vec![("Work merged to main".into(), Mark::Run)]
    } else {
        a.crit
            .iter()
            .enumerate()
            .map(|(i, c)| (c.clone(), if i == 0 { Mark::Run } else { Mark::No }))
            .collect()
    };
    let n = crit.len();
    Row {
        rank: 2,
        pill: ("In progress", Tone::Mute),
        title: a.title.clone(),
        repo: a.repo.clone(),
        spent: 0.,
        budget: a.budget,
        crit,
        summary: None,
        chips: vec![Chip::Run(
            a.session.clone(),
            Dot::Working,
            a.session.clone(),
        )],
        progress: Some((0, n, "done")),
    }
}

// ------------------------------------------------------------------ model

/// The state of one done-when line (`ICX` in the prototype).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Ok,
    You,
    Bad,
    Run,
    No,
}

#[derive(Debug, Clone, PartialEq)]
enum Chip {
    /// A session: name, dot, selection key.
    Run(String, Dot, String),
    Swarm,
}

#[derive(Debug, Clone, PartialEq)]
struct Row {
    /// 0 needs you, 1 failing, 2 working, 3/4 review or done: the sort key.
    rank: u8,
    pill: (&'static str, Tone),
    title: String,
    repo: String,
    spent: f64,
    budget: f64,
    crit: Vec<(String, Mark)>,
    /// Shown instead of the criteria when a goal has none.
    summary: Option<String>,
    chips: Vec<Chip>,
    /// `(done, of, label)` under the card.
    progress: Option<(usize, usize, &'static str)>,
}

fn run_dot(st: RunStatus) -> Dot {
    match st {
        RunStatus::Queued | RunStatus::Running => Dot::Working,
        RunStatus::Stopped => Dot::Needs,
        RunStatus::Failed => Dot::Red,
        RunStatus::Succeeded => Dot::Done,
    }
}

/// `done_when` split on `;` and newlines.
fn criteria(done_when: Option<&str>) -> Vec<String> {
    done_when
        .unwrap_or_default()
        .split([';', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn live_rows(st: &StatusResult) -> Vec<Row> {
    let mut rows = Vec::new();
    for cv in &st.crews {
        for gv in &cv.goals {
            let g = &gv.goal;
            let blocked = g.status.is_open()
                && gv
                    .runs
                    .iter()
                    .any(|r| matches!(r.status, RunStatus::Stopped | RunStatus::Failed));
            let (rank, pill) = match g.status {
                GoalStatus::Failed => (1, ("Failing", Tone::Red)),
                GoalStatus::Paused => (0, ("Needs you", Tone::Amb)),
                GoalStatus::Done => (3, ("Done", Tone::Sage)),
                _ if blocked => (0, ("Needs you", Tone::Amb)),
                _ => (2, ("Working", Tone::Mute)),
            };
            let mark = match g.status {
                GoalStatus::Done => Mark::Ok,
                GoalStatus::Failed => Mark::Bad,
                GoalStatus::Paused => Mark::You,
                _ if blocked => Mark::You,
                _ => Mark::Run,
            };
            let crit: Vec<(String, Mark)> = criteria(g.done_when.as_deref())
                .into_iter()
                .map(|t| (t, mark))
                .collect();
            let workers: Vec<_> = gv
                .runs
                .iter()
                .filter(|r| r.kind == RunKind::Worker)
                .collect();
            let progress = (!workers.is_empty()).then(|| {
                let done = workers
                    .iter()
                    .filter(|r| r.status == RunStatus::Succeeded)
                    .count();
                (done, workers.len(), "tasks done")
            });
            rows.push(Row {
                rank,
                pill,
                title: g.text.clone(),
                repo: cv.crew.name.clone(),
                spent: g.spent_usd,
                budget: g.budget_usd,
                summary: if crit.is_empty() {
                    g.plan_summary.clone().filter(|s| !s.trim().is_empty())
                } else {
                    None
                },
                crit,
                chips: gv
                    .runs
                    .iter()
                    .map(|r| Chip::Run(run_name(r), run_dot(r.status), format!("run:{}", r.id)))
                    .collect(),
                progress,
            });
        }
    }
    rows.sort_by_key(|r| r.rank);
    rows
}

fn demo_rows() -> Vec<Row> {
    use Mark::*;
    let crit = |v: &[(&str, Mark)]| v.iter().map(|(t, m)| (t.to_string(), *m)).collect();
    let run = |n: &str, d| Chip::Run(n.into(), d, n.into());
    let row =
        |rank, pill, title: &str, repo: &str, spent, budget, c: Vec<(String, Mark)>, chips| {
            let met = c.iter().filter(|x: &&(String, Mark)| x.1 == Ok).count();
            let n = c.len();
            Row {
                rank,
                pill,
                title: title.into(),
                repo: repo.into(),
                spent,
                budget,
                crit: c,
                summary: None,
                chips,
                progress: Some((met, n, "done")),
            }
        };
    vec![
        row(
            0,
            ("Needs you", Tone::Amb),
            "Login survives an expired session",
            "api-server",
            0.84,
            4.,
            crit(&[
                ("No redirect loop", Ok),
                ("Auth tests pass, plus a regression test", Ok),
                ("End-to-end smoke test with Stripe", You),
            ]),
            vec![run("fix-auth-redirect", Dot::Needs)],
        ),
        row(
            0,
            ("Needs you", Tone::Amb),
            "Every form meets WCAG AA",
            "web",
            1.92,
            6.,
            crit(&[
                ("All nine forms labelled", Ok),
                ("axe reports 0 violations", Ok),
                ("Lint clean", You),
            ]),
            vec![run("a11y-pass", Dot::Needs)],
        ),
        row(
            0,
            ("Needs you", Tone::Amb),
            "Web builds on Vite",
            "web",
            1.10,
            8.,
            crit(&[
                ("Build passes (4.1 s, was 38 s)", Ok),
                ("All 64 routes load", Ok),
                ("Imports and aliases migrated", You),
            ]),
            vec![run("migrate-to-vite", Dot::Needs)],
        ),
        row(
            1,
            ("Failing", Tone::Red),
            "Evals run 2× faster on tokenizer 0.21",
            "ml-evals",
            1.25,
            12.,
            crit(&[
                ("Tokenizer on 0.21", Bad),
                ("Dataloader under 40 s", Run),
                ("Eval score within 0.5%", No),
            ]),
            vec![
                run("eval-sweep", Dot::Red),
                run("dataloader-speed", Dot::Working),
            ],
        ),
        row(
            2,
            ("In progress", Tone::Mute),
            "Orders API v2",
            "api-server",
            1.00,
            5.,
            crit(&[
                ("Cursor pagination on GET /orders", Run),
                ("Offset params still work", Run),
                ("Webhook test deterministic", Ok),
            ]),
            vec![
                run("add-pagination", Dot::Working),
                run("webhook-retry", Dot::Done),
            ],
        ),
        row(
            3,
            ("In review", Tone::Sage),
            "Make checkout 2× faster",
            "api-server",
            3.40,
            10.,
            crit(&[
                ("p95 under 206 ms (now 188 ms)", Ok),
                ("All checkout tests pass", Ok),
                ("Merged to main", No),
            ]),
            vec![run("checkout-perf", Dot::Done), Chip::Swarm],
        ),
    ]
}

fn rows(v: &MainView) -> Option<Vec<Row>> {
    if v.model.demo {
        let mut rows: Vec<Row> = v.pages.goal.added.iter().map(added_row).collect();
        rows.extend(demo_rows());
        rows.sort_by_key(|r| r.rank);
        Some(rows)
    } else {
        v.model.live.as_deref().map(live_rows)
    }
}

// ----------------------------------------------------------------- render

fn money(v: f64) -> String {
    if v.fract().abs() < 1e-9 {
        format!("${v:.0}")
    } else {
        format!("${v:.2}")
    }
}

fn mark(m: Mark) -> Div {
    let d = div()
        .size(px(16.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center();
    let glyph = |t: &'static str, fg| {
        text(t, 10., fg)
            .line_height(px(10.))
            .font_weight(FontWeight::BOLD)
    };
    match m {
        Mark::Ok => d.bg(c(SAGEB)).child(icon("check", 10., SAGE)),
        Mark::You => d.bg(c(AMBB)).child(glyph("!", AMB)),
        Mark::Bad => d.bg(c(REDB)).child(glyph("×", RED)),
        Mark::Run => d.child(
            div()
                .size(px(13.))
                .rounded_full()
                .border(px(1.5))
                .border_color(c(BORDER_STRONG)),
        ),
        Mark::No => d.border(px(1.5)).border_color(c(BORDER_STRONG)),
    }
}

fn chip(ch: &Chip, gix: usize, cix: usize, cx: &mut Context<MainView>) -> AnyElement {
    let base = div()
        .id(("goal-chip", gix * 100 + cix))
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(32.))
        .px(px(11.))
        .rounded(px(9.))
        .bg(c(WELL))
        .border_1()
        .border_color(c(LINE))
        .cursor_pointer()
        .hover(|s| s.border_color(c(BORDER_STRONG)));
    match ch {
        Chip::Run(name, d, key) => {
            let key = key.clone();
            base.child(dot(*d))
                .child(mono_text(name.clone(), 13., INK2).whitespace_nowrap())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    open_session(this, key.clone(), cx);
                }))
                .into_any_element()
        }
        Chip::Swarm => base
            .child(icon("swarm", 13., INK2))
            .child(mono_text("swarm · 5 scouts", 13., INK2).whitespace_nowrap())
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.go(Page::Swarm, cx)))
            .into_any_element(),
    }
}

fn goal_card(r: &Row, gix: usize, cx: &mut Context<MainView>) -> Div {
    let border = match r.rank {
        0 => BORDER_STRONG,
        1 => 0x5E3530,
        _ => LINE,
    };
    let head = div()
        .flex()
        .items_center()
        .gap(px(12.))
        .child(pill_tone(r.pill.0, r.pill.1).flex_none())
        .child(
            text(r.title.clone(), 17., INK)
                .font_weight(FontWeight::SEMIBOLD)
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis(),
        )
        .child(
            mono_text(r.repo.clone(), 13., MUTE)
                .flex_none()
                .whitespace_nowrap(),
        )
        .child(div().flex_1())
        .child(
            div()
                .flex_none()
                .flex()
                .gap(px(5.))
                .font_family(mono())
                .text_size(px(13.5))
                .child(div().text_color(c(INK2)).child(format!("${:.2}", r.spent)))
                .child(
                    div()
                        .text_color(c(DIM))
                        .child(format!("of {}", money(r.budget))),
                ),
        );
    let left = if r.crit.is_empty() {
        div().child(
            text(
                r.summary
                    .clone()
                    .unwrap_or_else(|| "No done-when yet.".into()),
                14.,
                if r.summary.is_some() { INK2 } else { DIM },
            )
            .line_height(px(21.)),
        )
    } else {
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(r.crit.iter().map(|(t, m)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(mark(*m))
                    .child(text(t.clone(), 14., INK2).min_w_0())
                    .when(*m == Mark::You, |d| {
                        d.child(text("waiting on you", 13., AMB).flex_none())
                    })
            }))
    };
    let right = div()
        .flex()
        .flex_col()
        .child(lab("Agents on it").mb(px(8.)))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .children(
                    r.chips
                        .iter()
                        .enumerate()
                        .map(|(i, ch)| chip(ch, gix, i, cx)),
                )
                .when(r.chips.is_empty(), |d| d.child(text("None yet", 13.5, DIM))),
        );
    div()
        .flex_none()
        .bg(c(RAI))
        .border_1()
        .border_color(c(border))
        .rounded(px(16.))
        .py(px(18.))
        .px(px(20.))
        .child(head)
        .child(
            div()
                .mt(px(14.))
                .flex()
                .gap(px(24.))
                .child(
                    left.flex_grow(1.1)
                        .flex_shrink(1.)
                        .flex_basis(px(0.))
                        .min_w_0(),
                )
                .child(right.flex_1().flex_basis(px(0.)).min_w_0()),
        )
        .when_some(r.progress, |d, (done, of, what)| {
            let frac = if of == 0 { 0. } else { done as f32 / of as f32 };
            let fill = if r.rank == 1 { RED } else { SAGE };
            d.child(
                div()
                    .mt(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .child(text(format!("{done} of {of} {what}"), 13.5, MUTE).whitespace_nowrap())
                    .child(
                        div()
                            .flex_1()
                            .max_w(px(260.))
                            .h(px(6.))
                            .rounded(px(4.))
                            .bg(c(HI))
                            .overflow_hidden()
                            .child(div().h_full().w(relative(frac)).bg(c(fill))),
                    ),
            )
        })
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let rows = rows(v).unwrap_or_default();
    let need = rows.iter().filter(|r| r.rank == 0).count();
    let sub = format!("{} goals · {need} need you", rows.len());
    let right = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(text("Sorted by what needs you", 13.5, MUTE).whitespace_nowrap())
        .child(
            button(BtnKind::Primary)
                .id("goal-new")
                .cursor_pointer()
                .child("New goal")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    crate::forms::new_goal(this, window, cx);
                })),
        );
    let body = if rows.is_empty() {
        div().flex_1().flex().child(super::empty(
            "No goals yet",
            "Give a crew a goal with /goal in its chat or mellifer goal, and it shows up here.",
        ))
    } else {
        div().flex_1().min_h_0().flex().child(
            rank("goals")
                .gap(px(14.))
                .children(rows.iter().enumerate().map(|(i, r)| goal_card(r, i, cx))),
        )
    };
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(top("Goals", Some(sub.into()), right))
        .child(body)
        .into_any_element()
}

pub fn crumb(_v: &MainView) -> SharedString {
    "all projects".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::{Agent, Crew, Goal, Run};
    use mellifer_protocol::{CrewView, GoalView};

    fn goal(id: i64, status: GoalStatus, done_when: Option<&str>) -> Goal {
        Goal {
            id,
            crew_id: 1,
            text: format!("goal {id}"),
            done_when: done_when.map(str::to_string),
            budget_usd: 4.0,
            spent_usd: 1.0,
            status,
            plan_summary: Some("The plan".into()),
            branch: None,
            pr_url: None,
            note: None,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn run(id: i64, status: RunStatus) -> Run {
        Run {
            id,
            crew_id: 1,
            goal_id: Some(1),
            kind: RunKind::Worker,
            agent: Agent::Claude,
            title: "Fix it".into(),
            prompt: String::new(),
            status,
            session_id: None,
            worktree: None,
            branch: Some(format!("mellifer/{id}-fix-it")),
            cost_usd: 0.1,
            result_text: None,
            denials: serde_json::Value::Null,
            error: None,
            attempt: 1,
            created_at: 0,
            started_at: None,
            finished_at: None,
        }
    }

    #[test]
    fn criteria_split_on_semicolons_and_newlines() {
        assert_eq!(criteria(Some("a; b\nc ;")), vec!["a", "b", "c"]);
        assert!(criteria(None).is_empty());
    }

    #[test]
    fn live_rows_sort_needs_you_first() {
        let st = StatusResult {
            version: "0".into(),
            pid: 1,
            hostname: "mac".into(),
            crews: vec![CrewView {
                crew: Crew {
                    id: 1,
                    name: "api".into(),
                    repo: "/tmp/r".into(),
                    test_cmd: None,
                    checkin_minutes: 240,
                    max_parallel: 2,
                    default_budget_usd: 5.0,
                    model: None,
                    created_at: 0,
                },
                goals: vec![
                    GoalView {
                        goal: goal(1, GoalStatus::Done, Some("tests pass")),
                        runs: vec![run(1, RunStatus::Succeeded)],
                    },
                    GoalView {
                        goal: goal(2, GoalStatus::Running, None),
                        runs: vec![run(2, RunStatus::Running)],
                    },
                    GoalView {
                        goal: goal(3, GoalStatus::Running, Some("x; y")),
                        runs: vec![run(3, RunStatus::Stopped), run(4, RunStatus::Succeeded)],
                    },
                ],
            }],
            running: 1,
            queued: 0,
            needs_you: 1,
            today_usd: 0.,
            keeping_awake: false,
        };
        let rows = live_rows(&st);
        let titles: Vec<_> = rows.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, vec!["goal 3", "goal 2", "goal 1"]);
        assert_eq!(rows[0].pill.0, "Needs you");
        assert_eq!(rows[0].crit.len(), 2);
        assert_eq!(rows[0].progress, Some((1, 2, "tasks done")));
        assert_eq!(
            rows[0].chips[0],
            Chip::Run("3-fix-it".into(), Dot::Needs, "run:3".into())
        );
        // No done-when: the plan summary stands in.
        assert_eq!(rows[1].summary.as_deref(), Some("The plan"));
        assert_eq!(rows[2].pill, ("Done", Tone::Sage));
    }
}
