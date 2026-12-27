//! The project page: one repo's agents on a three-column board.
//! Reference: docs/screenshots/prototype-project.png (`#v-project`,
//! `renderProject()` in docs/prototype.html).
//!
//! Live, a project is a crew: its stats come from the runs of its recent
//! goals and each worker or lead run is one card.

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};
use mellifer_core::{GoalStatus, RunStatus};
use mellifer_protocol::{CrewView, StatusResult, method};
use mellifer_ui::{
    BtnKind, Dot, button, button_sm, c, color::*, cs, dot, mono, mono_text, px, rd, text, ts,
};
use serde_json::{Value, json};

use super::goal::latest_runs;
use super::tasks::{reply_line, rpc_button, waiting};
use super::{Page, drag_space, usd};
use crate::view::MainView;

#[derive(Default)]
pub struct State {
    /// The project picked in the header's segmented control, and the
    /// sidebar selection at that moment. The pick holds until the sidebar
    /// selection changes.
    pick: Option<(String, Option<String>)>,
}

// ------------------------------------------------------------------ model

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Col {
    Input,
    Working,
    Done,
}

#[derive(Debug, Clone, PartialEq)]
struct Card {
    /// Selection key that opens the session.
    key: String,
    name: String,
    agent: String,
    dot: Dot,
    col: Col,
    /// `(tool, text, result)`; live runs only have the text.
    tool: Option<String>,
    line: String,
    result: Option<String>,
    /// The decision the card is waiting on, and whether it is red.
    need: Option<(String, bool)>,
    meta: String,
    /// Live: the button on the card: label, method, params.
    act: Option<(&'static str, &'static str, Value)>,
}

#[derive(Debug, Clone, PartialEq)]
struct Board {
    name: String,
    sub: String,
    crumb: String,
    projects: Vec<String>,
    stats: Vec<(&'static str, String)>,
    cards: Vec<Card>,
    /// Live: the crew's repository.
    repo: Option<std::path::PathBuf>,
}

fn col_of(st: RunStatus) -> Col {
    match st {
        RunStatus::Queued | RunStatus::Running => Col::Working,
        RunStatus::Stopped | RunStatus::Failed => Col::Input,
        RunStatus::Succeeded => Col::Done,
    }
}

fn dot_of(st: RunStatus) -> Dot {
    match st {
        RunStatus::Queued | RunStatus::Running => Dot::Working,
        RunStatus::Stopped => Dot::Needs,
        RunStatus::Failed => Dot::Red,
        RunStatus::Succeeded => Dot::Done,
    }
}

/// A run's display name: its branch without `mellifer/`, else its title.
pub(crate) fn run_name(r: &mellifer_core::Run) -> String {
    r.branch
        .as_deref()
        .map(|b| b.strip_prefix("mellifer/").unwrap_or(b).to_string())
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| r.title.clone())
}

/// A lead's result is its plan as JSON: the line to show is the plan's summary.
fn plan_summary(r: &mellifer_core::Run) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(r.result_text.as_deref()?).ok()?;
    let s = v.get("summary")?.as_str()?.lines().next()?.trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// First line of the run's result, else of its error.
fn last_line(r: &mellifer_core::Run) -> String {
    let first = |s: &Option<String>| {
        s.as_deref()
            .and_then(|t| t.lines().map(str::trim).find(|l| !l.is_empty()))
            .map(str::to_string)
    };
    plan_summary(r)
        .or_else(|| first(&r.result_text))
        .or_else(|| first(&r.error))
        .unwrap_or_else(|| match r.status {
            RunStatus::Queued => "queued".into(),
            RunStatus::Running => "working…".into(),
            _ => String::new(),
        })
}

/// The crew the page shows: the pick (while the sidebar hasn't moved),
/// else the crew of the sidebar selection, else the first crew.
pub(crate) fn pick_crew<'a>(
    st: &'a StatusResult,
    selected: Option<&str>,
    pick: Option<&(String, Option<String>)>,
) -> Option<&'a CrewView> {
    if let Some((name, at)) = pick
        && at.as_deref() == selected
        && let Some(cv) = st.crews.iter().find(|cv| &cv.crew.name == name)
    {
        return Some(cv);
    }
    if let Some(sel) = selected {
        if let Some(name) = sel.strip_prefix("crew:")
            && let Some(cv) = st.crews.iter().find(|cv| cv.crew.name == name)
        {
            return Some(cv);
        }
        if let Some(id) = sel.strip_prefix("run:").and_then(|i| i.parse::<i64>().ok())
            && let Some(cv) = st
                .crews
                .iter()
                .find(|cv| cv.goals.iter().any(|g| g.runs.iter().any(|r| r.id == id)))
        {
            return Some(cv);
        }
    }
    st.crews.first()
}

