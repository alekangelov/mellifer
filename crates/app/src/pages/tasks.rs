//! The tasks page: issues from GitHub, Linear and Slack in one list, with
//! the selected one on the right. Reference:
//! docs/screenshots/prototype-tasks.png (`#v-tasks`, `renderTasks()`).
//!
//! Mellifer has no GitHub, Linear or Slack integration, so live mode lists
//! the crews' own tasks instead: what each lead handed to its workers, plus
//! the goals still being planned.

use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Div, FontWeight, HighlightStyle,
    InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, StyledText, div, prelude::FluentBuilder,
};
use mellifer_core::{Goal, GoalStatus, Id, Run, RunKind, RunStatus};
use mellifer_protocol::{StatusResult, method};
use mellifer_ui::{
    BtnKind, Tone, button, button_sm, c, color::*, mono_text, pill_tone, px, rd, sans, text, ts,
};

use serde_json::{Value, json};

use super::{Page, ctx, empty, lab, rank, sbody, seg, top};
use crate::context::RightClick;
use crate::live::Command;
use crate::model::Reply;
use crate::view::MainView;

/// UI state: the filter (demo: 0 all, 1 GitHub, 2 Linear, 3 Slack; live: an
/// index into `LIVE_TABS`) and the selected issue's id.
#[derive(Default)]
pub struct State {
    filter: usize,
    selected: Option<&'static str>,
    /// The bot picked in "Hand to bot", an index into `BOTS`.
    bot: usize,
    /// Issues handed to a bot this session (demo): (issue id, bot).
    handed: Vec<(&'static str, usize)>,
    /// Live: the task shown on the right.
    task: Option<Key>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Src {
    Gh,
    Ln,
    Sl,
}

impl Src {
    fn short(self) -> &'static str {
        match self {
            Src::Gh => "GH",
            Src::Ln => "LN",
            Src::Sl => "SL",
        }
    }
    fn long(self) -> &'static str {
        match self {
            Src::Gh => "GitHub",
            Src::Ln => "Linear",
            Src::Sl => "Slack",
        }
    }
    fn tile_bg(self) -> u32 {
        match self {
            Src::Gh => 0x121212,
            Src::Ln => 0x1D1C26,
            Src::Sl => 0x141414,
        }
    }
    /// The seg index that shows this source.
    fn filter(self) -> usize {
        match self {
            Src::Gh => 1,
            Src::Ln => 2,
            Src::Sl => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum St {
    Open,
    Session,
}

impl St {
    fn pill(self) -> Div {
        match self {
            St::Open => pill_tone("Open", Tone::Mute),
            St::Session => pill_tone("Session running", Tone::Amb),
        }
    }
}

/// One message in a thread: author, bold prefix, rest, is a bot.
type Msg = (&'static str, &'static str, &'static str, bool);

struct Issue {
    id: &'static str,
    src: Src,
    key: &'static str,
    repo: &'static str,
    title: &'static str,
    by: &'static str,
    labels: &'static [&'static str],
    age: &'static str,
    st: St,
    sess: Option<&'static str>,
    body: &'static str,
    thread: &'static [Msg],
}

/// `ISSUES` from the prototype, after the Slack message from Mira arrived
/// and flaky-bot picked it up (what the reference capture shows).
fn demo() -> Vec<Issue> {
    vec![
        Issue {
            id: "sl-3",
            src: Src::Sl,
            key: "#platform",
            repo: "api-server",
            title: "@flaky-bot the orders export test failed twice on main, can you fix it?",
            by: "Mira",
            labels: &[],
            age: "now",
            st: St::Session,
            sess: Some("orders-export-test"),
            body: "",
            thread: &[
                (
                    "Mira",
                    "@flaky-bot",
                    " the orders export test failed twice on main, can you fix it?",
                    false,
                ),
                (
                    "flaky-bot",
                    "",
                    "On it. Working in a session on gpu-box. I'll come back here with a tested pull request.",
                    true,
                ),
            ],
        },
        Issue {
            id: "gh-412",
            src: Src::Gh,
            key: "#412",
            repo: "api-server",
            title: "Checkout returns 500 when the cart has a deleted product",
            by: "Support",
            labels: &["bug", "p1"],
            age: "2 h",
            st: St::Open,
            sess: None,
            body: "Since Tuesday, checkout fails with a 500 when a cart line points at a product that was deleted. Sentry shows 214 events today.",
            thread: &[(
                "Jonas",
                "",
                "Seeing it in Sentry too. priceCart probably assumes every product exists.",
                false,
            )],
        },
        Issue {
            id: "sl-1",
            src: Src::Sl,
            key: "#platform",
            repo: "api-server",
            title: "can someone make webhook retries back off exponentially?",
            by: "Mira",
            labels: &[],
            age: "12 min",
            st: St::Open,
            sess: None,
            body: "",
            thread: &[(
                "Mira",
                "",
                "can someone make webhook retries back off exponentially? we hammered Shopify again last night",
                false,
            )],
        },
        Issue {
            id: "ln-88",
            src: Src::Ln,
            key: "ENG-88",
            repo: "web",
            title: "Settings page flashes unstyled for half a second",
            by: "Jonas",
            labels: &["frontend"],
            age: "5 h",
            st: St::Open,
            sess: None,
            body: "Since the Vite move, settings shows raw HTML before the CSS loads. Only on a cold load.",
            thread: &[],
        },
        Issue {
            id: "sl-2",
            src: Src::Sl,
            key: "#web",
            repo: "web",
            title: "pricing page lighthouse dropped to 61, can a bot look",
            by: "Jonas",
            labels: &[],
            age: "1 h",
            st: St::Open,
            sess: None,
            body: "",
            thread: &[(
                "Jonas",
                "",
                "pricing page lighthouse dropped to 61, can a bot look",
                false,
            )],
        },
        Issue {
            id: "gh-409",
            src: Src::Gh,
            key: "#409",
            repo: "web",
            title: "Date picker ignores the user locale",
            by: "Sara",
            labels: &["bug", "i18n"],
            age: "1 d",
            st: St::Open,
            sess: None,
            body: "Dates show in US format for German users. The picker reads navigator.language once, at import time.",
            thread: &[],
        },
        Issue {
            id: "ln-21",
            src: Src::Ln,
            key: "ML-21",
            repo: "ml-evals",
            title: "Cache tokenized eval sets between runs",
            by: "Sara",
            labels: &["perf"],
            age: "2 d",
            st: St::Open,
            sess: None,
            body: "Every eval run tokenizes 40k examples again. Cache them by tokenizer version and dataset hash.",
            thread: &[],
        },
        Issue {
            id: "gh-401",
            src: Src::Gh,
            key: "#401",
            repo: "api-server",
            title: "Webhook test is flaky on CI",
            by: "CI",
            labels: &["flaky"],
            age: "3 d",
            st: St::Session,
            sess: Some("webhook-retry"),
            body: "test/webhooks.spec.ts fails about 1 run in 12.",
            thread: &[(
                "flaky-bot",
                "",
                "On it in webhook-retry. I will prove the fix over 50 runs.",
                true,
            )],
        },
    ]
}

/// Bots with write or PR access, for the "Hand to bot" select.
const BOTS: [&str; 2] = ["flaky-bot", "deps-bot"];
/// What each bot says in the thread when it picks an issue up.
const ON_IT: [&str; 2] = [
    "On it. Working in a session on gpu-box. I'll come back here with a tested pull request.",
    "On it. Working in a session on web-box. I'll come back here with a tested pull request.",
];

fn pick_filter(v: &mut MainView, i: usize) {
    v.pages.tasks.filter = i;
}

/// `#tkNew`: opens the Start an agent sheet.
fn new_agent_button(cx: &mut Context<MainView>) -> gpui::Stateful<Div> {
    button_sm(BtnKind::Default)
        .id("tasks-new")
        .cursor_pointer()
        .child("New agent")
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            crate::forms::new_agent(this, None, window, cx);
        }))
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    if !v.model.demo {
        return live(v, cx);
    }
    let st = &v.pages.tasks;
    let segc = seg(
        "tasks-seg",
        &["All", "GitHub", "Linear", "Slack"],
        st.filter,
        26.,
        cx,
        pick_filter,
    );
    let sub = Some(SharedString::from("GitHub, Linear and Slack in one place"));

