//! The live session page's data panels: the six inspector tabs (Agents,
//! Files, Changes, Tasks, Ports, Session), the cards for goals that wait for
//! you, and the overview of a machine picked in the sidebar. Everything here
//! comes from the daemon's status or from git; demo mode never gets here.

use std::collections::HashMap;

use gpui::{
    Anchor, AnchoredPositionMode, AnyElement, ClickEvent, ClipboardItem, Context, Div, ElementId,
    FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, anchored, deferred, div, point, prelude::FluentBuilder,
};
use mellifer_core::ports::is_web;
use mellifer_core::{Agent, GoalStatus, RunKind, RunStatus, usd};
use mellifer_protocol::{BoxHealth, CrewView, ForwardView, GoalView, method};
use mellifer_ui::{
    BtnKind, Tone, button, button_sm, c, ca, color::*, cs, dot, icon, mono, mono_text, motion,
    pill_tone, px, rd, sans, text, ts,
};
use serde_json::json;

use crate::box_files::shown;
use crate::changes::{self, Line};
use crate::context::{self, RightClick};
use crate::live::{agent_name, run_dot, run_name};
use crate::model::{Change, FileKind, FleetBox, MAX_ROWS, Model};
use crate::pages::{self, Page};
use crate::view::MainView;

pub const AGENTS: usize = 0;
pub const FILES: usize = 1;
pub const CHANGES: usize = 2;
pub const TASKS: usize = 3;
pub const PORTS: usize = 4;
/// What the icon tabs are called, for their tooltips.
pub const NAMES: [&str; 6] = ["Agents", "Files", "Changes", "Tasks", "Ports", "Session"];

/// UI state of the inspector.
#[derive(Default)]
pub struct State {
    /// Folders opened or closed by hand, by path.
    pub open: HashMap<String, bool>,
    /// The file open in Changes, and its diff once git answered.
    diff: Option<(String, Option<Vec<Line>>)>,
}

// ------------------------------------------------------------------ parts

fn clip(d: Div) -> Div {
    d.min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

fn row(id: impl Into<ElementId>) -> Stateful<Div> {
    still_row(id)
        .cursor_pointer()
        .hover(|s| s.bg(mellifer_ui::hover()))
}

/// [`row`] for something that can't be opened.
fn still_row(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .min_h(px(32.))
        .px(px(10.))
        .rounded(rd(8.))
        .flex()
        .items_center()
        .gap(px(9.))
}

fn note(t: impl Into<SharedString>) -> Div {
    text(t, 14., MUTE)
        .px(px(10.))
        .py(px(8.))
        .line_height(ts(22.))
}

/// `.kv`: labels on the left, values on the right.
fn kv(rows: Vec<(&'static str, String)>, w: f32) -> Div {
    let mut d = div().flex().flex_col().gap(px(10.));
    for (k, val) in rows {
        d = d.child(
            div()
                .flex()
                .gap(px(12.))
                .child(text(k, 13.5, MUTE).w(px(w)).flex_none())
                .child(
                    mono_text(val, 13., INK)
                        .flex_1()
                        .min_w_0()
                        .line_height(ts(20.)),
                ),
        );
    }
    d
}

/// The runs shown for the selection: the goal's for a run, the crew's open
/// goals' for a crew.
fn goals_in_view(m: &Model) -> Vec<(&CrewView, &GoalView)> {
    if let Some((cv, g, _)) = m.cur_run() {
        return vec![(cv, g)];
    }
    let Some(cv) = m.cur_crew() else {
        return Vec::new();
    };
    let mut v: Vec<_> = cv.goals.iter().map(|g| (cv, g)).collect();
    v.sort_by_key(|(_, g)| std::cmp::Reverse(g.goal.id));
    v
}

/// Port forwards for the selection: the run's box, else every box.
fn ports_in_view(m: &Model) -> Vec<ForwardView> {
    let Some(f) = m.fleet.as_deref() else {
        return Vec::new();
    };
    let on = m
        .cur_run()
        .and_then(|(_, _, r)| f.run_boxes.get(&r.id).cloned());
    f.boxes
        .iter()
        .filter(|b| on.as_ref().is_none_or(|n| *n == b.view.name))
        .flat_map(|b| b.view.forwards.iter().cloned())
        .collect()
}

/// The number on an icon tab, when there is something to count.
pub fn badge(m: &Model, ix: usize) -> Option<usize> {
    let n = match ix {
        AGENTS => goals_in_view(m)
            .iter()
            .flat_map(|(_, g)| &g.runs)
            .filter(|r| r.status == RunStatus::Running)
            .count(),
        CHANGES => m.tree.as_ref().map(|t| t.changed.len()).unwrap_or(0),
        PORTS => ports_in_view(m).len(),
        _ => 0,
    };
    (n > 0).then_some(n)
}

/// The open tab: its title, the small text next to it, and its body.
pub fn panel(v: &MainView, ix: usize, cx: &mut Context<MainView>) -> (String, String, AnyElement) {
    let (sub, body) = match ix {
        AGENTS => agents(v, cx),
        FILES => files(v, cx),
        CHANGES => changed(v, cx),
        TASKS => tasks(v, cx),
        PORTS => ports(v, cx),
        _ => session(v, cx),
    };
    (NAMES[ix.min(5)].to_string(), sub, body)
}

// ----------------------------------------------------------------- agents

fn agents(v: &MainView, cx: &mut Context<MainView>) -> (String, AnyElement) {
    let goals = goals_in_view(&v.model);
    let n: usize = goals.iter().map(|(_, g)| g.runs.len()).sum();
    let mut d = div().flex().flex_col();
    if n == 0 {
        d = d
            .child(note(
                "No agents have run yet. Give the crew a goal: its lead plans it and starts a worker for each task.",
            ))
            .child(div().px(px(10.)).pt(px(6.)).child(new_goal_button(cx)));
    }
    for (_, g) in &goals {
        if g.runs.is_empty() {
            continue;
        }
        if goals.len() > 1 {
            d = d.child(
                clip(text(goal_line(g), 12.5, DIM))
                    .px(px(10.))
                    .pt(px(12.))
                    .pb(px(4.)),
            );
        }
        let mut runs: Vec<_> = g.runs.iter().collect();
        runs.sort_by_key(|r| (r.kind != RunKind::Lead, r.id));
        for r in runs {
            let key = format!("run:{}", r.id);
            let on = v.model.selected.as_deref() == Some(key.as_str());
            d = d.child(
                row(SharedString::from(format!("ag-{}", r.id)))
                    .when(r.kind == RunKind::Worker, |d| d.pl(px(26.)))
                    .when(on, |d| d.bg(mellifer_ui::selected()))
                    .child(dot(run_dot(r.status)))
                    .child(clip(mono_text(
                        run_name(r),
                        13.,
                        if on { INK } else { INK2 },
                    )))
                    .child(
                        mono_text(
                            crate::agents::with_cost(agent_name(r.agent), r.agent, r.cost_usd),
                            12.,
                            DIM,
                        )
                        .ml_auto()
                        .flex_none(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.select(key.clone(), cx);
                    })),
            );
        }
    }
    (
        format!("{n} run{}", if n == 1 { "" } else { "s" }),
        d.into_any_element(),
    )
}

/// "#3 Fix the login loop"
fn goal_line(g: &GoalView) -> String {
    format!(
        "#{} {}",
        g.goal.id,
        g.goal.text.lines().next().unwrap_or_default()
    )
}

fn new_goal_button(cx: &mut Context<MainView>) -> Stateful<Div> {
    button_sm(BtnKind::Default)
        .id("insp-goal")
        .cursor_pointer()
        .child("New goal")
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            crate::forms::new_goal(this, window, cx);
        }))
}