fn live_board(st: &StatusResult, cv: &CrewView, today_start: i64) -> Board {
    let mut cards = Vec::new();
    let mut spent_today = 0.0;
    let (mut spent, mut budget) = (0.0, 0.0);
    for gv in &cv.goals {
        spent += gv.goal.spent_usd;
        budget += gv.goal.budget_usd;
        for r in &gv.runs {
            if r.created_at >= today_start {
                spent_today += r.cost_usd;
            }
        }
        // A retry replaces the attempt before it.
        for r in latest_runs(&gv.runs) {
            let act = match (r.status, gv.goal.status) {
                (RunStatus::Queued | RunStatus::Running, _) => {
                    Some(("Stop", method::RUN_STOP, json!({"run_id": r.id})))
                }
                (RunStatus::Stopped, st) if st.is_open() => {
                    Some(("Resume", method::RESUME, json!({"goal_id": gv.goal.id})))
                }
                (RunStatus::Stopped | RunStatus::Failed, GoalStatus::Failed) => {
                    Some(("Try again", method::RESUME, json!({"goal_id": gv.goal.id})))
                }
                _ => None,
            };
            cards.push(Card {
                key: format!("run:{}", r.id),
                name: run_name(r),
                agent: crate::agents::label(r.agent).into(),
                dot: dot_of(r.status),
                col: col_of(r.status),
                tool: None,
                line: last_line(r),
                result: None,
                need: None,
                meta: crate::agents::with_cost(
                    format!("goal #{}", gv.goal.id),
                    r.agent,
                    r.cost_usd,
                ),
                act,
            });
        }
    }
    let n = |col| cards.iter().filter(|k| k.col == col).count().to_string();
    let stats = vec![
        ("Working", n(Col::Working)),
        ("Needs input", n(Col::Input)),
        ("Done", n(Col::Done)),
        ("Spent today", usd(spent_today)),
        ("Budget", format!("{} / {}", usd(spent), usd(budget))),
    ];
    Board {
        name: cv.crew.name.clone(),
        sub: format!(
            "{} · {} session{}",
            st.hostname,
            cards.len(),
            if cards.len() == 1 { "" } else { "s" }
        ),
        crumb: format!("{} / {}", st.hostname, cv.crew.name),
        projects: st.crews.iter().map(|c| c.crew.name.clone()).collect(),
        stats,
        cards,
        repo: Some(cv.crew.repo.clone()),
    }
}

fn today_start() -> i64 {
    jiff::Zoned::now()
        .start_of_day()
        .map(|z| z.timestamp().as_second())
        .unwrap_or(0)
}

// ------------------------------------------------------------------- demo