    let mut issues = demo();
    for i in issues.iter_mut() {
        if st.handed.iter().any(|(id, _)| *id == i.id) {
            i.st = St::Session;
        }
    }
    let sel = st.selected.unwrap_or("sl-3");
    let open = issues.iter().filter(|i| i.st == St::Open).count();
    let shown: Vec<&Issue> = issues
        .iter()
        .filter(|i| st.filter == 0 || i.src.filter() == st.filter)
        .collect();

    let mut list = rank("tasks-list").gap(px(8.)).child(
        div()
            .flex()
            .gap(px(14.))
            .child(
                lab(format!("Synced 1 min ago · {open} open"))
                    .w(px(142.))
                    .flex_none(),
            )
            .child(
                lab("Tag @mellifer or any bot by name in Slack, Linear or GitHub to hand it over")
                    .flex_1()
                    .min_w_0(),
            ),
    );
    for (ix, i) in shown.iter().enumerate() {
        let id = i.id;
        list = list.child(
            row(i, i.id == sel)
                .id(("task-row", ix))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.pages.tasks.selected = Some(id);
                    cx.notify();
                })),
        );
    }

    let detail = issues.iter().find(|i| i.id == sel).map(|i| {
        let bot = st
            .handed
            .iter()
            .find(|(id, _)| *id == i.id)
            .map(|(_, b)| *b);
        detail(i, bot, v, cx)
    });

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(top(
            "Tasks",
            sub,
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(segc)
                .child(new_agent_button(cx)),
        ))
        .child(
            sbody()
                .child(list)
                .child(ctx("tasks-det", 440.).children(detail)),
        )
        .into_any_element()
}

