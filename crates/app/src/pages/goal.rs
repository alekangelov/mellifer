//! The goals page: every goal, the ones that need you first.
//! Reference: docs/screenshots/prototype-goal.png (`#v-goal`,
//! `renderGoals()` in docs/prototype.html).

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
    relative,
};
use mellifer_core::stop::{self, Stop};
use mellifer_core::{GoalStatus, Run, RunKind, RunStatus, is_repair};
use mellifer_protocol::{StatusResult, method};
use mellifer_ui::{
    BtnKind, Dot, Tone, button_sm, c, color::*, cs, icon, mono, mono_text, pill_tone, px, rd, text,
    ts,
};
use serde_json::{Value, json};

use super::project::{open_session, run_name};
use super::tasks::{reply_line, rpc_button, waiting};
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
        live: None,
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
    /// What a live goal's card can do.
    live: Option<Live>,
}

#[derive(Debug, Clone, PartialEq)]
struct Live {
    id: i64,
    /// The session a click on the card opens.
    open: String,
    /// Why it stands still and what to do about it.
    stop: Option<Stop>,
    /// Otherwise: what the daemon noted, such as why there is no PR.
    note: Option<String>,
    acts: Vec<Act>,
}

/// A button on a live card.
#[derive(Debug, Clone, PartialEq)]
enum Act {
    /// Label, method and params of a call to the daemon.
    Rpc(&'static str, &'static str, Value),
    Review,
    OpenPr(String),
    DraftPr,
    /// Open the folder with the half-repaired work.
    Folder(std::path::PathBuf),
    /// Open this run's session.
    Look(i64),
}

/// What "Add $5" adds.
const TOP_UP: f64 = 5.;

fn acts(g: &mellifer_core::Goal, stop: Option<&Stop>) -> Vec<Act> {
    let id = json!({"goal_id": g.id});
    let raise = |label| {
        let usd = g.budget_usd.max(g.spent_usd) + TOP_UP;
        Act::Rpc(
            label,
            method::GOAL_BUDGET,
            json!({"goal_id": g.id, "usd": usd}),
        )
    };
    let mut v: Vec<Act> = stop
        .iter()
        .flat_map(|s| &s.acts)
        .map(|a| match a {
            stop::Act::Resume(label) => Act::Rpc(label, method::RESUME, id.clone()),
            stop::Act::Raise => raise("Add $5 and go on"),
            stop::Act::Pause => Act::Rpc("Keep it paused", method::PAUSE, id.clone()),
            stop::Act::Folder(p) => Act::Folder(p.clone()),
            stop::Act::Look(run) => Act::Look(*run),
        })
        .collect();
    match g.status {
        GoalStatus::Done => {
            if g.branch.is_some() {
                v.push(Act::Review);
            }
            match &g.pr_url {
                Some(u) if super::is_web_url(u) => v.push(Act::OpenPr(u.clone())),
                None if g.branch.is_some() => v.push(Act::DraftPr),
                _ => {}
            }
        }
        // Merged, but it failed its tests.
        GoalStatus::Failed if g.branch.is_some() => v.push(Act::Review),
        GoalStatus::Failed | GoalStatus::Paused | GoalStatus::Merging => {}
        _ => {
            v.push(Act::Rpc("Pause", method::PAUSE, id));
            v.push(raise("Add $5"));
        }
    }
    v
}

/// The newest run of each task: a retry replaces the attempt before it.
pub(crate) fn latest_runs(runs: &[Run]) -> Vec<&Run> {
    mellifer_core::latest_tries(runs)
}