/// `SESS` in the prototype: name, repo, model, cost, checkpoints, last
/// tool row, state, decision, goal.
struct DemoSess {
    name: &'static str,
    repo: &'static str,
    model: &'static str,
    cost: f64,
    turns: usize,
    last: (&'static str, &'static str, &'static str),
    dot: Dot,
    need: Option<(&'static str, bool)>,
    goal: &'static str,
}

const DEMO: [DemoSess; 8] = [
    DemoSess {
        name: "fix-auth-redirect",
        repo: "api-server",
        model: "Claude Opus",
        cost: 0.84,
        turns: 6,
        last: ("Bash", "pnpm test auth", "14 passed"),
        dot: Dot::Needs,
        need: Some(("Allow Stripe test access?", false)),
        goal: "login fix",
    },
    DemoSess {
        name: "checkout-perf",
        repo: "api-server",
        model: "Claude Opus",
        cost: 3.40,
        turns: 5,
        last: ("Bash", "pnpm test checkout", "41/41 passed"),
        dot: Dot::Done,
        need: None,
        goal: "checkout 2×",
    },
    DemoSess {
        name: "add-pagination",
        repo: "api-server",
        model: "Codex",
        cost: 0.62,
        turns: 4,
        last: ("Bash", "pnpm test orders", "running…"),
        dot: Dot::Working,
        need: None,
        goal: "orders v2",
    },
    DemoSess {
        name: "webhook-retry",
        repo: "api-server",
        model: "Claude Sonnet",
        cost: 0.38,
        turns: 3,
        last: ("Bash", "pnpm test webhook --repeat 50", "50/50 passed"),
        dot: Dot::Done,
        need: None,
        goal: "orders v2",
    },
    DemoSess {
        name: "a11y-pass",
        repo: "web",
        model: "Claude Sonnet",
        cost: 1.92,
        turns: 18,
        last: ("Bash", "pnpm lint --fix", "no change"),
        dot: Dot::Needs,
        need: Some(("Accessibility agent is stuck", false)),
        goal: "a11y",
    },
    DemoSess {
        name: "migrate-to-vite",
        repo: "web",
        model: "Claude Opus",
        cost: 1.10,
        turns: 5,
        last: ("Bash", "pnpm smoke:routes", "64/64 load"),
        dot: Dot::Needs,
        need: Some(("How should the path aliases migrate?", false)),
        goal: "vite",
    },
    DemoSess {
        name: "eval-sweep",
        repo: "ml-evals",
        model: "Codex",
        cost: 0.31,
        turns: 3,
        last: ("Bash", "pytest evals", "45 passed · 3 failed"),
        dot: Dot::Red,
        need: Some(("3 tests failing after the tokenizer bump", true)),
        goal: "evals",
    },
    DemoSess {
        name: "dataloader-speed",
        repo: "ml-evals",
        model: "Claude Opus",
        cost: 0.94,
        turns: 3,
        last: ("Bash", "python bench_loader.py", "running…"),
        dot: Dot::Working,
        need: None,
        goal: "evals",
    },
];

/// `PB`: month budget per repo.
fn demo_budget(repo: &str) -> (u32, u32) {
    match repo {
        "web" => (2180, 2400),
        "ml-evals" => (682, 700),
        _ => (1950, 2500),
    }
}

fn thousands(n: u32) -> String {
    if n >= 1000 {
        format!("{},{:03}", n / 1000, n % 1000)
    } else {
        n.to_string()
    }
}

fn demo_board(selected: Option<&str>, pick: Option<&(String, Option<String>)>) -> Board {
    let projects: Vec<String> = ["api-server", "web", "ml-evals"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let repo = pick
        .map(|(p, _)| p.clone())
        .or_else(|| {
            selected
                .and_then(|s| DEMO.iter().find(|d| d.name == s))
                .map(|d| d.repo.to_string())
        })
        .unwrap_or_else(|| "api-server".into());
    let bx = if repo == "ml-evals" {
        "build-box"
    } else {
        "gpu-box"
    };
    let cards: Vec<Card> = DEMO
        .iter()
        .filter(|d| d.repo == repo)
        .map(|d| Card {
            key: d.name.into(),
            name: d.name.into(),
            agent: d.model.into(),
            dot: d.dot,
            col: match d.dot {
                Dot::Working => Col::Working,
                Dot::Done => Col::Done,
                _ => Col::Input,
            },
            tool: Some(d.last.0.into()),
            line: d.last.1.chars().take(30).collect(),
            result: Some(d.last.2.into()),
            need: d.need.map(|(t, red)| (t.into(), red)),
            meta: format!("{} checkpoints · ${:.2} · {}", d.turns, d.cost, d.goal),
            act: None,
        })
        .collect();
    let n = |col| cards.iter().filter(|k| k.col == col).count().to_string();
    let spent: f64 = DEMO.iter().filter(|d| d.repo == repo).map(|d| d.cost).sum();
    let (a, b) = demo_budget(&repo);
    Board {
        sub: format!("{bx} · {} sessions", cards.len()),
        crumb: format!("{bx} / {repo}"),
        stats: vec![
            ("Working", n(Col::Working)),
            ("Needs input", n(Col::Input)),
            ("Done", n(Col::Done)),
            ("Spent today", format!("${spent:.2}")),
            (
                "Month budget",
                format!("${} / ${}", thousands(a), thousands(b)),
            ),
        ],
        name: repo,
        projects,
        cards,
        repo: None,
    }
}

fn board(v: &MainView) -> Option<Board> {
    let selected = v.model.selected.as_deref();
    let pick = v.pages.project.pick.as_ref();
    if v.model.demo {
        return Some(demo_board(selected, pick));
    }
    let st = v.model.live.as_deref()?;
    let cv = pick_crew(st, selected, pick)?;
    Some(live_board(st, cv, today_start()))
}

// ----------------------------------------------------------------- render

/// Select `key` in the sidebar and open its session.
/// Open a session from a card (and switch to the Session view).
pub(crate) fn open_session(this: &mut MainView, key: String, cx: &mut Context<MainView>) {
    this.go(Page::Session, cx);
    this.select(key, cx);
}

fn picker(b: &Board, cx: &mut Context<MainView>) -> Div {
    let mut s = div()
        .flex()
        .items_center()
        .gap(px(2.))
        .p(px(3.))
        .rounded(rd(9.))
        .bg(c(SEG))
        .border_1()
        .border_color(c(LINE2));
    for (ix, name) in b.projects.iter().enumerate() {
        let on = *name == b.name;
        let name = name.clone();
        s = s.child(
            div()
                .id(("proj-pick", ix))
                .h(px(28.))
                .px(px(12.))
                .rounded(rd(6.))
                .flex()
                .items_center()
                .cursor_pointer()
                .when(on, |d| d.bg(mellifer_ui::selected()))
                .child(
                    text(name.clone(), 14., if on { INK } else { MUTE })
                        .font_weight(FontWeight::MEDIUM)
                        .whitespace_nowrap(),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let at = this.model.selected.clone();
                    this.pages.project.pick = Some((name.clone(), at));
                    cx.notify();
                })),
        );
    }
    s
}

/// New goal for the crew on the board.
fn new_goal(b: &Board, id: &'static str, cx: &mut Context<MainView>) -> Stateful<Div> {
    let crew = b.name.clone();
    button(BtnKind::Primary)
        .id(id)
        .cursor_pointer()
        .child("New goal")
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            crate::forms::new_goal_for(this, &crew, window, cx);
        }))
}