// ------------------------------------------------------------------ live

/// A row of the live list: a worker's task, or a goal without tasks yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Key {
    Goal(Id),
    Run(Id),
}

/// Where a live task stands, in the order the list shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum LiveSt {
    Needs,
    Failed,
    Working,
    Queued,
    Done,
}

impl LiveSt {
    pub(super) fn label(self) -> &'static str {
        match self {
            LiveSt::Needs => "Needs you",
            LiveSt::Failed => "Failed",
            LiveSt::Working => "Working",
            LiveSt::Queued => "Queued",
            LiveSt::Done => "Done",
        }
    }
    fn tone(self) -> Tone {
        match self {
            LiveSt::Needs => Tone::Amb,
            LiveSt::Failed => Tone::Red,
            LiveSt::Working | LiveSt::Queued => Tone::Mute,
            LiveSt::Done => Tone::Sage,
        }
    }
    /// The `LIVE_TABS` index that shows it.
    fn tab(self) -> usize {
        match self {
            LiveSt::Working | LiveSt::Queued => 1,
            LiveSt::Needs | LiveSt::Failed => 2,
            LiveSt::Done => 3,
        }
    }
}

const LIVE_TABS: [&str; 4] = ["All", "Working", "Needs you", "Done"];

/// One live task. `run` is the worker's latest attempt, or the lead's run
/// for a goal that is still being planned.
pub(super) struct Task<'a> {
    pub(super) key: Key,
    pub(super) st: LiveSt,
    pub(super) goal: &'a Goal,
    pub(super) crew: &'a str,
    pub(super) run: Option<&'a Run>,
}

impl Task<'_> {
    pub(super) fn title(&self) -> String {
        match (self.key, self.run) {
            (Key::Run(_), Some(r)) => first_line(&r.title),
            _ => first_line(&self.goal.text),
        }
    }
}

fn first_line(t: &str) -> String {
    t.lines().next().unwrap_or_default().to_string()
}

/// `t` cut to `max` characters, with an ellipsis when something is missing.
pub(super) fn clip(t: &str, max: usize) -> String {
    let t = t.trim();
    let mut out: String = t.chars().take(max).collect();
    if out.len() < t.len() {
        out.push('…');
    }
    out
}

fn run_state(goal: GoalStatus, run: RunStatus) -> LiveSt {
    match run {
        RunStatus::Running => LiveSt::Working,
        RunStatus::Succeeded => LiveSt::Done,
        RunStatus::Failed => LiveSt::Failed,
        RunStatus::Stopped => LiveSt::Needs,
        // Nothing starts it until the goal is resumed.
        RunStatus::Queued if matches!(goal, GoalStatus::Paused | GoalStatus::Failed) => {
            LiveSt::Needs
        }
        RunStatus::Queued => LiveSt::Queued,
    }
}

fn goal_state(goal: GoalStatus, lead: Option<RunStatus>) -> LiveSt {
    match (goal, lead) {
        (GoalStatus::Done, _) => LiveSt::Done,
        (GoalStatus::Failed, _) => LiveSt::Failed,
        (GoalStatus::Paused, _) => LiveSt::Needs,
        (_, Some(RunStatus::Succeeded)) => LiveSt::Working,
        (g, Some(r)) => run_state(g, r),
        (_, None) => LiveSt::Queued,
    }
}

/// Every crew's tasks: what needs you first, then by state, newest first.
/// A task that was tried again shows its latest attempt only.
pub(super) fn live_tasks(st: &StatusResult) -> Vec<Task<'_>> {
    let mut out = Vec::new();
    for cv in &st.crews {
        for gv in &cv.goals {
            let mut latest = mellifer_core::latest_tries(&gv.runs);
            latest.retain(|r| r.kind == RunKind::Worker);
            latest.sort_by(|a, b| a.title.cmp(&b.title));
            if latest.is_empty() {
                let lead = gv
                    .runs
                    .iter()
                    .filter(|r| r.kind == RunKind::Lead)
                    .max_by_key(|r| r.id);
                out.push(Task {
                    key: Key::Goal(gv.goal.id),
                    st: goal_state(gv.goal.status, lead.map(|r| r.status)),
                    goal: &gv.goal,
                    crew: &cv.crew.name,
                    run: lead,
                });
            }
            out.extend(latest.into_iter().map(|r| Task {
                key: Key::Run(r.id),
                st: run_state(gv.goal.status, r.status),
                goal: &gv.goal,
                crew: &cv.crew.name,
                run: Some(r),
            }));
        }
    }
    out.sort_by_key(|t| {
        let id = match t.key {
            Key::Goal(id) | Key::Run(id) => id,
        };
        (t.st, std::cmp::Reverse((t.goal.id, id)))
    });
    out
}