// ------------------------------------------------------------------ files

fn files(v: &MainView, cx: &mut Context<MainView>) -> (String, AnyElement) {
    let mut d = div().flex().flex_col();
    match v.model.tree.as_deref() {
        None if let Some(b) = on_box(v) => d = d.child(note(format!("Reading the files on {b}…"))),
        None if let Some(b) = far(v) => d = d.child(note(b)),
        None if v.model.cur_crew().is_some() || v.model.cur_project().is_some() => {
            d = d.child(note("Reading the files…"))
        }
        None => d = d.child(note("Pick a crew or a session to see its files.")),
        Some(t) => {
            if let Some(n) = &t.note {
                d = d.child(note(n.clone()));
            } else if t.paths.is_empty() {
                d = d.child(note("This repository has no files yet."));
            }
        }
    }
    for (ix, f) in v.model.files.iter().enumerate() {
        let (path, dir) = (f.path.clone(), matches!(f.kind, FileKind::Dir { .. }));
        let open = f.kind == FileKind::Dir { open: true };
        // There is nothing left to edit in a deleted file.
        let deleted = f.marker == Some('D');
        let row = f.clone();
        d = d.child(
            div()
                .id(("file", ix))
                .cursor_pointer()
                .child(crate::view::file_row(f))
                .menu(cx, move |v| crate::context::file(v, &row))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    if dir {
                        this.insp.open.insert(path.clone(), !open);
                        this.refresh_files();
                        cx.notify();
                    } else if deleted {
                        open_diff(this, &path, cx);
                    } else {
                        crate::editor::open(this, &path, window, cx);
                    }
                })),
        );
    }
    if v.model.files.len() >= MAX_ROWS {
        d = d.child(note(format!("Showing the first {MAX_ROWS} rows.")));
    }
    (v.model.files_root.clone(), d.into_any_element())
}

/// Show what changed in `path`.
pub fn open_diff(v: &mut MainView, path: &str, cx: &mut Context<MainView>) {
    v.irail = CHANGES;
    show_diff(v, path, cx);
}

// ---------------------------------------------------------------- changes

fn show_diff(v: &mut MainView, path: &str, cx: &mut Context<MainView>) {
    let Some(tree) = v.model.tree.clone() else {
        return;
    };
    let Some(ch) = tree.changed.iter().find(|c| c.path == path).cloned() else {
        return;
    };
    v.insp.diff = Some((path.to_string(), None));
    cx.notify();
    cx.spawn(async move |this, cx| {
        let path = ch.path.clone();
        let lines = cx
            .background_executor()
            .spawn(async move { changes::file_diff(&tree, &ch) })
            .await;
        let _ = this.update(cx, |this, cx| {
            if let Some((p, slot)) = &mut this.insp.diff
                && *p == path
            {
                *slot = Some(lines);
                cx.notify();
            }
        });
    })
    .detach();
}

/// In the window of a box's own Mellifer, a crew's files are shown as those of
/// the project with the same folder, and a run's not at all.
fn far(v: &MainView) -> Option<String> {
    let home = v.model.fleet.as_deref()?.home.as_ref()?;
    v.model.cur_crew()?;
    Some(match v.model.selected.as_deref()?.starts_with("run:") {
        true => format!("They are in the agent's own copy on {home}. Open a terminal to see them."),
        false => format!("They are on {home}. Open the crew's folder as a project to see them."),
    })
}

/// The box the selected project is on.
fn on_box(v: &MainView) -> Option<String> {
    v.model.cur_project()?.0.project.box_name.clone()
}

fn changed(v: &MainView, cx: &mut Context<MainView>) -> (String, AnyElement) {
    let mut d = div().flex().flex_col();
    let Some(t) = v.model.tree.as_deref() else {
        return (
            String::new(),
            d.child(note(if let Some(b) = on_box(v) {
                format!("Reading the changes on {b}…")
            } else if let Some(b) = far(v) {
                b
            } else if v.model.cur_crew().is_some() || v.model.cur_project().is_some() {
                "Reading the changes…".into()
            } else {
                "Pick a crew or a session to see its changes.".into()
            }))
            .into_any_element(),
        );
    };
    if let Some(n) = &t.note {
        return (String::new(), d.child(note(n.clone())).into_any_element());
    }
    if t.changed.is_empty() {
        d = d.child(note("No changes yet."));
    } else if crate::pages::changes::here(v) {
        let read =
            |v: &mut MainView, _: &ClickEvent, _: &mut gpui::Window, cx: &mut Context<MainView>| {
                crate::pages::changes::open_beside(v, cx)
            };
        let b = crate::pages::changes::quiet("read-all", "Read them beside the chat");
        d = d.child(b.mx(px(8.)).mb(px(4.)).on_click(cx.listener(read)));
    }
    for (ix, ch) in t.changed.iter().take(MAX_ROWS).enumerate() {
        let open = v.insp.diff.as_ref().filter(|(p, _)| *p == ch.path);
        d = d.child(change_row(ix, ch, open.is_some(), cx));
        if let Some((_, lines)) = open {
            d = d.child(match lines {
                None => note("Reading the diff…"),
                Some(l) => diff_box(l),
            });
        }
    }
    if t.changed.len() > MAX_ROWS {
        d = d.child(note(format!("Showing the first {MAX_ROWS} files.")));
    }
    (totals(&t.changed), d.into_any_element())
}