/// Live: open the crew's repository in the file manager.
fn open_folder(repo: std::path::PathBuf, cx: &mut Context<MainView>) -> Stateful<Div> {
    button_sm(BtnKind::Default)
        .id("proj-folder")
        .cursor_pointer()
        .child("Open folder")
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            match mellifer_sys::canonicalize(&repo) {
                Ok(p) => cx.open_with_system(&p),
                Err(e) => crate::toast::error(this, format!("{}: {e}", repo.display())),
            }
            cx.notify();
        }))
}

fn header(b: &Board, cx: &mut Context<MainView>) -> Div {
    super::top_row()
        .child(super::h1(b.name.clone()))
        .child(mono_text(b.sub.clone(), 13., DIM).whitespace_nowrap())
        .child(drag_space())
        // Live with one crew there is nothing to switch to.
        .when(b.repo.is_none() || b.projects.len() > 1, |d| {
            d.child(picker(b, cx))
        })
        .when_some(b.repo.clone(), |d, repo| {
            d.child(open_folder(repo, cx))
                // An empty board has the button in the middle.
                .when(!b.cards.is_empty(), |d| {
                    d.child(new_goal(b, "proj-new-goal", cx).h(px(28.)).px(px(10.)))
                })
        })
}

fn stats(b: &Board) -> Div {
    div()
        .flex_none()
        .flex()
        .gap(px(28.))
        .py(px(16.))
        .px(px(24.))
        .border_b_1()
        .border_color(c(LINE))
        .children(b.stats.iter().map(|(k, v)| {
            div().flex().flex_col().child(text(*k, 13.5, MUTE)).child(
                text(v.clone(), 20., INK)
                    .mt(px(2.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_nowrap(),
            )
        }))
}

fn card(v: &MainView, k: &Card, ix: usize, cx: &mut Context<MainView>) -> AnyElement {
    let tag = format!("proj:{}", k.key);
    let meta = mono_text(k.meta.clone(), 12.5, DIM);
    let foot = match &k.act {
        None => meta.mt(px(10.)),
        Some((label, m, p)) => div()
            .mt(px(10.))
            .flex()
            .items_center()
            .child(meta.flex_1().min_w_0())
            .child(
                // Clicks on the button don't open the card.
                div()
                    .id("proj-act")
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        rpc_button(v, label, &tag, m, p.clone(), cx)
                            .h(px(28.))
                            .px(px(10.))
                            .text_size(ts(13.))
                            .hover(|s| s.border_color(c(BORDER_STRONG))),
                    ),
            ),
    };
    let key = k.key.clone();
    let line = div()
        .mt(px(10.))
        .flex()
        .gap(px(8.))
        .font_family(mono())
        .text_size(cs(13.))
        .line_height(cs(18.))
        .when_some(k.tool.clone(), |d, t| {
            d.child(div().flex_none().text_color(c(INK)).child(t))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(c(INK2))
                .when(k.tool.is_none(), |d| {
                    d.whitespace_nowrap().overflow_hidden().text_ellipsis()
                })
                .child(k.line.clone()),
        )
        .when_some(k.result.clone(), |d, r| {
            d.child(
                div()
                    .flex_none()
                    .max_w(px(110.))
                    .text_size(ts(12.5))
                    .text_color(c(DIM))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(r),
            )
        });
    div()
        .id(("proj-card", ix))
        .bg(c(RAI))
        .border_1()
        .border_color(c(LINE))
        .rounded(rd(13.))
        .py(px(14.))
        .px(px(16.))
        .cursor_pointer()
        .hover(|s| s.border_color(c(BORDER_STRONG)))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(9.))
                .child(dot(k.dot))
                .child(
                    mono_text(k.name.clone(), 14., INK)
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                )
                .child(
                    text(k.agent.clone(), 13., MUTE)
                        .flex_none()
                        .whitespace_nowrap(),
                ),
        )
        .child(line)
        .when_some(k.need.clone(), |d, (t, red)| {
            d.child(
                text(t, 13.5, if red { 0xF2C4BC } else { INK })
                    .mt(px(10.))
                    .py(px(9.))
                    .px(px(11.))
                    .rounded(rd(9.))
                    .bg(c(if red { REDB } else { AMBB }))
                    .font_weight(FontWeight::MEDIUM),
            )
        })
        .child(foot)
        .children(reply_line(v, &tag).map(|e| e.mt(px(8.))))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            open_session(this, key.clone(), cx);
        }))
        .into_any_element()
}