/// "just now", "12 min ago", "3 h ago", "2 d ago".
fn ago(secs: i64) -> String {
    match secs {
        ..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86_400 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86_400),
    }
}

/// Call the daemon; the answer shows up under `tag` ([`reply_line`]).
pub(super) fn rpc(v: &mut MainView, tag: &str, method: &str, params: Value) {
    v.model.replies.insert(tag.to_string(), Reply::Pending);
    v.backend.send(Command::Rpc {
        tag: tag.to_string(),
        method: method.to_string(),
        params,
    });
}

/// `tag`'s call is still waiting for its answer.
pub(super) fn pending(v: &MainView, tag: &str) -> bool {
    matches!(v.model.replies.get(tag), Some(Reply::Pending))
}

/// What to show next to the control that sent `tag`: that it is on its way,
/// or why it failed. Success shows in the page itself.
pub(super) fn reply_line(v: &MainView, tag: &str) -> Option<Div> {
    match v.model.replies.get(tag)? {
        Reply::Pending => Some(text("Asking…", 13., MUTE)),
        Reply::Err(e) => Some(text(e.clone(), 13., RED).line_height(ts(19.))),
        Reply::Ok(_) => None,
    }
}

/// The page before the daemon has answered.
pub(super) fn waiting(v: &MainView, cx: &mut Context<MainView>) -> Div {
    empty(
        "Waiting for Mellifer's background service",
        v.model
            .offline
            .clone()
            .unwrap_or_else(|| "It hasn't answered yet.".into()),
    )
    .child(super::retry_button(cx).mt(px(8.)))
}

/// The "New goal" button; it opens the sheet on the selected crew.
pub(super) fn new_goal_button(
    id: &'static str,
    kind: BtnKind,
    cx: &mut Context<MainView>,
) -> gpui::Stateful<Div> {
    button(kind)
        .id(id)
        .cursor_pointer()
        .child("New goal")
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            crate::forms::new_goal(this, window, cx);
        }))
}

fn live(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let filter = v.pages.tasks.filter.min(LIVE_TABS.len() - 1);
    let tasks = v.model.live.as_deref().map(live_tasks);
    let mut right = div().flex().items_center().gap(px(8.));
    if tasks.as_ref().is_some_and(|t| !t.is_empty()) {
        right = right
            .child(seg("tasks-seg", &LIVE_TABS, filter, 26., cx, pick_filter))
            .child(new_agent_button(cx));
    }
    let body = match tasks {
        None => waiting(v, cx),
        Some(t) if t.is_empty() => empty(
            "No tasks yet",
            "Give a crew a goal. Its lead splits the goal into tasks and they show up here.",
        )
        .child(new_goal_button("tasks-goal", BtnKind::Primary, cx).mt(px(8.))),
        Some(t) => live_list(v, &t, filter, cx),
    };
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(top(
            "Tasks",
            Some("What your crews are working on".into()),
            right,
        ))
        .child(body)
        .into_any_element()
}

fn live_list(v: &MainView, tasks: &[Task], filter: usize, cx: &mut Context<MainView>) -> Div {
    let shown: Vec<&Task> = tasks
        .iter()
        .filter(|t| filter == 0 || t.st.tab() == filter)
        .collect();
    if shown.is_empty() {
        return empty(
            "Nothing here",
            format!("No task is under \"{}\" right now.", LIVE_TABS[filter]),
        )
        .child(
            button(BtnKind::Default)
                .id("tasks-all")
                .mt(px(8.))
                .cursor_pointer()
                .child("Show all tasks")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.pages.tasks.filter = 0;
                    cx.notify();
                })),
        );
    }
    let sel = shown
        .iter()
        .find(|t| Some(t.key) == v.pages.tasks.task)
        .copied()
        .unwrap_or(shown[0]);
    let count = |s: LiveSt| tasks.iter().filter(|t| t.st == s).count();
    let mut list = rank("tasks-list").gap(px(8.)).child(lab(format!(
        "{} {} · {} working · {} queued",
        tasks.len(),
        if tasks.len() == 1 { "task" } else { "tasks" },
        count(LiveSt::Working),
        count(LiveSt::Queued),
    )));
    for (ix, t) in shown.iter().enumerate() {
        let key = t.key;
        let session = session_key(t);
        let (skey, title) = (session.clone(), t.title().to_string());
        list = list.child(
            live_row(t, key == sel.key)
                .id(("task-row", ix))
                .menu(cx, move |v| {
                    crate::context::session(v, &skey, &title, false)
                })
                .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                    this.pages.tasks.task = Some(key);
                    if ev.click_count() >= 2 {
                        this.go(Page::Session, cx);
                        this.select(session.clone(), cx);
                    }
                    cx.notify();
                })),
        );
    }
    sbody()
        .child(list)
        .child(ctx("tasks-det", 440.).child(live_detail(sel, v, cx)))
}

/// The sidebar key that opens a task: its run, or the crew's chat.
fn session_key(t: &Task) -> String {
    match t.run {
        Some(r) => format!("run:{}", r.id),
        None => format!("crew:{}", t.crew),
    }
}