/// "3 files · +12 −4"
fn totals(ch: &[Change]) -> String {
    let (a, d) = ch
        .iter()
        .filter_map(|c| c.lines)
        .fold((0, 0), |s, l| (s.0 + l.0, s.1 + l.1));
    format!(
        "{} file{} · +{a} −{d}",
        ch.len(),
        if ch.len() == 1 { "" } else { "s" }
    )
}

fn change_row(ix: usize, ch: &Change, open: bool, cx: &mut Context<MainView>) -> Stateful<Div> {
    let (folder, name) = ch.path.rsplit_once('/').unwrap_or(("", &ch.path));
    let path = ch.path.clone();
    let change = ch.clone();
    row(("chg", ix))
        .menu(cx, move |v| crate::context::change(v, &change))
        .when(open, |d| d.bg(mellifer_ui::selected()))
        .child(
            mono_text(ch.mark.to_string(), 12., INK)
                .font_weight(FontWeight::SEMIBOLD)
                .flex_none(),
        )
        .child(clip(text(shown(name), 13.5, INK)).max_w(px(170.)))
        .child(clip(mono_text(shown(folder), 12., DIM)).flex_1())
        .when_some(ch.lines, |d, (a, r)| {
            d.child(mono_text(format!("+{a}"), 12., GREEN).flex_none())
                .child(mono_text(format!("−{r}"), 12., RED).flex_none())
        })
        .when(ch.untracked, |d| {
            d.child(mono_text("new", 12., DIM).flex_none())
        })
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if this.insp.diff.as_ref().is_some_and(|(p, _)| *p == path) {
                this.insp.diff = None;
                cx.notify();
            } else {
                show_diff(this, &path, cx);
            }
        }))
}