fn column(
    v: &MainView,
    label: &'static str,
    col: Col,
    b: &Board,
    cx: &mut Context<MainView>,
) -> Div {
    let cards: Vec<(usize, &Card)> = b
        .cards
        .iter()
        .enumerate()
        .filter(|(_, k)| k.col == col)
        .collect();
    let mut d = div()
        .flex_1()
        .flex_basis(px(0.))
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(4.))
                .pb(px(4.))
                .child(text(label, 14., INK).font_weight(FontWeight::SEMIBOLD))
                .child(mono_text(cards.len().to_string(), 13., DIM)),
        );
    if cards.is_empty() {
        d = d.child(text("Nothing here.", 13.5, DIM).py(px(6.)).px(px(4.)));
    }
    for (ix, k) in cards {
        d = d.child(card(v, k, ix, cx));
    }
    d
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let Some(b) = board(v) else {
        return div()
            .flex_1()
            .flex()
            .flex_col()
            .child(super::top("Project", None, div()))
            .child(if v.no_crews() {
                super::empty(
                    "No crews yet",
                    "A crew is a repository and the agents that work in it. Set one up, and its sessions show up on this board.",
                )
                .child(v.first_crew_button(cx).mt(px(8.)))
            } else {
                waiting(v, cx)
            })
            .into_any_element();
    };
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(header(&b, cx))
        .when(
            super::any_value(b.stats.iter().map(|(_, v)| v.as_str())),
            |d| d.child(stats(&b)),
        )
        .child(if b.cards.is_empty() {
            super::empty(
                format!("Nothing running in {}", b.name),
                "Give the crew a goal. Its lead plans it, and every agent working on it gets a card here.",
            )
            .child(new_goal(&b, "proj-first-goal", cx).mt(px(8.)))
            .into_any_element()
        } else {
            div()
                .id("proj-board")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .py(px(18.))
                .px(px(24.))
                .flex()
                .items_start()
                .gap(px(14.))
                .child(column(v, "Needs input", Col::Input, &b, cx))
                .child(column(v, "Working", Col::Working, &b, cx))
                .child(column(v, "Done", Col::Done, &b, cx))
                .into_any_element()
        })
        .into_any_element()
}