/// The session that says most about a goal: one that stopped or failed,
/// else one that is working, else the newest.
fn main_run<'a>(runs: &[&'a Run]) -> Option<&'a Run> {
    let rank = |r: &Run| match r.status {
        RunStatus::Stopped | RunStatus::Failed => 2,
        RunStatus::Running => 1,
        _ => 0,
    };
    runs.iter().copied().max_by_key(|r| (rank(r), r.id))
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
            let runs = latest_runs(&gv.runs);
            let stop = stop::explain(g, &gv.runs);
            let blocked = g.status.is_open()
                && runs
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
                // The daemon judges the goal, not each line, so only a
                // finished goal ticks them.
                GoalStatus::Done => Mark::Ok,
                GoalStatus::Failed | GoalStatus::Paused => Mark::No,
                _ if blocked => Mark::No,
                _ => Mark::Run,
            };
            let crit: Vec<(String, Mark)> = criteria(g.done_when.as_deref())
                .into_iter()
                .map(|t| (t, mark))
                .collect();
            // A repair is not one of the goal's tasks.
            let workers: Vec<_> = runs
                .iter()
                .filter(|r| r.kind == RunKind::Worker && !is_repair(r))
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
                chips: runs
                    .iter()
                    .map(|r| Chip::Run(run_name(r), run_dot(r.status), format!("run:{}", r.id)))
                    .collect(),
                progress,
                live: Some(Live {
                    id: g.id,
                    open: main_run(&runs)
                        .map(|r| format!("run:{}", r.id))
                        .unwrap_or_else(|| format!("crew:{}", cv.crew.name)),
                    note: g
                        .note
                        .clone()
                        .filter(|n| stop.is_none() && !n.trim().is_empty()),
                    acts: acts(g, stop.as_ref()),
                    stop,
                }),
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
                live: None,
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
            .line_height(ts(10.))
            .font_weight(FontWeight::SEMIBOLD)
    };
    match m {
        Mark::Ok => d.bg(c(GOODB)).child(icon("check", 10., GOOD)),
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

fn chip(v: &MainView, ch: &Chip, gix: usize, cix: usize, cx: &mut Context<MainView>) -> AnyElement {
    let base = div()
        .id(("goal-chip", gix * 100 + cix))
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(32.))
        .px(px(11.))
        .rounded(rd(9.))
        .bg(c(WELL))
        .border_1()
        .border_color(c(LINE))
        .cursor_pointer()
        .hover(|s| s.border_color(c(BORDER_STRONG)));
    match ch {
        Chip::Run(name, d, key) => {
            let key = key.clone();
            let (mood, n) = v.model.look(&key, *d);
            base.child(mellifer_ui::fx::mark(("goal", &key), mood, n, 10.))
                .child(mono_text(name.clone(), 13., INK2).whitespace_nowrap())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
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

/// The daemon's answer to a goal card's button.
fn act_tag(id: i64) -> String {
    format!("goal:{id}")
}

/// Most lines of failing output on a card; the whole of it is in the chat.
const DETAIL_LINES: usize = 6;

/// Why a goal stands still, and what its buttons do.
fn stop_box(s: &Stop, failed: bool) -> Div {
    let detail: Vec<&str> = s
        .detail
        .as_deref()
        .unwrap_or("")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let from = detail.len().saturating_sub(DETAIL_LINES);
    div()
        .mt(px(14.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .rounded(rd(10.))
        .bg(c(WELL))
        .border_1()
        .border_color(c(LINE))
        .py(px(12.))
        .px(px(14.))
        .child(
            text(s.why.clone(), 14.5, if failed { RED } else { INK })
                .font_weight(FontWeight::MEDIUM)
                .line_height(ts(21.)),
        )
        .child(text(s.help.clone(), 13.5, INK2).line_height(ts(20.)))
        .when(!detail.is_empty(), |d| {
            d.child(
                div()
                    .mt(px(4.))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .children(detail[from..].iter().map(|l| {
                        let line: String = l.chars().take(200).collect();
                        mono_text(line, 12.5, MUTE)
                            .line_height(ts(18.))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                    })),
            )
        })
}

/// The buttons under a live goal. Clicks on them don't open the card.
fn act_row(v: &MainView, l: &Live, cx: &mut Context<MainView>) -> AnyElement {
    let id = l.id;
    let tag = act_tag(id);
    let mut row = div()
        .id("goal-acts")
        .flex()
        .gap(px(8.))
        .on_click(|_, _, cx| cx.stop_propagation());
    for a in &l.acts {
        let plain = |id: &'static str, label: &'static str| {
            button_sm(BtnKind::Default)
                .id(id)
                .cursor_pointer()
                .child(label)
        };
        let b = match a {
            Act::Rpc(label, m, p) => rpc_button(v, label, &tag, m, p.clone(), cx)
                .h(px(30.))
                .px(px(11.))
                .text_size(ts(13.)),
            Act::Review if !v.model.demo => plain("review", "Read the changes").on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    super::changes::open_goal(this, id, cx);
                }),
            ),
            Act::Review => plain("review", "Review").on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    super::review::open_diff(this, id, Page::Review, cx);
                    this.go(Page::Review, cx);
                },
            )),
            Act::OpenPr(url) => {
                let url = url.clone();
                plain("open-pr", "Open PR").on_click(cx.listener(
                    move |_, _: &ClickEvent, _, cx| {
                        super::open_web_url(&url, cx);
                    },
                ))
            }
            Act::DraftPr => plain("draft-pr", "Open a pull request").on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| {
                    crate::forms::draft_pr_for(this, id, window, cx);
                },
            )),
            Act::Folder(path) => {
                let path = path.clone();
                plain("open-folder", "Open the folder").on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        match mellifer_sys::canonicalize(&path) {
                            Ok(p) => cx.open_with_system(&p),
                            Err(e) => crate::toast::error(this, format!("{}: {e}", path.display())),
                        }
                        cx.notify();
                    },
                ))
            }
            Act::Look(run) => {
                let key = format!("run:{run}");
                plain("look", "See what happened").on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        open_session(this, key.clone(), cx);
                    },
                ))
            }
        };
        row = row.child(b.hover(|s| s.border_color(c(BORDER_STRONG))));
    }
    row.into_any_element()
}