fn diff_box(lines: &[Line]) -> Div {
    let mut code = div().flex().flex_col();
    for (k, n, t) in lines {
        let (bg, fg) = match k {
            'm' => (Some(ca(RED, 0.09)), RED),
            'p' => (Some(ca(GREEN, 0.09)), GREEN),
            _ => (None, DIM),
        };
        code = code.child(
            div()
                .flex()
                .flex_none()
                .gap(px(10.))
                .px(px(8.))
                .whitespace_nowrap()
                .when_some(bg, |d, b| d.bg(b))
                .text_color(c(fg))
                .child(
                    div()
                        .w(px(30.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .text_color(c(DIM))
                        .child(n.clone()),
                )
                .child(t.replace('\t', "    ")),
        );
    }
    div()
        .flex_none()
        .my(px(4.))
        .rounded(rd(9.))
        .bg(c(WELL))
        .border_1()
        .border_color(c(LINE))
        .py(px(8.))
        .overflow_hidden()
        .font_family(mono())
        .text_size(cs(12.))
        .line_height(cs(19.))
        .child(div().id("diff-x").overflow_x_scroll().child(code))
}

// ------------------------------------------------------------------ tasks

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Done,
    Doing,
    Stuck,
    Todo,
}

/// One step of a goal, and the run that does it.
#[derive(Debug, Clone, PartialEq)]
struct Step {
    mark: Mark,
    text: String,
    note: Option<String>,
    run: Option<i64>,
}

fn mark(s: RunStatus) -> (Mark, Option<String>) {
    match s {
        RunStatus::Queued => (Mark::Todo, Some("queued".into())),
        RunStatus::Running => (Mark::Doing, None),
        RunStatus::Stopped => (Mark::Stuck, Some("stopped".into())),
        RunStatus::Failed => (Mark::Stuck, Some("failed".into())),
        RunStatus::Succeeded => (Mark::Done, None),
    }
}

/// A goal as steps: plan, each task (its latest try), merge and test, pull
/// request.
fn steps(g: &GoalView) -> Vec<Step> {
    let mut runs: Vec<_> = g.runs.iter().collect();
    runs.sort_by_key(|r| r.id);
    let mut out = Vec::new();
    if let Some(r) = runs.iter().rfind(|r| r.kind == RunKind::Lead) {
        let (mark, note) = mark(r.status);
        out.push(Step {
            mark,
            text: "Plan the work".into(),
            note,
            run: Some(r.id),
        });
    }
    for r in mellifer_core::latest_tries(&g.runs) {
        if r.kind != RunKind::Worker {
            continue;
        }
        let (mark, note) = mark(r.status);
        out.push(Step {
            mark,
            text: r.title.clone(),
            note,
            run: Some(r.id),
        });
    }
    let status = g.goal.status;
    out.push(Step {
        mark: match status {
            GoalStatus::Done => Mark::Done,
            GoalStatus::Merging => Mark::Doing,
            _ => Mark::Todo,
        },
        text: "Merge and test".into(),
        note: None,
        run: None,
    });
    let pr = g.goal.pr_url.is_some();
    out.push(Step {
        mark: if pr { Mark::Done } else { Mark::Todo },
        text: "Open a pull request".into(),
        note: (!pr && status == GoalStatus::Done).then(|| "not opened".into()),
        run: None,
    });
    out
}

fn tasks(v: &MainView, cx: &mut Context<MainView>) -> (String, AnyElement) {
    let mut d = div().flex().flex_col();
    // A crew: its goals.
    let Some((_, g, _)) = v.model.cur_run() else {
        let goals = goals_in_view(&v.model);
        if goals.is_empty() {
            d = d.child(note(
                "No goals in the last day. A goal becomes a list of tasks here once the lead has planned it.",
            ));
        }
        for (_, g) in &goals {
            let s = steps(g);
            let done = s.iter().filter(|s| s.mark == Mark::Done).count();
            let lead = g
                .runs
                .iter()
                .filter(|r| r.kind == RunKind::Lead)
                .map(|r| r.id)
                .max();
            d = d.child(
                row(("goal-row", g.goal.id as usize))
                    .child(clip(text(goal_line(g), 13.5, INK)).flex_1())
                    .child(
                        mono_text(format!("{} {done}/{}", g.goal.status, s.len()), 12., DIM)
                            .flex_none(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| match lead {
                        Some(id) => this.select(format!("run:{id}"), cx),
                        None => this.go(Page::Goal, cx),
                    })),
            );
        }
        d = d.child(div().px(px(10.)).pt(px(10.)).child(new_goal_button(cx)));
        let n = goals.len();
        return (
            format!("{n} goal{}", if n == 1 { "" } else { "s" }),
            d.into_any_element(),
        );
    };
    let s = steps(g);
    let done = s.iter().filter(|s| s.mark == Mark::Done).count();
    let frac = done as f32 / s.len().max(1) as f32;
    d = d.child(
        div()
            .mx(px(10.))
            .mt(px(4.))
            .mb(px(10.))
            .h(px(4.))
            .rounded_full()
            .bg(c(HI))
            .child(
                div()
                    .h_full()
                    .w(gpui::relative(frac))
                    .rounded_full()
                    .bg(c(SAGE)),
            ),
    );
    for (ix, step) in s.iter().enumerate() {
        let (ic, fg) = match step.mark {
            Mark::Done => (Some(("check", GOOD)), MUTE),
            Mark::Stuck => (Some(("close", RED)), INK),
            Mark::Doing => (None, INK),
            Mark::Todo => (None, INK2),
        };
        let bullet = div()
            .size(px(16.))
            .flex_none()
            .rounded_full()
            .border_1()
            .border_color(c(match step.mark {
                Mark::Done => GOOD,
                Mark::Doing => SAGE,
                Mark::Stuck => RED,
                Mark::Todo => BORDER_HOLD,
            }))
            .flex()
            .items_center()
            .justify_center()
            .map(|d| match (ic, step.mark) {
                (Some((n, col)), _) => d.child(icon(n, 9., col)),
                (None, Mark::Doing) => d.child(div().size(px(6.)).rounded_full().bg(c(SAGE))),
                _ => d,
            });
        let run = step.run;
        // Steps the daemon does itself have no session to open.
        let base = if run.is_some() { row } else { still_row };
        d = d.child(
            base(("step", ix))
                .py(px(6.))
                .items_start()
                .child(bullet)
                .child(text(step.text.clone(), 13.5, fg).flex_1().min_w_0())
                .when_some(step.note.clone(), |d, n| {
                    d.child(
                        mono_text(n, 12., if step.mark == Mark::Stuck { RED } else { DIM })
                            .flex_none(),
                    )
                })
                .when_some(run, |d, id| {
                    d.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.select(format!("run:{id}"), cx);
                    }))
                }),
        );
    }
    if let Some(dw) = &g.goal.done_when {
        d = d.child(
            div()
                .px(px(10.))
                .pt(px(14.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(pages::lab("Done when"))
                .child(text(dw.clone(), 13.5, INK2)),
        );
    }
    (format!("{done} of {} done", s.len()), d.into_any_element())
}

// ------------------------------------------------------------------ ports

fn ports(v: &MainView, cx: &mut Context<MainView>) -> (String, AnyElement) {
    let list = ports_in_view(&v.model);
    let mut d = div().flex().flex_col().gap(px(8.)).px(px(8.));
    if list.is_empty() {
        d = d.child(note(
            "No ports are forwarded from a box. When an agent on a box starts a server, it shows up here. Servers on this computer are in the Browser tab.",
        ));
    }
    for (ix, f) in list.iter().enumerate() {
        let web = is_web(f.remote_port, f.command.as_deref());
        let (f1, f2, f3) = (f.clone(), f.clone(), f.clone());
        d = d.child(
            div()
                .id(("pt", ix))
                .menu(cx, move |_| port_menu(&f3))
                .when(web, |d| {
                    d.cursor_pointer()
                        .on_click(move |_: &ClickEvent, _, cx: &mut gpui::App| open_port(&f1, cx))
                })
                .flex_none()
                .p(px(12.))
                .rounded(rd(10.))
                .bg(c(RAI))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().size(px(7.)).rounded_full().flex_none().bg(c(SAGE)))
                        .child(clip(text(f.label(), 13.5, INK))),
                )
                .child(clip(mono_text(f.short_address(), 13.5, INK2)))
                .child(mono_text(
                    format!(
                        "port {} on {}{}",
                        f.remote_port,
                        f.box_name,
                        if f.auto { " · opened by itself" } else { "" }
                    ),
                    12.,
                    DIM,
                ))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .when(web, |d| {
                            let f = f.clone();
                            d.child(
                                button_sm(BtnKind::Default)
                                    .id(("pt-open", ix))
                                    .cursor_pointer()
                                    .child("Open")
                                    .on_click(move |_: &ClickEvent, _, cx: &mut gpui::App| {
                                        cx.stop_propagation();
                                        open_port(&f, cx)
                                    }),
                            )
                        })
                        .child(
                            button_sm(BtnKind::Ghost)
                                .id(("pt-copy", ix))
                                .cursor_pointer()
                                .child("Copy address")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    copy(this, port_address(&f2), "Address copied", cx);
                                })),
                        ),
                ),
        );
    }
    d = d.child(
        div()
            .flex()
            .gap(px(6.))
            .px(px(2.))
            .child(
                button_sm(BtnKind::Default)
                    .id("pt-browser")
                    .cursor_pointer()
                    .child("Browser tab")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.set_tab(crate::tabs::TAB_BROWSER, cx);
                    })),
            )
            .child(
                button_sm(BtnKind::Ghost)
                    .id("pt-boxes")
                    .cursor_pointer()
                    .child("Forward a port")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.go(Page::Boxes, cx);
                    })),
            ),
    );
    ("from your boxes".into(), d.into_any_element())
}

/// Open a box's port in the user's browser.
pub fn open_port(f: &ForwardView, cx: &mut gpui::App) {
    crate::tabs::open_local_url(&f.address(), cx);
}

/// What "Copy address" copies: a link, or `localhost:5432` for a program that
/// isn't a browser.
fn port_address(f: &ForwardView) -> String {
    if is_web(f.remote_port, f.command.as_deref()) {
        f.address()
    } else {
        f.short_address()
    }
}

/// The right-click menu of a box's port.
pub fn port_menu(f: &ForwardView) -> Vec<context::Item> {
    let mut items = Vec::new();
    if is_web(f.remote_port, f.command.as_deref()) {
        let f = f.clone();
        items.push(context::item("Open", move |_, _, cx| open_port(&f, cx)).icon("open"));
    }
    items.push(context::copy("Copy address", port_address(f)));
    items
}

pub fn copy(v: &mut MainView, t: String, said: &'static str, cx: &mut Context<MainView>) {
    cx.write_to_clipboard(ClipboardItem::new_string(t));
    crate::toast::push(v, said);
    cx.notify();
}

// ---------------------------------------------------------------- session