/// The badge of a live task: which agent does it, or a goal.
fn live_tile(t: &Task) -> Div {
    match (t.key, t.run) {
        (Key::Run(_), Some(r)) => tile_box(RAI).child(crate::view::agent_logo(r.agent, 14.)),
        _ => badge("GO", RAI),
    }
}

fn live_row(t: &Task, on: bool) -> Div {
    let now = jiff::Timestamp::now().as_second();
    let at = t.run.map_or(t.goal.updated_at, |r| {
        r.finished_at.or(r.started_at).unwrap_or(r.created_at)
    });
    let meta = div()
        .flex()
        .items_center()
        .whitespace_nowrap()
        .child(mono_text(format!("goal #{}", t.goal.id), 12.5, DIM))
        .child(text(
            format!(" · {} · {}", t.crew, ago(now - at)),
            12.5,
            DIM,
        ));
    row_frame(on)
        .child(live_tile(t))
        .child(row_text(t.title(), meta))
        .child(pill_tone(t.st.label(), t.st.tone()).flex_none())
}

fn live_detail(t: &Task, v: &MainView, cx: &mut Context<MainView>) -> Div {
    let g = t.goal;
    let is_goal = matches!(t.key, Key::Goal(_));
    let body = match (is_goal, t.run) {
        (false, Some(r)) => clip(&r.prompt, 1500),
        _ => clip(g.plan_summary.as_deref().unwrap_or_default(), 1500),
    };
    let head = div()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(live_tile(t))
                .child(mono_text(format!("goal #{} · {}", g.id, t.crew), 13., MUTE))
                .child(div().flex_1())
                .child(pill_tone(t.st.label(), t.st.tone())),
        )
        .child(
            text(t.title(), 18., INK)
                .mt(px(12.))
                .mb(px(6.))
                .line_height(ts(24.))
                .font_weight(FontWeight::SEMIBOLD),
        )
        .when(!body.is_empty(), |d| {
            d.child(text(body, 14., INK2).line_height(ts(22.)))
        });

    // Why it stopped, in the daemon's words.
    let trouble = matches!(t.st, LiveSt::Needs | LiveSt::Failed)
        .then(|| {
            t.run
                .and_then(|r| r.error.as_deref())
                .or(g.note.as_deref())
                .map(|e| clip(e, 800))
        })
        .flatten();

    let mut kv: Vec<(&str, String)> = Vec::new();
    if !is_goal {
        kv.push(("Goal", clip(&first_line(&g.text), 120)));
    }
    if let Some(d) = &g.done_when {
        kv.push(("Done when", clip(d, 240)));
    }
    if let Some(r) = t.run {
        // A queued task has no machine yet.
        if r.started_at.is_some() {
            let host = v
                .model
                .fleet
                .as_ref()
                .and_then(|f| f.run_boxes.get(&r.id).cloned())
                .unwrap_or_else(|| mellifer_sys::THIS_MACHINE.to_string());
            kv.push(("Runs on", host));
        }
        kv.push(("Agent", crate::agents::label(r.agent).into()));
        kv.extend(crate::agents::cost(r.agent, r.cost_usd).map(|t| ("Cost", t)));
        if r.attempt > 1 {
            kv.push(("Attempt", r.attempt.to_string()));
        }
    }
    kv.push((
        "Goal budget",
        format!(
            "{} of {}",
            super::usd(g.spent_usd),
            super::usd(g.budget_usd)
        ),
    ));
    let mut facts = div().flex().flex_col();
    for (k, val) in kv {
        facts = facts.child(fact(k).child(text(val, 14., INK2).flex_1().min_w_0()));
    }
    let branch = t.run.and_then(|r| r.branch.clone());
    if let Some(b) = branch.or_else(|| g.branch.clone()) {
        let copy = b.clone();
        facts = facts.child(
            fact("Branch")
                .child(
                    mono_text(b, 13., INK2)
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap(),
                )
                .child(
                    button_sm(BtnKind::Default)
                        .id("tasks-branch")
                        .ml(px(8.))
                        .cursor_pointer()
                        .child("Copy")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                            crate::toast::push(this, "Branch name copied");
                            cx.notify();
                        })),
                ),
        );
    }

    let result = (!is_goal)
        .then(|| t.run.and_then(|r| r.result_text.as_deref()))
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .map(|s| clip(s, 1500));

    div()
        .flex()
        .flex_col()
        .gap(px(22.))
        .child(head)
        .children(
            trouble
                .map(|e| section("Why it stopped").child(text(e, 14., RED).line_height(ts(21.)))),
        )
        .child(live_actions(t, v, cx))
        .child(section("Details").child(facts))
        .children(
            result.map(|s| {
                section("What it reported").child(text(s, 14., INK2).line_height(ts(22.)))
            }),
        )
}