fn goal_card(v: &MainView, r: &Row, gix: usize, cx: &mut Context<MainView>) -> AnyElement {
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
                .text_size(cs(13.5))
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
            .line_height(ts(21.)),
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
                        .map(|(i, ch)| chip(v, ch, gix, i, cx)),
                )
                .when(r.chips.is_empty(), |d| d.child(text("None yet", 13.5, DIM))),
        );
    let card = div()
        .flex_none()
        .bg(c(RAI))
        .border_1()
        .border_color(c(border))
        .rounded(rd(16.))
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
        // Its question says it all.
        .when_some(
            r.live
                .as_ref()
                .filter(|l| !v.goal_asks(l.id))
                .and_then(|l| l.stop.as_ref()),
            |d, s| d.child(stop_box(s, r.rank == 1)),
        )
        .when_some(r.live.as_ref().and_then(|l| l.note.clone()), |d, n| {
            d.child(
                text(n, 13.5, if r.rank == 1 { RED } else { INK2 })
                    .mt(px(12.))
                    .line_height(ts(20.)),
            )
        });
    let foot = div()
        .mt(px(14.))
        .flex()
        .items_center()
        .gap(px(14.))
        .when_some(r.progress, |d, (done, of, what)| {
            let frac = if of == 0 { 0. } else { done as f32 / of as f32 };
            let fill = if r.rank == 1 { RED } else { SAGE };
            d.child(text(format!("{done} of {of} {what}"), 13.5, MUTE).whitespace_nowrap())
                .child(
                    div()
                        .flex_1()
                        .max_w(px(260.))
                        .h(px(6.))
                        .rounded(rd(4.))
                        .bg(c(HI))
                        .overflow_hidden()
                        .child(div().h_full().w(relative(frac)).bg(c(fill))),
                )
        });
    let Some(l) = &r.live else {
        return card.child(foot).into_any_element();
    };
    let open = l.open.clone();
    card.child(foot.when(!l.acts.is_empty(), |d| {
        d.child(div().flex_1()).child(act_row(v, l, cx))
    }))
    .children(reply_line(v, &act_tag(l.id)).map(|e| e.mt(px(10.))))
    .children(v.goal_question(l.id, cx).map(|e| e.mt(px(14.)).mb(px(0.))))
    .id(("goal-card", l.id as usize))
    .cursor_pointer()
    .hover(|s| s.border_color(c(BORDER_STRONG)))
    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
        open_session(this, open.clone(), cx);
    }))
    .into_any_element()
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let Some(rows) = rows(v) else {
        return div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(top("Goals", None, div()))
            .child(waiting(v, cx))
            .into_any_element();
    };
    let need = rows.iter().filter(|r| r.rank == 0).count();
    let sub = format!(
        "{} goal{} · {need} need{} you",
        rows.len(),
        if rows.len() == 1 { "" } else { "s" },
        if need == 1 { "s" } else { "" },
    );
    let right = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .when(!rows.is_empty(), |d| {
            d.child(text("Sorted by what needs you", 13.5, MUTE).whitespace_nowrap())
        })
        // With no goals the page itself has the button.
        .when(!rows.is_empty(), |d| {
            d.child(
                button_sm(BtnKind::Primary)
                    .id("goal-new")
                    .cursor_pointer()
                    .child("New goal")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        crate::forms::new_goal(this, window, cx);
                    })),
            )
        });
    let body = if v.no_crews() {
        div().flex_1().flex().child(
            super::empty(
                "No crews yet",
                "A crew is a repository and the agents that work in it. Set one up, then give it a goal.",
            )
            .child(v.first_crew_button(cx).mt(px(8.))),
        )
    } else if rows.is_empty() {
        div().flex_1().flex().child(
            super::empty(
                "No goals right now",
                "Say what you want done and when it counts as done. The crew's lead plans it and its workers do it. Finished goals stay here for a day.",
            )
            .child(
                super::tasks::new_goal_button("goal-first", BtnKind::Primary, cx).mt(px(8.)),
            ),
        )
    } else {
        div().flex_1().min_h_0().flex().child(
            rank("goals")
                .gap(px(14.))
                .children(rows.iter().enumerate().map(|(i, r)| goal_card(v, r, i, cx))),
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

pub fn crumb(v: &MainView) -> SharedString {
    if v.model.demo {
        "all projects"
    } else {
        "all crews"
    }
    .into()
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
            title: format!("Fix {id}"),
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
        // The stopped run is what a click on the card opens.
        assert_eq!(rows[0].live.as_ref().unwrap().open, "run:3");
    }

    #[test]
    fn a_retry_replaces_the_failed_attempt() {
        let mut second = run(6, RunStatus::Succeeded);
        second.title = "Fix 5".into();
        let runs = [run(5, RunStatus::Failed), second];
        let latest = latest_runs(&runs);
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].id, 6);
    }

    #[test]
    fn buttons_follow_the_goal_status() {
        let labels = |st, stopped, pr: Option<&str>| {
            let mut g = goal(9, st, None);
            g.branch = (st == GoalStatus::Done).then(|| "mellifer/goal-9".into());
            g.pr_url = pr.map(str::to_string);
            let runs = [run(
                3,
                if stopped {
                    RunStatus::Stopped
                } else {
                    RunStatus::Succeeded
                },
            )];
            acts(&g, stop::explain(&g, &runs).as_ref())
                .iter()
                .map(|a| match a {
                    Act::Rpc(l, ..) => *l,
                    Act::Review => "Review",
                    Act::OpenPr(_) => "Open PR",
                    Act::DraftPr => "Draft PR",
                    Act::Folder(_) => "Folder",
                    Act::Look(_) => "Look",
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(GoalStatus::Running, false, None),
            ["Pause", "Add $5"]
        );
        assert_eq!(
            labels(GoalStatus::Running, true, None),
            ["Resume", "Look", "Pause", "Add $5"]
        );
        assert_eq!(labels(GoalStatus::Failed, false, None), ["Try again"]);
        assert_eq!(labels(GoalStatus::Paused, false, None), ["Resume"]);
        assert!(labels(GoalStatus::Merging, false, None).is_empty());
        // Resuming a finished goal would fail its merge: never offered.
        assert_eq!(
            labels(GoalStatus::Done, false, None),
            ["Review", "Draft PR"]
        );
        assert_eq!(
            labels(GoalStatus::Done, false, Some("https://x.dev/pr/1")),
            ["Review", "Open PR"]
        );
    }
}