fn session(v: &MainView, cx: &mut Context<MainView>) -> (String, AnyElement) {
    let m = &v.model;
    if let Some((p, s)) = m.cur_project() {
        let view = m.session.clone().unwrap_or_default();
        let mut rows: Vec<(&'static str, String)> = vec![
            ("Project", p.project.name.clone()),
            ("Folder", p.project.path.clone()),
            ("Runs on", view.host.clone()),
        ];
        let copy = s.and_then(|s| s.copy.as_ref());
        if let Some(c) = copy.filter(|c| c.is_ready()) {
            rows[1].1.clone_from(&c.path);
            rows.push(("Its own copy", c.branch.clone()));
            if let Some(n) = &c.note {
                rows.push(("About it", n.clone()));
            }
        }
        if let Some(s) = s.filter(|s| s.kind.is_chat()) {
            rows.push(("Agent", crate::projects::agent_label(s.kind).into()));
            rows.push(("State", s.state.as_str().into()));
            rows.push(("Started", when(s.created_at)));
            rows.push(("Tool calls", view.turns.len().to_string()));
            if s.cost_usd > 0.0 && crate::prefs::COST.on() {
                rows.push(("Spent", usd(s.cost_usd)));
            }
        }
        let mut d = div().flex().flex_col();
        for (k, val) in rows {
            d = d.child(
                div()
                    .flex()
                    .gap(px(12.))
                    .py(px(5.))
                    .child(text(k, 13., DIM).w(px(76.)).flex_none())
                    .child(text(val, 13., INK2).flex_1().min_w_0()),
            );
        }
        return (String::new(), d.into_any_element());
    }
    let Some(cv) = m.cur_crew() else {
        return (
            String::new(),
            note("Pick a chat, a crew or a session.").into_any_element(),
        );
    };
    let s = m.session.clone().unwrap_or_default();
    let mut rows: Vec<(&'static str, String)> = Vec::new();
    let mut branch = None;
    match m.cur_run() {
        Some((_, g, r)) => {
            branch = r.branch.clone();
            rows.push(("State", r.status.label().into()));
            rows.push(("Runs on", s.host.clone()));
            rows.push(("Crew", cv.crew.name.clone()));
            rows.push(("Agent", agent_name(r.agent).into()));
            rows.push(("Branch", branch.clone().unwrap_or_else(|| "none".into())));
            rows.push((
                "Started",
                r.started_at.map(when).unwrap_or("not yet".into()),
            ));
            if let Some(t) = r.finished_at {
                rows.push(("Ended", when(t)));
            }
            rows.push(("Tool calls", s.turns.len().to_string()));
            rows.extend(crate::agents::cost(r.agent, r.cost_usd).map(|c| ("Spent", c)));
            if r.denial_count() > 0 {
                rows.push(("Denied", format!("{} tool calls", r.denial_count())));
            }
            rows.push(("Goal", goal_line(g)));
            rows.push((
                "Goal budget",
                format!("{} of {}", usd(g.goal.spent_usd), usd(g.goal.budget_usd)),
            ));
        }
        None => {
            let agent = m
                .crew_agents
                .get(&cv.crew.name)
                .copied()
                .unwrap_or_default();
            rows.push(("Crew", cv.crew.name.clone()));
            rows.push(("Folder", mellifer_sys::tilde(&cv.crew.repo)));
            rows.push(("Workers", agent_name(agent).into()));
            rows.push((
                "Model",
                cv.crew.model.clone().unwrap_or_else(|| "default".into()),
            ));
            rows.push(("At once", format!("{} workers", cv.crew.max_parallel)));
            rows.push((
                "Test command",
                cv.crew.test_cmd.clone().unwrap_or_else(|| "none".into()),
            ));
            rows.push(("Goal budget", usd(cv.crew.default_budget_usd)));
            rows.push((
                "Checks in",
                format!("every {} min", cv.crew.checkin_minutes),
            ));
        }
    }
    let folder = s.cwd.clone().filter(|_| s.remote.is_none());
    let n = s.turns.len();
    let d = div()
        .px(px(10.))
        .py(px(4.))
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(kv(rows, 100.))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    button_sm(BtnKind::Default)
                        .id("in-hist")
                        .cursor_pointer()
                        .child("Open history")
                        .child(mono_text(n.to_string(), 12., DIM))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.set_tab(crate::tabs::TAB_HISTORY, cx)
                        })),
                )
                .when_some(folder, |d, f| {
                    d.child(
                        button_sm(BtnKind::Default)
                            .id("in-folder")
                            .cursor_pointer()
                            .child("Show folder")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if f.exists() {
                                    cx.reveal_path(&f);
                                } else {
                                    let gone = format!("{} is not there any more", f.display());
                                    crate::toast::error(this, gone);
                                    cx.notify();
                                }
                            })),
                    )
                })
                .when_some(branch, |d, b| {
                    d.child(
                        button_sm(BtnKind::Ghost)
                            .id("in-branch")
                            .cursor_pointer()
                            .child("Copy branch")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                copy(this, b.clone(), "Branch copied", cx);
                            })),
                    )
                }),
        );
    (String::new(), d.into_any_element())
}