fn section(title: &'static str) -> Div {
    div().flex().flex_col().child(lab(title).mb(px(8.)))
}

fn fact(k: &str) -> Div {
    div()
        .flex()
        .items_center()
        .py(px(4.5))
        .child(text(k.to_string(), 14., MUTE).w(px(110.)).flex_none())
}

/// The goal can be picked up again: it was paused or failed, or this task
/// was stopped. A finished goal can't.
fn can_resume(goal: GoalStatus, run: Option<RunStatus>) -> bool {
    matches!(goal, GoalStatus::Paused | GoalStatus::Failed)
        || (goal != GoalStatus::Done && run == Some(RunStatus::Stopped))
}

/// Everything you can do with a live task.
fn live_actions(t: &Task, v: &MainView, cx: &mut Context<MainView>) -> Div {
    let g = t.goal;
    let tag = format!("tasks:goal:{}", g.id);
    let session = session_key(t);
    let mut row = div().flex().flex_wrap().gap(px(8.)).child(
        button(BtnKind::Primary)
            .id("tasks-open")
            .cursor_pointer()
            .child(if t.run.is_some() {
                "Open session"
            } else {
                "Open crew chat"
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.go(Page::Session, cx);
                this.select(session.clone(), cx);
            })),
    );
    if let Some(r) = t.run.filter(|r| r.status.is_live()) {
        let p = json!({ "run_id": r.id });
        row = row.child(rpc_button(v, "Stop", &tag, method::RUN_STOP, p, cx));
    }
    let p = json!({ "goal_id": g.id });
    if can_resume(g.status, t.run.map(|r| r.status)) {
        row = row.child(rpc_button(v, "Resume goal", &tag, method::RESUME, p, cx));
    } else if g.status.is_open() {
        row = row.child(rpc_button(v, "Pause goal", &tag, method::PAUSE, p, cx));
    }
    if let Some(u) = g.pr_url.clone().filter(|u| super::is_web_url(u)) {
        row = row.child(
            button(BtnKind::Default)
                .id("tasks-pr")
                .cursor_pointer()
                .child("Open pull request")
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    super::open_web_url(&u, cx);
                })),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(row)
        .children(reply_line(v, &tag))
}

/// A button that calls the daemon, dimmed while `tag` is waiting.
pub(super) fn rpc_button(
    v: &MainView,
    label: &'static str,
    tag: &str,
    method: &'static str,
    params: Value,
    cx: &mut Context<MainView>,
) -> gpui::Stateful<Div> {
    let busy = pending(v, tag);
    let tag = tag.to_string();
    let b = button(BtnKind::Default).id(label).child(label);
    if busy {
        return b.opacity(0.5);
    }
    b.cursor_pointer()
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            rpc(this, &tag, method, params.clone());
            cx.notify();
        }))
}

/// `.tile`: 26px source badge.
fn tile(src: Src) -> Div {
    badge(src.short(), src.tile_bg())
}

fn badge(label: &'static str, bg: u32) -> Div {
    tile_box(bg).child(
        mono_text(label, 10.5, INK2)
            .font_weight(FontWeight::SEMIBOLD)
            .line_height(ts(12.)),
    )
}

fn tile_box(bg: u32) -> Div {
    div()
        .size(px(26.))
        .flex_none()
        .rounded(rd(7.))
        .border_1()
        .border_color(c(LINE2))
        .bg(c(bg))
        .flex()
        .items_center()
        .justify_center()
}

/// `.lbl`: small mono label chip.
fn lbl(t: &'static str) -> Div {
    div()
        .ml(px(6.))
        .px(px(6.))
        .rounded(rd(5.))
        .border_1()
        .border_color(c(LINE2))
        .child(mono_text(t, 11.5, MUTE).line_height(ts(16.)))
}

/// `.trow`: one issue.
fn row(i: &Issue, on: bool) -> Div {
    let meta = div()
        .flex()
        .items_center()
        .whitespace_nowrap()
        .child(mono_text(i.key, 12.5, DIM))
        .child(text(
            format!(" · {} · {} · {}", i.repo, i.by, i.age),
            12.5,
            DIM,
        ))
        .children(i.labels.iter().map(|l| lbl(l)));
    row_frame(on)
        .child(tile(i.src))
        .child(row_text(i.title, meta))
        .child(i.st.pill())
}

/// The raised, clickable frame of a row; `on` is the selected one.
fn row_frame(on: bool) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .py(px(12.))
        .px(px(14.))
        .rounded(rd(12.))
        .border_1()
        .cursor_pointer()
        .when(on, |d| d.bg(c(0x121212)).border_color(c(BORDER_HOLD)))
        .when(!on, |d| {
            d.bg(c(RAI))
                .border_color(gpui::transparent_black())
                .hover(|s| s.border_color(c(LINE2)))
        })
}

/// A row's title over its meta line.
fn row_text(title: impl Into<SharedString>, meta: Div) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            text(title, 14.5, INK)
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis(),
        )
        .child(meta)
}