pub fn crumb(v: &MainView) -> SharedString {
    board(v).map(|b| b.crumb.into()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::{Crew, Goal, Run, RunKind};
    use mellifer_protocol::GoalView;

    fn run(id: i64, status: RunStatus, kind: RunKind, created_at: i64, cost: f64) -> Run {
        Run {
            id,
            crew_id: 1,
            goal_id: Some(7),
            kind,
            agent: mellifer_core::Agent::Claude,
            title: format!("task {id}"),
            prompt: String::new(),
            status,
            session_id: None,
            worktree: None,
            branch: (kind == RunKind::Worker).then(|| format!("mellifer/{id}-fix-thing")),
            cost_usd: cost,
            result_text: Some("All tests pass.\nMore detail".into()),
            denials: serde_json::Value::Null,
            error: None,
            attempt: 1,
            created_at,
            started_at: None,
            finished_at: None,
        }
    }

    fn status() -> StatusResult {
        let goal = Goal {
            id: 7,
            crew_id: 1,
            text: "Make it fast".into(),
            done_when: None,
            budget_usd: 5.0,
            spent_usd: 1.5,
            status: GoalStatus::Running,
            plan_summary: None,
            branch: None,
            pr_url: None,
            note: None,
            created_at: 0,
            updated_at: 0,
        };
        let crew = |id, name: &str| Crew {
            id,
            name: name.into(),
            repo: "/tmp/r".into(),
            test_cmd: None,
            checkin_minutes: 240,
            max_parallel: 2,
            default_budget_usd: 5.0,
            model: None,
            created_at: 0,
        };
        StatusResult {
            version: "0".into(),
            pid: 1,
            hostname: "mac".into(),
            crews: vec![
                CrewView {
                    crew: crew(1, "api"),
                    goals: vec![GoalView {
                        goal,
                        runs: vec![
                            run(1, RunStatus::Succeeded, RunKind::Lead, 50, 0.10),
                            run(2, RunStatus::Running, RunKind::Worker, 150, 0.25),
                            run(3, RunStatus::Failed, RunKind::Worker, 150, 0.40),
                        ],
                    }],
                },
                CrewView {
                    crew: crew(2, "web"),
                    goals: vec![],
                },
            ],
            running: 1,
            queued: 0,
            needs_you: 1,
            today_usd: 0.0,
            keeping_awake: false,
        }
    }

    #[test]
    fn live_board_maps_runs_to_columns_and_stats() {
        let st = status();
        let b = live_board(&st, &st.crews[0], 100);
        assert_eq!(b.name, "api");
        assert_eq!(b.sub, "mac · 3 sessions");
        assert_eq!(b.crumb, "mac / api");
        assert_eq!(b.projects, vec!["api", "web"]);
        let stat = |k| b.stats.iter().find(|s| s.0 == k).unwrap().1.clone();
        assert_eq!(stat("Working"), "1");
        assert_eq!(stat("Needs input"), "1");
        assert_eq!(stat("Done"), "1");
        // Only runs created since 100 count as today.
        assert_eq!(stat("Spent today"), "$0.65");
        assert_eq!(stat("Budget"), "$1.50 / $5.00");
        let w = b.cards.iter().find(|k| k.key == "run:2").unwrap();
        assert_eq!(w.name, "2-fix-thing");
        assert_eq!(w.line, "All tests pass.");
        assert_eq!(w.meta, "goal #7 · $0.25");
        assert_eq!(b.cards[0].name, "task 1");
        // A working run can be stopped; a failed one in an open goal is the
        // daemon's to retry.
        assert_eq!(w.act.as_ref().unwrap().0, "Stop");
        let f = b.cards.iter().find(|k| k.key == "run:3").unwrap();
        assert_eq!(f.act, None);
    }

    #[test]
    fn crew_follows_selection_and_pick() {
        let st = status();
        assert_eq!(pick_crew(&st, None, None).unwrap().crew.name, "api");
        assert_eq!(
            pick_crew(&st, Some("crew:web"), None).unwrap().crew.name,
            "web"
        );
        assert_eq!(
            pick_crew(&st, Some("run:3"), None).unwrap().crew.name,
            "api"
        );
        let pick = ("web".to_string(), Some("run:3".to_string()));
        assert_eq!(
            pick_crew(&st, Some("run:3"), Some(&pick))
                .unwrap()
                .crew
                .name,
            "web"
        );
        // A new sidebar selection wins over an older pick.
        assert_eq!(
            pick_crew(&st, Some("run:2"), Some(&pick))
                .unwrap()
                .crew
                .name,
            "api"
        );
    }

    #[test]
    fn demo_board_matches_prototype() {
        let b = demo_board(None, None);
        assert_eq!(b.crumb, "gpu-box / api-server");
        assert_eq!(b.stats[3].1, "$5.24");
        assert_eq!(b.stats[4].1, "$1,950 / $2,500");
    }
}