/// "14:05", with the date when it wasn't today.
fn when(ts: i64) -> String {
    if ts >= pages::audit::start_of_today() {
        return pages::hhmm(ts);
    }
    jiff::Timestamp::from_second(ts)
        .map(|t| {
            t.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%b %-d, %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

// ------------------------------------------------------------ needs you

/// The budget to offer a goal that ran out: half as much again, at least $5,
/// and always above what is already spent.
fn raised(budget: f64, spent: f64) -> f64 {
    (budget + (budget * 0.5).max(5.)).max(spent + 5.).ceil()
}

/// What to say after Resume: without budget the goal stays paused.
pub fn resumed(goal: i64, answer: &serde_json::Value) -> String {
    if answer[0]["status"] == "paused" {
        format!("Goal #{goal} has used up its budget. Raise it to go on.")
    } else {
        format!("Goal #{goal} is running again")
    }
}

/// Paused because its budget is used up: resuming would pause it again.
pub fn out_of_budget(g: &GoalView) -> bool {
    g.goal.status == GoalStatus::Paused && g.goal.spent_usd >= g.goal.budget_usd
}

/// Cards at the end of the conversation for goals that wait for you.
pub fn need_cards(v: &MainView, cx: &mut Context<MainView>) -> Vec<AnyElement> {
    let m = &v.model;
    let run = m.cur_run().map(|(_, _, r)| r.clone());
    goals_in_view(m)
        .into_iter()
        .filter(|(_, g)| {
            let st = g.goal.status;
            st == GoalStatus::Paused
                || st == GoalStatus::Failed
                || (st.is_open() && g.runs.iter().any(|r| r.status == RunStatus::Stopped))
        })
        .take(3)
        .map(|(_, g)| {
            let id = g.goal.id;
            let failed = g.goal.status == GoalStatus::Failed;
            let broke = out_of_budget(g);
            let why = mellifer_core::stop::explain(&g.goal, &g.runs)
                .map(|s| format!("{} {}", s.why, s.help))
                .or_else(|| run.as_ref().and_then(|r| r.error.clone()))
                .or_else(|| g.runs.iter().rev().find_map(|r| r.error.clone()))
                .unwrap_or_else(|| "It was stopped before it finished.".into());
            let key = format!("goal:{id}");
            let busy = v.busy(&key);
            let more = raised(g.goal.budget_usd, g.goal.spent_usd);
            // Paused by hand, it stays paused when the budget is raised.
            let on = if g.goal.note.as_deref() == Some("budget reached") {
                " and go on"
            } else {
                ""
            };
            let main = if busy {
                button(BtnKind::Default).id("need-busy").child("Working…")
            } else if broke {
                button(BtnKind::Primary)
                    .id(("need-raise", id as usize))
                    .cursor_pointer()
                    .child(format!("Raise the budget to {}{on}", usd(more)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.act(
                            method::GOAL_BUDGET,
                            json!({"goal_id": id, "usd": more}),
                            &format!("goal:{id}"),
                            move |_| Some(format!("Goal #{id} can now spend {}", usd(more))),
                            cx,
                        );
                    }))
            } else {
                button(BtnKind::Primary)
                    .id(("need-resume", id as usize))
                    .cursor_pointer()
                    .child(if failed { "Try again" } else { "Resume" })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.act(
                            method::RESUME,
                            json!({"goal_id": id}),
                            &format!("goal:{id}"),
                            move |v| Some(resumed(id, v)),
                            cx,
                        );
                    }))
            };
            div()
                .rounded(rd(16.))
                .border_1()
                .border_color(c(BORDER_STRONG))
                .bg(c(CARD_TOP))
                .px(px(22.))
                .py(px(20.))
                .flex()
                .flex_col()
                .child(div().flex().child(pill_tone(
                    if failed { "Failed" } else { "Waiting for you" },
                    if failed { Tone::Red } else { Tone::Amb },
                )))
                .child(
                    text(goal_line(g), 17., INK)
                        .font_weight(FontWeight::SEMIBOLD)
                        .mt(px(10.)),
                )
                .child(
                    div()
                        .mt(px(6.))
                        .font_family(sans())
                        .text_size(ts(14.5))
                        .line_height(ts(23.))
                        .text_color(c(INK2))
                        .child(why),
                )
                .child(
                    mono_text(
                        format!(
                            "{} of {} spent",
                            usd(g.goal.spent_usd),
                            usd(g.goal.budget_usd)
                        ),
                        13.,
                        DIM,
                    )
                    .mt(px(8.)),
                )
                .child(
                    div().flex().gap(px(10.)).mt(px(16.)).child(main).child(
                        button(BtnKind::Ghost)
                            .id(("need-term", id as usize))
                            .cursor_pointer()
                            .child("Look in the terminal")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.set_tab(crate::tabs::TAB_TERMINAL, cx);
                            })),
                    ),
                )
                .into_any_element()
        })
        .collect()
}

// --------------------------------------------------------------- machines

/// The overview of a machine picked in the sidebar: this computer (`None`)
/// or a box.
pub fn machine(v: &MainView, b: Option<&FleetBox>, cx: &mut Context<MainView>) -> Div {
    let m = &v.model;
    let mut rows: Vec<(&'static str, String)> = Vec::new();
    let name = match b {
        Some(b) => {
            let bv = &b.view;
            rows.push(("Address", bv.destination.clone()));
            rows.push(("State", b.meta()));
            if let Some(k) = &bv.check {
                let tool = |t: &Option<String>| t.clone().unwrap_or_else(|| "not found".into());
                if k.reachable {
                    rows.push(("git", tool(&k.git)));
                    rows.push(("claude", tool(&k.claude)));
                    rows.push(("codex", tool(&k.codex)));
                }
                if let Some(e) = &k.error {
                    rows.push(("Problem", e.clone()));
                }
            }
            for f in &bv.forwards {
                rows.push(("Port", format!("{} at {}", f.label(), f.short_address())));
            }
            bv.name.clone()
        }
        None => {
            if let Some(st) = m.live.as_deref() {
                rows.push((
                    "Background service",
                    format!("{} (process {})", st.version, st.pid),
                ));
                let awake = if st.keeping_awake {
                    "kept awake while agents work"
                } else {
                    "may sleep"
                };
                rows.push(("Sleep", awake.into()));
            }
            let sandbox = if mellifer_sys::LOCAL_SANDBOX {
                "Agents run in a sandbox"
            } else {
                "None here for most agents: they run with your own access"
            };
            rows.push(("Sandbox", sandbox.into()));
            m.live
                .as_deref()
                .map(|s| s.hostname.clone())
                .unwrap_or_default()
        }
    };

    let mut btns = div().flex().gap(px(8.)).child(
        button(BtnKind::Primary)
            .id("mc-term")
            .cursor_pointer()
            .child("Open a terminal")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.set_tab(crate::tabs::TAB_TERMINAL, cx);
            })),
    );
    if b.is_some() {
        let n = name.clone();
        let busy = v.busy(&format!("check:{name}"));
        btns = btns.child(
            button(BtnKind::Default)
                .id("mc-check")
                .child(if busy { "Checking…" } else { "Check now" })
                .when(!busy, |d| {
                    d.cursor_pointer()
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            let name = n.clone();
                            this.act(
                                method::BOX_CHECK,
                                json!({"name": n}),
                                &format!("check:{n}"),
                                move |r| Some(check_text(&name, r)),
                                cx,
                            );
                        }))
                }),
        );
    }
    btns = btns.child(
        button(BtnKind::Default)
            .id("mc-boxes")
            .cursor_pointer()
            .child("Manage boxes")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.go(Page::Boxes, cx))),
    );

    // The latest runs on this machine.
    let mut runs: Vec<_> = m
        .live
        .iter()
        .flat_map(|s| &s.crews)
        .flat_map(|cv| {
            cv.goals
                .iter()
                .flat_map(move |g| g.runs.iter().map(move |r| (cv, r)))
        })
        .filter(|(_, r)| {
            let on = m.fleet.as_deref().and_then(|f| f.run_boxes.get(&r.id));
            on.map(String::as_str) == b.map(|b| b.view.name.as_str())
        })
        .collect();
    runs.sort_by_key(|(_, r)| std::cmp::Reverse(r.id));
    let mut list = div()
        .flex()
        .flex_col()
        .child(pages::lab("Sessions here").pb(px(6.)));
    if runs.is_empty() {
        list = list.child(text(
            if b.is_some() {
                "Nothing has run here in the last day. Let a crew use this box on the Boxes page."
            } else {
                "Nothing has run here in the last day."
            },
            14.,
            DIM,
        ));
    }
    for (cv, r) in runs.into_iter().take(12) {
        let key = format!("run:{}", r.id);
        list = list.child(
            row(SharedString::from(format!("mc-{}", r.id)))
                .child(dot(run_dot(r.status)))
                .child(clip(mono_text(run_name(r), 13., INK2)))
                .child(text(cv.crew.name.clone(), 13., DIM).flex_none())
                .child(text(r.status.label(), 12.5, DIM).ml_auto().flex_none())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.select(key.clone(), cx);
                })),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap(px(22.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(text(name, 20., INK).font_weight(FontWeight::SEMIBOLD))
                .child(match b.map(|b| (b.view.health, b.installing())) {
                    None | Some((BoxHealth::Ok, false)) => pill_tone("Online", Tone::Sage),
                    Some((_, true)) => pill_tone("Installing", Tone::Amb),
                    Some((BoxHealth::Unknown, _)) => pill_tone("Not checked", Tone::Mute),
                    Some((BoxHealth::Failing, _)) => pill_tone("Not ready", Tone::Red),
                }),
        )
        .child(kv(rows, 120.))
        .child(btns)
        .child(list)
}