/// The right-hand detail of the selected issue (`renderTaskDet()`).
fn detail(i: &Issue, bot: Option<usize>, v: &MainView, cx: &mut Context<MainView>) -> Div {
    let head = div()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(tile(i.src))
                .child(mono_text(
                    format!("{} · {}", i.src.long(), i.key),
                    13.,
                    MUTE,
                ))
                .child(div().flex_1())
                .child(i.st.pill()),
        )
        .child(
            text(i.title, 18., INK)
                .mt(px(12.))
                .mb(px(6.))
                .line_height(ts(24.))
                .font_weight(FontWeight::SEMIBOLD),
        )
        .when(!i.body.is_empty(), |d| {
            d.child(text(i.body, 14., INK2).line_height(ts(22.)))
        });

    let thread_lab = if i.src == Src::Sl {
        "Slack thread"
    } else {
        "Comments"
    };
    let mut thr = div().flex().flex_col().gap(px(10.));
    if i.thread.is_empty() {
        thr = thr.child(text("No comments yet.", 13.5, MUTE));
    }
    for m in i.thread {
        thr = thr.child(msg(m));
    }
    if let Some(b) = bot {
        thr = thr.child(msg(&(BOTS[b], "", ON_IT[b], true)));
    }
    let thread = div()
        .flex()
        .flex_col()
        .child(lab(thread_lab).mb(px(8.)))
        .child(thr);

    let work = if i.st == St::Open {
        let reply = if i.src == Src::Sl {
            "the Slack thread"
        } else {
            i.src.long()
        };
        div()
            .flex()
            .flex_col()
            .child(lab("Hand it over").mb(px(8.)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child({
                        // `tkStart`: newAgent with the issue as the prompt.
                        let prompt = if i.body.is_empty() {
                            format!("{} Fix it and prove it with a test.", i.title)
                        } else {
                            format!("{}. {} Fix it and prove it with a test.", i.title, i.body)
                        };
                        let from = format!("{} · {}", i.key, i.src.long());
                        let repo = i.repo;
                        button(BtnKind::Primary)
                            .id("tasks-start")
                            .justify_center()
                            .cursor_pointer()
                            .child("Start a session from this")
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                crate::forms::new_agent(
                                    this,
                                    Some(crate::forms::Prefill {
                                        text: prompt.clone(),
                                        from: Some(from.clone()),
                                        repo: Some(repo.to_string()),
                                    }),
                                    window,
                                    cx,
                                );
                            }))
                    })
                    .child({
                        let (id, key) = (i.id, i.key);
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(super::dropdown(
                                "tasks-bot",
                                &BOTS,
                                v.pages.tasks.bot,
                                (284., 36.),
                                v,
                                cx,
                                std::rc::Rc::new(|this: &mut MainView, i| {
                                    this.pages.tasks.bot = i
                                }),
                            ))
                            .child(
                                button(BtnKind::Default)
                                    .id("tasks-hand")
                                    .flex_1()
                                    .justify_center()
                                    .cursor_pointer()
                                    .child("Hand to bot")
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        let st = &mut this.pages.tasks;
                                        let b = st.bot.min(BOTS.len() - 1);
                                        st.handed.push((id, b));
                                        crate::toast::push(
                                            this,
                                            format!("{} is on {key}", BOTS[b]),
                                        );
                                        cx.notify();
                                    })),
                            )
                    })
                    .child(text(
                        format!(
                            "The bot replies in {reply}, works on its own box and comes back with a tested pull request."
                        ),
                        12.5,
                        MUTE,
                    )),
            )
    } else if let Some(b) = bot {
        div()
            .flex()
            .flex_col()
            .child(lab("Work").mb(px(8.)))
            .child(text(
                format!("{} is working on it in its own session.", BOTS[b]),
                13.5,
                MUTE,
            ))
    } else {
        div().flex().flex_col().child(lab("Work").mb(px(8.))).child(
            div().flex().gap(px(8.)).children(
                i.sess
                    .map(|s| button(BtnKind::Default).child(format!("Open {s}"))),
            ),
        )
    };

    div()
        .flex()
        .flex_col()
        .gap(px(22.))
        .child(head)
        .child(thread)
        .child(work)
}