/// What `box.check` found, in one line.
fn check_text(name: &str, r: &serde_json::Value) -> String {
    if r["health"].as_str() == Some("ok") {
        return match r["latency_ms"].as_u64() {
            Some(ms) => format!("{name} is ready · {ms} ms"),
            None => format!("{name} is ready"),
        };
    }
    let why = r["check"]["error"].as_str().unwrap_or("not ready");
    format!("{name}: {why}")
}

// ------------------------------------------------------------ composer menus

/// What a crew's workers can run on: label, agent, model ("" is the agent's
/// default). A model set elsewhere is listed first.
pub fn agent_choices(agent: Agent, model: Option<&str>) -> (Vec<(String, Agent, String)>, usize) {
    let mut v: Vec<(String, Agent, String)> = [
        ("Claude · default", Agent::Claude, ""),
        ("Claude · opus", Agent::Claude, "opus"),
        ("Claude · sonnet", Agent::Claude, "sonnet"),
        ("Claude · haiku", Agent::Claude, "haiku"),
        ("Codex · default", Agent::Codex, ""),
    ]
    .map(|(l, a, m)| (l.to_string(), a, m.to_string()))
    .into();
    for a in crate::agents::for_crews() {
        if v.iter().all(|x| x.1 != a) {
            v.push((format!("{} · default", agent_name(a)), a, String::new()));
        }
    }
    let model = model.unwrap_or("");
    let on = v.iter().position(|(_, a, m)| *a == agent && m == model);
    let on = on.unwrap_or_else(|| {
        v.insert(
            0,
            (
                format!("{} · {model}", agent_name(agent)),
                agent,
                model.to_string(),
            ),
        );
        0
    });
    (v, on)
}

/// `trigger` with a menu that opens above it (the message box sits at the
/// bottom of the window). The trigger brings its own look under the mouse.
#[allow(clippy::too_many_arguments)]
pub fn menu_up(
    v: &MainView,
    id: &'static str,
    trigger: Div,
    options: Vec<String>,
    on: usize,
    w: f32,
    cx: &mut Context<MainView>,
    pick: impl Fn(&mut MainView, usize, &mut Context<MainView>) + 'static,
) -> Stateful<Div> {
    let open = v.pages.menu.as_deref() == Some(id);
    let pick = std::rc::Rc::new(pick);
    let wrap = trigger
        .id(id)
        .relative()
        .cursor_pointer()
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            let options = options.iter().enumerate().map(|(ix, label)| {
                let pick = pick.clone();
                context::item(label.clone(), move |v, _, cx| pick(v, ix, cx)).picked(ix == on)
            });
            context::toggle(this, id.into(), options.collect(), cx);
        }));
    if !open {
        return wrap;
    }
    wrap.child(catcher(cx))
        .child(div().absolute().top(px(-6.)).left(px(0.)).child(floating(
            v,
            Anchor::BottomLeft,
            w,
            cx,
        )))
}

/// A sidebar row's 24px button with a menu below it. The row shows it while
/// the mouse is there or the menu is open. `items` is asked at the click.
pub fn row_menu(
    v: &MainView,
    id: String,
    glyph: &'static str,
    hint: &'static str,
    cx: &mut Context<MainView>,
    items: impl Fn(&MainView) -> Vec<context::Item> + 'static,
) -> Stateful<Div> {
    let open = v.pages.menu.as_deref() == Some(id.as_str());
    let key: SharedString = id.into();
    let wrap = div()
        .id(key.clone())
        .relative()
        .size(px(24.))
        .flex_none()
        .rounded(rd(6.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(c(LINE2)))
        .when(!open, |d| {
            d.tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(hint).build(window, cx)
            })
        })
        .child(icon(glyph, 14., INK2))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            let items = items(this);
            context::toggle(this, key.clone(), items, cx);
            cx.stop_propagation();
        }));
    if !open {
        return wrap;
    }
    wrap.child(catcher(cx))
        .child(div().absolute().top(px(26.)).left(px(0.)).child(floating(
            v,
            Anchor::TopLeft,
            context::WIDTH,
            cx,
        )))
}

/// Takes any press outside an open menu, like `pages::dropdown`.
pub fn catcher(cx: &mut Context<MainView>) -> gpui::Deferred {
    let catcher = div()
        .id("menu-up-catch")
        .size(px(8000.))
        .occlude()
        .on_any_mouse_down(cx.listener(|this, _, _, cx| {
            this.pages.menu = None;
            cx.stop_propagation();
            cx.notify();
        }));
    deferred(
        anchored()
            .position_mode(AnchoredPositionMode::Window)
            .position(point(px(0.), px(0.)))
            .child(catcher),
    )
    .with_priority(1)
}

/// The list of the open menu (`context::current`).
pub fn floating(
    v: &MainView,
    corner: Anchor,
    w: f32,
    cx: &mut Context<MainView>,
) -> gpui::Deferred {
    let mut list = mellifer_ui::float()
        .id("menu-up")
        .w(px(w))
        .p(px(4.))
        .occlude()
        .flex()
        .flex_col();
    let menu = context::current(v);
    let items = menu.map(|m| m.items.as_slice()).unwrap_or_default();
    // Labels line up when only some items have an icon.
    let marks = items.iter().any(|i| i.mark.is_some());
    for (ix, it) in items.iter().enumerate() {
        if it.sep && ix > 0 {
            list = list.child(div().flex_none().h(px(1.)).my(px(4.)).bg(c(MENU_LINE)));
        }
        let on = menu.is_some_and(|m| m.hot == Some(ix));
        let (label, mark, bg) = match (on, it.danger) {
            (false, _) => (INK2, MUTE, None),
            (true, false) => (INK, INK, Some(mellifer_ui::hover())),
            (true, true) => (RED, RED, Some(c(REDB))),
        };
        let note = !it.note.is_empty();
        list = list.child(
            div()
                .id(("up-opt", ix))
                .flex_none()
                .when(!note, |d| d.h(px(28.)))
                .when(note, |d| d.py(px(5.)))
                .px(px(8.))
                .gap(px(8.))
                .rounded(rd(6.))
                .flex()
                .items_center()
                .cursor_pointer()
                .when_some(bg, |d, bg| d.bg(bg))
                .when(marks, |d| {
                    d.child(
                        div()
                            .w(px(16.))
                            .flex()
                            .flex_none()
                            .justify_center()
                            .children(it.mark.map(|m| m.draw(mark))),
                    )
                })
                .child(match note {
                    false => clip(text(it.label.clone(), 13., label)).flex_1(),
                    true => div()
                        .flex_1()
                        .min_w_0()
                        .child(clip(text(it.label.clone(), 13., label)))
                        .child(text(it.note.clone(), 12., MUTE)),
                })
                .when(!it.keys.is_empty(), |d| {
                    d.child(text(it.keys.clone(), 12., DIM).flex_none())
                })
                .when(it.picked, |d| d.child(icon("check", 10., mark)))
                // The highlight follows the mouse only when it moves, so the
                // arrow keys can take it from there.
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if let Some(m) = &mut this.pages.context
                        && m.hot != Some(ix)
                    {
                        m.hot = Some(ix);
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    context::run(this, ix, window, cx);
                    cx.stop_propagation();
                })),
        );
    }
    deferred(
        anchored()
            .anchor(corner)
            .snap_to_window_with_margin(px(8.))
            .child(motion::pop(list, "menu-up-in", 6.)),
    )
    .with_priority(2)
}

/// Between the groups of a menu.
const MENU_LINE: u32 = 0x2A2A2A;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn goal(status: &str, pr: Option<&str>, runs: Vec<(i64, &str, &str, &str)>) -> GoalView {
        let runs: Vec<Value> = runs
            .into_iter()
            .map(|(id, kind, title, status)| {
                json!({
                    "id": id, "crew_id": 1, "goal_id": 1, "kind": kind, "agent": "claude",
                    "title": title, "prompt": "p", "status": status, "session_id": null,
                    "worktree": null, "branch": null, "cost_usd": 0.1, "result_text": null,
                    "denials": null, "error": null, "attempt": 1, "created_at": 0,
                    "started_at": null, "finished_at": null
                })
            })
            .collect();
        serde_json::from_value(json!({
            "goal": {
                "id": 1, "crew_id": 1, "text": "g", "done_when": null, "budget_usd": 5.0,
                "spent_usd": 0.2, "status": status, "plan_summary": null, "branch": null,
                "pr_url": pr, "note": null, "created_at": 0, "updated_at": 0
            },
            "runs": runs
        }))
        .unwrap()
    }

    #[test]
    fn steps_use_the_latest_try() {
        let g = goal(
            "running",
            None,
            vec![
                (1, "lead", "plan", "succeeded"),
                (2, "worker", "a", "failed"),
                (3, "worker", "b", "running"),
                (4, "worker", "a", "succeeded"),
            ],
        );
        let s: Vec<_> = steps(&g)
            .into_iter()
            .map(|s| (s.text, s.mark, s.run))
            .collect();
        assert_eq!(
            s,
            vec![
                ("Plan the work".into(), Mark::Done, Some(1)),
                ("a".into(), Mark::Done, Some(4)),
                ("b".into(), Mark::Doing, Some(3)),
                ("Merge and test".into(), Mark::Todo, None),
                ("Open a pull request".into(), Mark::Todo, None),
            ]
        );
        // Done without a pull request says so.
        let s = steps(&goal("done", None, vec![]));
        assert_eq!(s[0].mark, Mark::Done);
        assert_eq!(s[1].note.as_deref(), Some("not opened"));
        let s = steps(&goal("done", Some("https://x/1"), vec![]));
        assert_eq!(s[1].mark, Mark::Done);
    }

    #[test]
    fn raised_budget_leaves_room() {
        assert_eq!(raised(10., 10.), 15.);
        assert_eq!(raised(2., 2.), 7.);
        assert_eq!(raised(10., 30.), 35.);
    }

    #[test]
    fn agent_menu_keeps_an_unknown_model() {
        let (v, on) = agent_choices(Agent::Claude, None);
        assert_eq!((v.len(), on), (5, 0));
        assert_eq!(agent_choices(Agent::Claude, Some("sonnet")).1, 2);
        assert_eq!(agent_choices(Agent::Codex, None).1, 4);
        let (v, on) = agent_choices(Agent::Codex, Some("gpt-x"));
        assert_eq!((v[on].0.as_str(), v.len()), ("Codex · gpt-x", 6));
    }

    #[test]
    fn check_result_text() {
        let ok = json!({"health": "ok", "latency_ms": 41});
        assert_eq!(check_text("gpu", &ok), "gpu is ready · 41 ms");
        let bad = json!({"health": "failing", "check": {"error": "timed out"}});
        assert_eq!(check_text("gpu", &bad), "gpu: timed out");
    }

    #[test]
    fn change_totals() {
        let ch = |lines| Change {
            path: "a".into(),
            mark: 'M',
            lines,
            untracked: false,
        };
        assert_eq!(totals(&[ch(Some((3, 1)))]), "1 file · +3 −1");
        assert_eq!(totals(&[ch(Some((3, 1))), ch(None)]), "2 files · +3 −1");
    }
}