/// `.tmsg`: avatar, name, optional "bot", text with a bold prefix.
fn msg(&(who, bold, rest, bot): &Msg) -> Div {
    let initial: String = if bot {
        "B".into()
    } else {
        who.chars().take(1).collect()
    };
    let full = format!("{bold}{rest}");
    let body = StyledText::new(full).with_highlights([(
        0..bold.len(),
        HighlightStyle {
            font_weight: Some(FontWeight::SEMIBOLD),
            color: Some(c(INK).into()),
            ..Default::default()
        },
    )]);
    div()
        .flex()
        .gap(px(10.))
        .child(
            div()
                .size(px(26.))
                .flex_none()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(c(if bot { SAGEB } else { AVATAR }))
                .child(
                    text(initial, 11., if bot { SAGE } else { INK })
                        .font_weight(FontWeight::SEMIBOLD),
                ),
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
                        .items_baseline()
                        .gap(px(6.))
                        .child(text(who, 14., INK).font_weight(FontWeight::SEMIBOLD))
                        .when(bot, |d| d.child(text("bot", 12., DIM))),
                )
                .child(
                    div()
                        .font_family(sans())
                        .text_size(ts(14.))
                        .line_height(ts(22.))
                        .text_color(c(INK2))
                        .child(body),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_matches_the_capture() {
        let d = demo();
        assert_eq!(d.len(), 8);
        assert_eq!(d.iter().filter(|i| i.st == St::Open).count(), 6);
        assert_eq!(d[0].id, "sl-3");
    }

    #[test]
    fn filters_by_source() {
        let d = demo();
        let gh = d.iter().filter(|i| i.src.filter() == 1).count();
        let ln = d.iter().filter(|i| i.src.filter() == 2).count();
        let sl = d.iter().filter(|i| i.src.filter() == 3).count();
        assert_eq!((gh, ln, sl), (3, 2, 3));
    }

    fn status(goal: GoalStatus, runs: &[(Id, &str, &str, &str)]) -> StatusResult {
        let runs: Vec<Value> = runs
            .iter()
            .map(|(id, kind, title, st)| {
                json!({
                    "id": id, "crew_id": 1, "goal_id": 3, "kind": kind, "agent": "claude",
                    "title": title, "prompt": "p", "status": st, "session_id": null,
                    "worktree": null, "branch": null, "cost_usd": 0.0, "result_text": null,
                    "denials": [], "error": null, "attempt": 1, "created_at": 0,
                    "started_at": null, "finished_at": null
                })
            })
            .collect();
        serde_json::from_value(json!({
            "version": "x", "pid": 1, "hostname": "h", "running": 0, "queued": 0,
            "needs_you": 0, "today_usd": 0.0, "keeping_awake": false,
            "crews": [{
                "crew": {
                    "id": 1, "name": "web", "repo": "/r", "test_cmd": null,
                    "checkin_minutes": 240, "max_parallel": 2, "default_budget_usd": 5.0,
                    "model": null, "created_at": 0
                },
                "goals": [{
                    "goal": {
                        "id": 3, "crew_id": 1, "text": "Speed up\ncheckout", "done_when": null,
                        "budget_usd": 5.0, "spent_usd": 0.0, "status": goal.as_str(),
                        "plan_summary": null, "branch": null, "pr_url": null, "note": null,
                        "created_at": 0, "updated_at": 0
                    },
                    "runs": runs
                }]
            }]
        }))
        .unwrap()
    }

    #[test]
    fn a_goal_is_one_row_until_it_has_tasks() {
        let s = status(GoalStatus::Planning, &[(1, "lead", "plan", "running")]);
        let t = live_tasks(&s);
        assert_eq!(t.len(), 1);
        assert_eq!((t[0].key, t[0].st), (Key::Goal(3), LiveSt::Working));
        assert_eq!(t[0].title(), "Speed up");
        assert_eq!(session_key(&t[0]), "run:1");
        let s = status(GoalStatus::Planning, &[]);
        assert_eq!(session_key(&live_tasks(&s)[0]), "crew:web");
    }

    #[test]
    fn tasks_show_their_latest_attempt_and_what_needs_you_first() {
        let s = status(
            GoalStatus::Running,
            &[
                (1, "lead", "plan", "succeeded"),
                (2, "worker", "a", "failed"),
                (3, "worker", "b", "succeeded"),
                (4, "worker", "c", "stopped"),
                (5, "worker", "a", "running"),
            ],
        );
        let got: Vec<_> = live_tasks(&s).iter().map(|t| (t.key, t.st)).collect();
        assert_eq!(
            got,
            [
                (Key::Run(4), LiveSt::Needs),
                (Key::Run(5), LiveSt::Working),
                (Key::Run(3), LiveSt::Done),
            ]
        );
    }

    #[test]
    fn resume_is_offered_only_when_there_is_something_to_resume() {
        assert!(can_resume(GoalStatus::Paused, Some(RunStatus::Queued)));
        assert!(can_resume(GoalStatus::Failed, None));
        assert!(can_resume(GoalStatus::Running, Some(RunStatus::Stopped)));
        assert!(!can_resume(GoalStatus::Running, Some(RunStatus::Running)));
        assert!(!can_resume(GoalStatus::Done, Some(RunStatus::Stopped)));
        assert_eq!(
            run_state(GoalStatus::Paused, RunStatus::Queued),
            LiveSt::Needs
        );
    }

    #[test]
    fn short_texts() {
        assert_eq!(ago(5), "just now");
        assert_eq!(ago(7300), "2 h ago");
        assert_eq!(clip(" abc ", 3), "abc");
        assert_eq!(clip("äbcd", 2), "äb…");
    }
}
