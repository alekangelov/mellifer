//! The usage page. Reference: docs/screenshots/prototype-usage.png.
//!
//! Demo: the prototype's `KP` tiles, repository table, agent accounts
//! (`ACC`) and budgets. Live: numbers from the runs and goals in `status`,
//! which can be exported as CSV; budgets are changed here with
//! `goal.budget`. Agent accounts show only what the runs say, never limits
//! Mellifer can't see.

use gpui::{
    AnyElement, AppContext, ClickEvent, Context, Div, Entity, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder,
};
use gpui_component::input::{InputEvent, InputState};
use mellifer_core::{Agent, GoalStatus, Id, RunStatus, SessionKind};
use mellifer_protocol::{GoalBudgetParams, ProjectView, StatusResult, method};
use mellifer_ui::{
    BtnKind, Tone, button, button_sm, c, color::*, mono_text, pill_tone, px, rd, text, ts,
};

use super::tasks::waiting;
use super::{Page, any_value, ctx, empty, lab, rank, sbody, text_box, tnum, top, usd};
use crate::live::Command;
use crate::model::Reply;
use crate::view::MainView;

#[derive(Default)]
pub struct State {
    /// The KPI tile whose definition is open.
    kp_sel: Option<usize>,
    /// Demo: which agent account is in use.
    acc: usize,
    /// Demo: "When a limit is hit", an index into `ON_LIMIT`.
    on_limit: usize,
    /// Live: the goal whose budget is being changed.
    edit: Option<BudgetEdit>,
}

/// The open "Change budget" box.
struct BudgetEdit {
    goal: Id,
    input: Entity<InputState>,
    /// Why what was typed was refused.
    err: Option<String>,
}

const ON_LIMIT: [&str; 3] = [
    "Switch to the next account",
    "Hand off to Codex",
    "Pause and ping me",
];

/// A KPI tile: label, value, line, definition, formula.
struct Kp {
    k: String,
    v: String,
    s: String,
    /// Shown after `s`, in ink (the forecast's "over by").
    s_hi: Option<String>,
    def: String,
    formula: String,
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    if v.model.demo {
        let right = button_sm(BtnKind::Default).child("Export CSV");
        return page()
            .child(top(
                "Usage & budgets",
                Some("Acme Labs · December 1 to 19".into()),
                right,
            ))
            .child(sbody().child(demo_main(v, cx)).child(demo_aside(v, cx)))
            .into_any_element();
    }
    let Some(s) = &v.model.live else {
        return page()
            .child(top("Usage & budgets", None, div()))
            .child(waiting(v, cx))
            .into_any_element();
    };
    if v.no_crews() {
        let chats = v
            .model
            .fleet
            .as_deref()
            .map(|f| chat_costs(&f.projects))
            .unwrap_or_default();
        return page()
            .child(top("Usage", None, div()))
            .child(chats_main(s.today_usd, &chats, cx))
            .into_any_element();
    }
    let u = live_usage(s);
    // Nothing to export before the first run.
    let right = if u.agents.is_empty() {
        div().into_any_element()
    } else {
        button_sm(BtnKind::Default)
            .id("usage-csv")
            .cursor_pointer()
            .child("Export CSV")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| export_csv(this, cx)))
            .into_any_element()
    };
    page()
        .child(top(
            "Usage & budgets",
            Some(format!("{} · open goals and the last day", s.hostname).into()),
            right,
        ))
        .child(
            sbody()
                .child(live_main(&u, v, cx))
                .child(live_aside(&u, v, cx)),
        )
        .into_any_element()
}

fn page() -> Div {
    div().flex_1().min_h_0().flex().flex_col()
}

// ------------------------------------------------------------- shared parts

/// `.kpis` of clickable `.kpi` tiles; the open one gets a lighter border.
fn kp_tiles(tiles: &[Kp], sel: Option<usize>, cx: &mut Context<MainView>) -> Div {
    let mut row = div().flex().gap(px(12.));
    for (ix, k) in tiles.iter().enumerate() {
        let on = sel == Some(ix);
        let mut sub = div()
            .mt(px(2.))
            .flex()
            .flex_wrap()
            .gap_x(px(4.))
            .child(text(k.s.clone(), 13., MUTE));
        if let Some(h) = &k.s_hi {
            sub = sub.child(text(h.clone(), 13., AMB));
        }
        row = row.child(
            div()
                .id(("usage-kpi", ix))
                .flex_1()
                .flex_basis(px(0.))
                .min_w_0()
                .bg(c(RAI))
                .rounded(rd(14.))
                .border_1()
                .border_color(if on {
                    c(BORDER_HOLD)
                } else {
                    gpui::transparent_black().into()
                })
                .hover(|d| d.border_color(c(LINE2)))
                .cursor_pointer()
                .py(px(16.))
                .px(px(18.))
                .flex()
                .flex_col()
                .child(text(k.k.clone(), 13.5, MUTE))
                .child(
                    text(k.v.clone(), 28., INK)
                        .mt(px(4.))
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(sub)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let s = &mut this.pages.usage.kp_sel;
                    *s = if *s == Some(ix) { None } else { Some(ix) };
                    cx.notify();
                })),
        );
    }
    row
}

/// `.def`: the open tile's definition, or the hint line.
fn def_or_hint(tiles: &[Kp], sel: Option<usize>, hint: String) -> Div {
    match sel.and_then(|i| tiles.get(i)) {
        Some(k) => div()
            .bg(c(SEG))
            .border_1()
            .border_color(c(LINE))
            .rounded(rd(12.))
            .py(px(14.))
            .px(px(16.))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(4.))
                    .child(text(format!("{}.", k.k), 14., INK).font_weight(FontWeight::SEMIBOLD))
                    .child(text(k.def.clone(), 14., INK2).line_height(ts(22.))),
            )
            .child(mono_text(k.formula.clone(), 13.5, INK).mt(px(6.))),
        None => text(hint, 13.5, MUTE),
    }
}

/// A table cell: fixed `w` (or flexible), right-aligned for numbers.
fn td(t: impl Into<SharedString>, w: Option<f32>, num: bool, color: u32, monospace: bool) -> Div {
    let d = if num {
        text(t, 13., color).font_features(tnum())
    } else if monospace {
        mono_text(t, 13., color)
    } else {
        text(t, 13., color)
    };
    let d = d.px(px(12.));
    let d = match w {
        Some(w) => d.w(px(w)).flex_none(),
        None => d.flex_1().min_w_0(),
    };
    if num {
        d.flex().justify_end().whitespace_nowrap().overflow_hidden()
    } else if monospace {
        // Names like "api-server" stay on one line, as in the prototype.
        d.whitespace_nowrap().overflow_hidden().text_ellipsis()
    } else {
        d
    }
}

fn th_cell(t: &'static str, w: Option<f32>, num: bool) -> Div {
    let d = text(t, 13., MUTE)
        .font_weight(FontWeight::MEDIUM)
        .px(px(12.))
        .pb(px(6.))
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis();
    let d = if num { d.flex().justify_end() } else { d };
    match w {
        Some(w) => d.w(px(w)).flex_none(),
        None => d.flex_1().min_w_0(),
    }
}

/// A table row. Its first cell has no left padding and its last no right
/// padding, so the table keeps to the page's edges.
fn tr() -> Div {
    div().flex().py(px(6.)).border_t_1().border_color(c(LINE))
}

/// A budget row: name, spent / cap, bar and percent line.
fn budget(name: Div, spent: f64, cap: f64, note_hi: &str) -> Div {
    let p = if cap > 0. {
        (spent / cap * 100.).round() as i64
    } else {
        0
    };
    let col = if p >= 95 {
        RED
    } else if p >= 80 {
        AMB
    } else {
        SAGE
    };
    let note = if p >= 95 {
        " · pauses at 100%"
    } else if p >= 80 {
        note_hi
    } else {
        ""
    };
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .gap(px(8.))
                .child(name.flex_1().min_w_0())
                .child(
                    mono_text(format!("{} / {}", money(spent), money(cap)), 14., INK2).flex_none(),
                ),
        )
        .child(
            div()
                .mt(px(8.))
                .h(px(8.))
                .rounded(rd(4.))
                .bg(c(HI))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .rounded(rd(4.))
                        .w(gpui::relative((p.clamp(0, 100) as f32) / 100.))
                        .bg(c(col)),
                ),
        )
        .child(text(format!("{p}%{note}"), 13., if p >= 80 { col } else { MUTE }).mt(px(4.)))
}

/// "$1,950" for whole dollars, "$1.25" otherwise.
fn money(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 && v >= 0. {
        let n = v.round() as u64;
        let s = n.to_string();
        let mut out = String::from("$");
        for (i, ch) in s.chars().enumerate() {
            if i > 0 && (s.len() - i).is_multiple_of(3) {
                out.push(',');
            }
            out.push(ch);
        }
        out
    } else {
        usd(v)
    }
}

/// `.meter`: 6px track with a fill.
fn meter(pct: f32) -> Div {
    div()
        .mt(px(6.))
        .h(px(6.))
        .rounded(rd(3.))
        .bg(c(0x1F1F1F))
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .rounded(rd(3.))
                .w(gpui::relative(pct / 100.))
                .bg(c(if pct > 80. { RED } else { INK2 })),
        )
}

// ------------------------------------------------------------------- demo

fn demo_tiles() -> Vec<Kp> {
    let k = |k: &str, v: &str, s: &str, def: &str, f: &str| Kp {
        k: k.into(),
        v: v.into(),
        s: s.into(),
        s_hi: None,
        def: def.into(),
        formula: f.into(),
    };
    let mut t = vec![
        k(
            "Cost per accepted change",
            "$25.49",
            "142 accepted changes",
            "Spend on work you accepted, divided by the number of accepted changes.",
            "$3,620 accepted spend ÷ 142 accepted changes = $25.49",
        ),
        k(
            "Spend on abandoned work",
            "$1,192",
            "25% of all spend",
            "Sessions you stopped, attempts that lost a fork or swarm, and changes you sent back and never accepted.",
            "$4,812 total − $3,620 accepted = $1,192",
        ),
        k(
            "Human review time",
            "31 h",
            "13 min per change",
            "Time from opening a review to deciding, measured in Review. Not estimated.",
            "1,860 minutes ÷ 142 changes = 13.1 min",
        ),
        k(
            "Forecast for December",
            "$6,240",
            "cap $6,000 ·",
            "Spend so far plus the average of the last 7 days for the rest of the month.",
            "$4,812 + 12 days × $119 = $6,240",
        ),
    ];
    t[3].s_hi = Some("over by $240".into());
    t
}

/// Repository table columns.
const UW: [f32; 5] = [112., 80., 89., 97., 178.];

fn demo_main(v: &MainView, cx: &mut Context<MainView>) -> impl IntoElement {
    let tiles = demo_tiles();
    let sel = v.pages.usage.kp_sel;
    let rows = [
        (
            "api-server",
            "Claude Opus",
            "$1,640",
            "$310",
            "$21.30",
            "12",
        ),
        ("web", "Claude Sonnet", "$1,120", "$420", "$24.90", "31"),
        ("web", "Codex", "$480", "$160", "$30.00", "9"),
        ("ml-evals", "Codex", "$380", "$302", "$47.50", "22"),
    ];
    let mut table = div().flex().flex_col().child(
        div()
            .flex()
            .child(th_cell("Repository", Some(UW[0]), false).pl_0())
            .child(th_cell("Model", Some(UW[1]), false))
            .child(th_cell("Accepted", Some(UW[2]), true))
            .child(th_cell("Abandoned", Some(UW[3]), true))
            .child(th_cell("Per accepted change", Some(UW[4]), true))
            // The prototype's table is wider than the card: this header is
            // clipped at the card's right edge, so it starts on the left.
            .child(
                th_cell("Failed or repeated attempts", None, false)
                    .pr_0()
                    .font_family(mellifer_ui::mono())
                    .text_size(ts(13.5)),
            ),
    );
    for (repo, model, acc, ab, per, failed) in rows {
        table = table.child(
            tr().child(td(repo, Some(UW[0]), false, INK2, true).pl_0())
                .child(td(model, Some(UW[1]), false, INK2, false))
                .child(td(acc, Some(UW[2]), true, INK2, true))
                .child(td(ab, Some(UW[3]), true, INK2, true))
                .child(td(per, Some(UW[4]), true, INK2, true))
                .child(td(failed, None, true, INK2, true).pr_0()),
        );
    }
    table = table.child(
        tr().child(
            text("Total", 13., INK)
                .font_weight(FontWeight::MEDIUM)
                .w(px(UW[0] + UW[1]))
                .flex_none(),
        )
        .child(td("$3,620", Some(UW[2]), true, INK, true))
        .child(td("$1,192", Some(UW[3]), true, INK, true))
        .child(td("$25.49", Some(UW[4]), true, INK, true))
        .child(td("74", None, true, INK, true).pr_0()),
    );
    rank("usage-rank")
        .child(kp_tiles(&tiles, sel, cx))
        .child(def_or_hint(
            &tiles,
            sel,
            "Click any number to see how it's calculated. Total spend this month: $4,812.".into(),
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .child(lab("By repository and model").mb(px(10.)))
                .child(table),
        )
}

fn demo_aside(v: &MainView, cx: &mut Context<MainView>) -> impl IntoElement {
    // (name, account, 5-hour %, week %, resets in)
    let accs = [
        ("Claude Max", "alek@acme.dev", 62., 41., "1 h 12 min"),
        ("Claude Max", "alek-work", 8., 22., "3 h 40 min"),
        (
            "ChatGPT Pro (Codex)",
            "alek@acme.dev",
            18.,
            9.,
            "4 h 05 min",
        ),
    ];
    let in_use = v.pages.usage.acc;
    let mut blk = div().flex().flex_col().child(
        div()
            .flex()
            .child(lab("Agent accounts"))
            .child(text("limits reset on a timer", 13., DIM).ml_auto()),
    );
    for (ix, (name, who, h5, wk, resets)) in accs.iter().enumerate() {
        let who: &'static str = who;
        let head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(text(*name, 14., INK).font_weight(FontWeight::SEMIBOLD))
            .map(|d| {
                if ix == in_use {
                    d.child(pill_tone("In use", Tone::Sage))
                } else {
                    d.child(
                        div()
                            .id(("usage-acc", ix))
                            .ml_auto()
                            .cursor_pointer()
                            .child(button_sm(BtnKind::Default).child("Switch"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.pages.usage.acc = ix;
                                crate::toast::push(
                                    this,
                                    format!("Switched to {who}. Running agents keep going."),
                                );
                                cx.notify();
                            })),
                    )
                }
            });
        blk = blk.child(
            div()
                .py(px(12.))
                .when(ix + 1 < accs.len(), |d| {
                    d.border_b_1().border_color(c(LINE))
                })
                .flex()
                .flex_col()
                .child(head)
                .child(mono_text(who, 12., MUTE))
                .child(
                    div()
                        .flex()
                        .mt(px(8.))
                        .child(text("5-hour window", 12.5, MUTE))
                        .child(
                            text(format!("{h5:.0}% · resets in {resets}"), 12.5, MUTE).ml_auto(),
                        ),
                )
                .child(meter(*h5))
                .child(
                    div()
                        .flex()
                        .mt(px(6.))
                        .child(text("This week", 12.5, MUTE))
                        .child(text(format!("{wk:.0}%"), 12.5, MUTE).ml_auto()),
                )
                .child(meter(*wk)),
        );
    }
    blk = blk
        .child(
            text("When a limit is hit", 13., MUTE)
                .font_weight(FontWeight::MEDIUM)
                .mt(px(12.)),
        )
        .child(div().mt(px(8.)).child(super::dropdown(
            "usage-limit",
            &ON_LIMIT,
            v.pages.usage.on_limit,
            (276., 36.),
            v,
            cx,
            std::rc::Rc::new(|this: &mut MainView, i| this.pages.usage.on_limit = i),
        )));

    let mut aside = ctx("usage-ctx", 320.).child(blk).child(lab("Budgets"));
    for (n, a, cap) in [
        ("api-server", 1950., 2500.),
        ("web", 2180., 2400.),
        ("ml-evals", 682., 700.),
        ("infra", 0., 400.),
    ] {
        aside = aside.child(budget(mono_text(n, 14., INK), a, cap, " · alert sent"));
    }
    aside.child(text(
        "An agent that hits its project cap pauses. Nothing is lost, and you can raise the cap from the Inbox.",
        13.5,
        MUTE,
    ))
}

// ------------------------------------------------------------------- live

/// One crew's line in the "By crew" table.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CrewUsage {
    pub crew: String,
    pub model: String,
    /// Cost of done goals.
    pub accepted: f64,
    /// Cost of failed goals plus failed or stopped runs of other goals.
    pub abandoned: f64,
    /// Done goals.
    pub done: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OpenBudget {
    pub goal: Id,
    pub crew: String,
    pub label: String,
    pub spent: f64,
    pub budget: f64,
}

/// What one agent did in the runs the status covers.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AgentUse {
    pub agent: Agent,
    pub runs: usize,
    pub running: usize,
    pub cost: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LiveUsage {
    pub today: f64,
    /// All spend the status covers (open goals and goals finished in the last day).
    pub total: f64,
    pub crews: Vec<CrewUsage>,
    pub budgets: Vec<OpenBudget>,
    /// Agents with at least one run, claude first.
    pub agents: Vec<AgentUse>,
}

impl LiveUsage {
    fn accepted(&self) -> f64 {
        self.crews.iter().map(|c| c.accepted).sum()
    }
    fn abandoned(&self) -> f64 {
        self.crews.iter().map(|c| c.abandoned).sum()
    }
    fn done(&self) -> usize {
        self.crews.iter().map(|c| c.done).sum()
    }
}

pub(crate) fn live_usage(s: &StatusResult) -> LiveUsage {
    let mut crews = Vec::new();
    let mut budgets = Vec::new();
    let mut total = 0.;
    for cv in &s.crews {
        let mut cu = CrewUsage {
            crew: cv.crew.name.clone(),
            model: cv.crew.model.clone().unwrap_or_else(|| "default".into()),
            accepted: 0.,
            abandoned: 0.,
            done: 0,
        };
        for g in &cv.goals {
            let run_cost: f64 = g.runs.iter().map(|r| r.cost_usd).sum();
            let spent = g.goal.spent_usd.max(run_cost);
            total += spent;
            match g.goal.status {
                GoalStatus::Done => {
                    cu.accepted += spent;
                    cu.done += 1;
                }
                GoalStatus::Failed => cu.abandoned += spent,
                _ => {
                    cu.abandoned += g
                        .runs
                        .iter()
                        .filter(|r| matches!(r.status, RunStatus::Failed | RunStatus::Stopped))
                        .map(|r| r.cost_usd)
                        .sum::<f64>();
                }
            }
            if g.goal.status.is_open() {
                budgets.push(OpenBudget {
                    goal: g.goal.id,
                    crew: cv.crew.name.clone(),
                    label: format!("#{} {}", g.goal.id, g.goal.text),
                    spent,
                    budget: g.goal.budget_usd,
                });
            }
        }
        crews.push(cu);
    }
    let agents = [Agent::Claude, Agent::Codex]
        .into_iter()
        .filter_map(|agent| {
            let mut a = AgentUse {
                agent,
                runs: 0,
                running: 0,
                cost: 0.,
            };
            for r in s
                .crews
                .iter()
                .flat_map(|cv| &cv.goals)
                .flat_map(|g| &g.runs)
                .filter(|r| r.agent == agent)
            {
                a.runs += 1;
                a.running += usize::from(r.status == RunStatus::Running);
                a.cost += r.cost_usd;
            }
            (a.runs > 0).then_some(a)
        })
        .collect();
    LiveUsage {
        today: s.today_usd,
        total,
        crews,
        budgets,
        agents,
    }
}

/// One CSV field, quoted when it needs to be.
fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Every run in `status`, one line each.
fn usage_csv(s: &StatusResult) -> String {
    let time = |t: Option<i64>| {
        t.and_then(|t| jiff::Timestamp::from_second(t).ok())
            .map(|t| t.to_string())
            .unwrap_or_default()
    };
    let mut out = String::from(
        "crew,goal_id,goal,goal_status,goal_budget_usd,run_id,run,agent,run_status,cost_usd,started,finished\n",
    );
    for cv in &s.crews {
        for g in &cv.goals {
            for r in &g.runs {
                let row = [
                    cv.crew.name.clone(),
                    g.goal.id.to_string(),
                    g.goal.text.clone(),
                    g.goal.status.to_string(),
                    format!("{:.2}", g.goal.budget_usd),
                    r.id.to_string(),
                    r.title.clone(),
                    r.agent.to_string(),
                    r.status.to_string(),
                    format!("{:.4}", r.cost_usd),
                    time(r.started_at),
                    time(r.finished_at),
                ];
                out.push_str(&row.map(|f| csv_field(&f)).join(","));
                out.push('\n');
            }
        }
    }
    out
}

/// "Export CSV": ask where to save, write the file, say how it went.
fn export_csv(v: &mut MainView, cx: &mut Context<MainView>) {
    let Some(csv) = v.model.live.as_ref().map(|s| usage_csv(s)) else {
        return;
    };
    let dir = mellifer_sys::user_home().unwrap_or_default();
    let name = format!(
        "mellifer-usage-{}.csv",
        jiff::Zoned::now().strftime("%Y-%m-%d")
    );
    let picked = cx.prompt_for_new_path(&dir, Some(&name));
    cx.spawn(async move |this, cx| {
        let msg = match picked.await {
            Ok(Ok(Some(path))) => match std::fs::write(&path, csv) {
                Ok(()) => Ok(format!("Saved {}", mellifer_sys::tilde(&path))),
                Err(e) => Err(format!("Couldn't save {}: {e}", mellifer_sys::tilde(&path))),
            },
            Ok(Err(e)) => Err(format!("Couldn't open the save dialog: {e}")),
            // Cancelled.
            Ok(Ok(None)) | Err(_) => return,
        };
        let _ = this.update(cx, |this, cx| {
            match msg {
                Ok(m) => crate::toast::push(this, m),
                Err(m) => crate::toast::error(this, m),
            }
            cx.notify();
        });
    })
    .detach();
}

fn budget_tag(goal: Id) -> String {
    format!("usage.budget:{goal}")
}

/// Open the box that changes goal `goal`'s budget, or close it.
fn edit_budget(
    v: &mut MainView,
    goal: Id,
    now: f64,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    if v.pages.usage.edit.as_ref().is_some_and(|e| e.goal == goal) {
        stop_edit(v, window, cx);
        return;
    }
    v.backend.clear_reply(&budget_tag(goal));
    v.model.replies.remove(&budget_tag(goal));
    let input = cx.new(|cx| InputState::new(window, cx).default_value(format!("{now:.2}")));
    cx.subscribe_in(
        &input,
        window,
        |this, state, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } => save_budget(this, window, cx),
            InputEvent::Focus => {
                this.inputs.focused = Some(state.entity_id());
                cx.notify();
            }
            InputEvent::Blur => {
                if this.inputs.focused == Some(state.entity_id()) {
                    this.inputs.focused = None;
                }
                cx.notify();
            }
            _ => {}
        },
    )
    .detach();
    input.update(cx, |s, cx| s.focus(window, cx));
    v.pages.usage.edit = Some(BudgetEdit {
        goal,
        input,
        err: None,
    });
    cx.notify();
}

fn stop_edit(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    v.pages.usage.edit = None;
    // Gives keyboard focus back to the window.
    v.close_overlay(window, cx);
}

fn save_budget(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(e) = v.pages.usage.edit.as_mut() else {
        return;
    };
    let typed = e.input.read(cx).value().to_string();
    let usd = match crate::forms::parse_budget(&typed) {
        Ok(Some(usd)) => usd,
        Ok(None) => {
            e.err = Some("Type a budget in dollars, like 10.".into());
            cx.notify();
            return;
        }
        Err(why) => {
            e.err = Some(why);
            cx.notify();
            return;
        }
    };
    let goal = e.goal;
    let t = budget_tag(goal);
    v.model.replies.insert(t.clone(), Reply::Pending);
    v.backend.send(Command::Rpc {
        tag: t,
        method: method::GOAL_BUDGET.into(),
        params: serde_json::to_value(GoalBudgetParams { goal_id: goal, usd }).unwrap_or_default(),
    });
    stop_edit(v, window, cx);
}

fn per_change(spent: f64, n: usize) -> String {
    if n == 0 {
        "—".into()
    } else {
        usd(spent / n as f64)
    }
}

fn live_tiles(u: &LiveUsage) -> Vec<Kp> {
    let acc = u.accepted();
    let ab = u.abandoned();
    let done = u.done();
    let share = if u.total > 0. {
        format!("{:.0}% of spend shown here", ab / u.total * 100.)
    } else {
        "nothing spent yet".into()
    };
    vec![
        Kp {
            k: "Spent today".into(),
            v: usd(u.today),
            s: "crews and chats, from midnight".into(),
            s_hi: None,
            def: "What every run and chat cost today, as claude reports it. Codex reports tokens, not dollars, so it counts as $0.".into(),
            formula: format!("sum of run and chat costs since midnight = {}", usd(u.today)),
        },
        Kp {
            k: "Spend on abandoned work".into(),
            v: usd(ab),
            s: share,
            s_hi: None,
            def: "Goals that failed, plus runs that failed or were stopped in goals that are still going.".into(),
            formula: format!("{} on failed goals and failed or stopped runs", usd(ab)),
        },
        Kp {
            k: "Accepted changes".into(),
            v: done.to_string(),
            s: "goals done".into(),
            s_hi: None,
            def: "Goals the crew finished: tasks merged and the proof command passed.".into(),
            formula: format!("{done} done goals"),
        },
        Kp {
            k: "Cost per accepted change".into(),
            v: per_change(acc, done),
            s: format!("{} on done goals", usd(acc)),
            s_hi: None,
            def: "Spend on goals that finished, divided by how many finished.".into(),
            formula: if done == 0 {
                "no done goals yet".into()
            } else {
                format!("{} ÷ {} done goals = {}", usd(acc), done, per_change(acc, done))
            },
        },
    ]
}

/// What one chat has cost since it was started.
#[derive(Debug, Clone, PartialEq)]
struct ChatCost {
    /// Selection key.
    key: String,
    title: String,
    project: String,
    agent: SessionKind,
    usd: f64,
}

impl ChatCost {
    fn cost(&self) -> String {
        match self.agent {
            // Codex counts tokens and never says what they cost.
            SessionKind::Codex => "not reported".into(),
            _ => usd(self.usd),
        }
    }
}

/// Every chat, the most expensive first.
fn chat_costs(projects: &[ProjectView]) -> Vec<ChatCost> {
    let mut out: Vec<ChatCost> = projects
        .iter()
        .flat_map(|p| p.sessions.iter().map(move |s| (p, s)))
        .filter(|(_, s)| s.kind.is_chat())
        .map(|(p, s)| ChatCost {
            key: crate::projects::session_key(s.id, s.kind),
            title: s.title.clone(),
            project: p.project.name.clone(),
            agent: s.kind,
            usd: s.cost_usd,
        })
        .collect();
    out.sort_by(|a, b| b.usd.total_cmp(&a.usd));
    out
}

/// Usage without crews: today's total and what each chat has cost.
fn chats_main(today: f64, chats: &[ChatCost], cx: &mut Context<MainView>) -> AnyElement {
    if chats.is_empty() && !any_value([usd(today).as_str()]) {
        return empty("Nothing spent yet", "What each chat costs shows up here.")
            .into_any_element();
    }
    let mut table = div().flex().flex_col().child(
        div()
            .flex()
            .child(th_cell("Chat", None, false).pl_0())
            .child(th_cell("Project", Some(CW[0]), false))
            .child(th_cell("Agent", Some(CW[1]), false))
            .child(th_cell("Cost", Some(CW[2]), true).pr_0()),
    );
    for (ix, ch) in chats.iter().enumerate() {
        let key = ch.key.clone();
        let reported = ch.agent != SessionKind::Codex;
        table = table.child(
            tr().id(("usage-chat", ix))
                .relative()
                .group("tr")
                .cursor_pointer()
                .child(super::row_fill())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.go(Page::Session, cx);
                    this.select(key.clone(), cx);
                }))
                .child(one_line(td(ch.title.clone(), None, false, INK2, false)).pl_0())
                .child(one_line(td(
                    ch.project.clone(),
                    Some(CW[0]),
                    false,
                    MUTE,
                    false,
                )))
                .child(
                    div()
                        .w(px(CW[1]))
                        .flex_none()
                        .px(px(12.))
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(crate::view::agent_logo(
                            match ch.agent {
                                SessionKind::Codex => mellifer_core::Agent::Codex,
                                _ => mellifer_core::Agent::Claude,
                            },
                            13.,
                        ))
                        .child(text(crate::projects::agent_label(ch.agent), 13., MUTE)),
                )
                .child(
                    td(
                        ch.cost(),
                        Some(CW[2]),
                        true,
                        if reported { INK2 } else { DIM },
                        false,
                    )
                    .pr_0(),
                ),
        );
    }
    rank("usage-rank")
        .child(
            div()
                .flex()
                .flex_col()
                .child(
                    text(usd(today), 28., INK)
                        .font_weight(FontWeight::SEMIBOLD)
                        .font_features(tnum()),
                )
                .child(text("Today", 13., MUTE)),
        )
        .when(!chats.is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .max_w(px(860.))
                    .child(lab("All time").mb(px(10.)))
                    .child(table),
            )
        })
        .into_any_element()
}

/// Project, agent and cost columns of the chats.
const CW: [f32; 3] = [160., 100., 130.];

fn one_line(d: Div) -> Div {
    d.whitespace_nowrap().overflow_hidden().text_ellipsis()
}

/// "By crew" columns.
const LW: [f32; 2] = [150., 130.];

fn live_main(u: &LiveUsage, v: &MainView, cx: &mut Context<MainView>) -> impl IntoElement {
    let tiles = live_tiles(u);
    let sel = v.pages.usage.kp_sel;
    let mut body = rank("usage-rank");
    if any_value(tiles.iter().map(|t| t.v.as_str())) {
        body = body.child(kp_tiles(&tiles, sel, cx)).child(def_or_hint(
            &tiles,
            sel,
            format!(
                "Click any number to see how it's calculated. Counts open goals and goals finished in the last day: {} in all.",
                usd(u.total)
            ),
        ));
    }
    let mut table = div().flex().flex_col().child(
        div()
            .flex()
            .child(th_cell("Crew", Some(LW[0]), false).pl_0())
            .child(th_cell("Model", Some(LW[1]), false))
            .child(th_cell("Accepted", None, true))
            .child(th_cell("Abandoned", None, true))
            .child(th_cell("Per change", None, true).pr_0()),
    );
    for (ix, cu) in u.crews.iter().enumerate() {
        let crew = cu.crew.clone();
        table = table.child(
            tr().id(("usage-crew", ix))
                .relative()
                .group("tr")
                .cursor_pointer()
                .child(super::row_fill())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    super::boxes::open_crew(this, &crew, cx);
                }))
                .child(td(cu.crew.clone(), Some(LW[0]), false, INK2, true).pl_0())
                .child(td(cu.model.clone(), Some(LW[1]), false, INK2, false))
                .child(td(usd(cu.accepted), None, true, INK2, true))
                .child(td(usd(cu.abandoned), None, true, INK2, true))
                .child(td(per_change(cu.accepted, cu.done), None, true, INK2, true).pr_0()),
        );
    }
    table = table.child(
        tr().child(
            text("Total", 13., INK)
                .font_weight(FontWeight::MEDIUM)
                .w(px(LW[0] + LW[1]))
                .flex_none(),
        )
        .child(td(usd(u.accepted()), None, true, INK, true))
        .child(td(usd(u.abandoned()), None, true, INK, true))
        .child(td(per_change(u.accepted(), u.done()), None, true, INK, true).pr_0()),
    );
    body = body.child(
        div()
            .flex()
            .flex_col()
            .child(lab("By crew and model").mb(px(10.)))
            .child(table),
    );
    body
}

fn live_aside(u: &LiveUsage, v: &MainView, cx: &mut Context<MainView>) -> impl IntoElement {
    let mut blk = div().flex().flex_col().child(lab("Agents"));
    if u.agents.is_empty() {
        blk = blk.child(text("No runs yet.", 13.5, MUTE).mt(px(8.)));
    }
    for a in &u.agents {
        let runs = format!("{} run{}", a.runs, if a.runs == 1 { "" } else { "s" });
        let (name, line) = match a.agent {
            Agent::Claude => ("Claude", format!("{runs} · {}", usd(a.cost))),
            Agent::Codex => ("Codex", format!("{runs} · reports tokens, not dollars")),
        };
        blk = blk.child(
            div()
                .py(px(12.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(text(name, 14., INK).font_weight(FontWeight::SEMIBOLD))
                        .when(a.running > 0, |d| {
                            d.child(pill_tone(format!("{} running", a.running), Tone::Sage))
                        }),
                )
                .child(text(line, 12.5, MUTE)),
        );
    }
    blk = blk.child(
        text(
            "Crews use your own claude and codex sign-ins. Plan limits are shown inside those apps; Mellifer never reads your login.",
            12.5,
            MUTE,
        )
        .mt(px(8.)),
    );
    let mut aside = ctx("usage-ctx", 320.).child(blk).child(lab("Budgets"));
    if u.budgets.is_empty() {
        aside = aside.child(text("No open goals.", 13.5, MUTE));
        return aside.child(
            div().flex().child(
                button(BtnKind::Default)
                    .id("usage-new-goal")
                    .cursor_pointer()
                    .child("New goal")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        crate::forms::new_goal(this, window, cx);
                    })),
            ),
        );
    }
    for b in &u.budgets {
        aside = aside.child(live_budget(b, v, cx));
    }
    aside.child(text(
        "A goal that reaches its budget pauses. Nothing is lost: raise the budget here and it carries on.",
        13.5,
        MUTE,
    ))
}

/// An open goal's budget: click it to open the goal, or change the budget.
fn live_budget(b: &OpenBudget, v: &MainView, cx: &mut Context<MainView>) -> Div {
    let (goal, cap) = (b.goal, b.budget);
    let crew = b.crew.clone();
    let reply = v.model.replies.get(&budget_tag(goal));
    let saving = matches!(reply, Some(Reply::Pending));
    let edit = v.pages.usage.edit.as_ref().filter(|e| e.goal == goal);
    let mut d = div().flex().flex_col().gap(px(6.)).child(
        div()
            .id(("usage-goal", goal as usize))
            .cursor_pointer()
            .hover(|d| d.opacity(0.8))
            .child(budget(
                text(b.label.clone(), 14., INK)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
                b.spent,
                cap,
                " · warned in the crew chat",
            ))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.go(Page::Goal, cx);
                this.select(format!("crew:{crew}"), cx);
            })),
    );
    if let Some(e) = edit {
        d = d
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                        if ev.keystroke.key == "escape" {
                            stop_edit(this, window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(text("$", 14., MUTE))
                    .child(text_box(v, &e.input).h(px(30.)).flex_1().min_w_0())
                    .child(
                        button_sm(BtnKind::Primary)
                            .id("usage-budget-save")
                            .cursor_pointer()
                            .child("Save")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                save_budget(this, window, cx);
                            })),
                    )
                    .child(
                        button_sm(BtnKind::Ghost)
                            .id("usage-budget-cancel")
                            .cursor_pointer()
                            .child("Cancel")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                stop_edit(this, window, cx);
                            })),
                    ),
            )
            .when_some(e.err.clone(), |d, e| d.child(text(e, 13., RED)));
    } else {
        d = d.child(
            div().flex().child(
                button_sm(BtnKind::Default)
                    .id(("usage-budget", goal as usize))
                    .child(if saving { "Saving…" } else { "Change budget" })
                    .when(!saving, |d| {
                        d.cursor_pointer().on_click(cx.listener(
                            move |this, _: &ClickEvent, window, cx| {
                                edit_budget(this, goal, cap, window, cx);
                            },
                        ))
                    }),
            ),
        );
    }
    if let Some(Reply::Err(e)) = reply {
        d = d.child(text(e.clone(), 13., RED));
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::{Crew, Goal, Run, RunKind};
    use mellifer_protocol::{CrewView, GoalView};

    fn run(status: RunStatus, cost: f64) -> Run {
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
            created_at: 0,
            started_at: None,
            finished_at: None,
        }
    }

    fn goal(id: i64, status: GoalStatus, budget: f64, runs: Vec<Run>) -> GoalView {
        GoalView {
            goal: Goal {
                id,
                crew_id: 1,
                text: format!("goal {id}"),
                done_when: None,
                budget_usd: budget,
                spent_usd: runs.iter().map(|r| r.cost_usd).sum(),
                status,
                plan_summary: None,
                branch: None,
                pr_url: None,
                note: None,
                created_at: 0,
                updated_at: 0,
            },
            runs,
        }
    }

    #[test]
    fn maps_goals_to_accepted_and_abandoned() {
        let s = StatusResult {
            version: "0.1.0".into(),
            pid: 1,
            hostname: "mac".into(),
            crews: vec![CrewView {
                crew: Crew {
                    id: 1,
                    name: "stats".into(),
                    repo: "/r".into(),
                    test_cmd: None,
                    checkin_minutes: 240,
                    max_parallel: 2,
                    default_budget_usd: 5.,
                    model: None,
                    created_at: 0,
                },
                goals: vec![
                    goal(
                        1,
                        GoalStatus::Done,
                        5.,
                        vec![
                            run(RunStatus::Succeeded, 0.25),
                            run(RunStatus::Failed, 0.25),
                        ],
                    ),
                    goal(2, GoalStatus::Failed, 5., vec![run(RunStatus::Failed, 0.5)]),
                    goal(
                        3,
                        GoalStatus::Running,
                        2.,
                        vec![run(RunStatus::Stopped, 0.1), run(RunStatus::Running, 0.4)],
                    ),
                ],
            }],
            running: 1,
            queued: 0,
            needs_you: 0,
            today_usd: 1.5,
            keeping_awake: false,
        };
        let u = live_usage(&s);
        let c = &u.crews[0];
        assert_eq!(c.model, "default");
        assert_eq!(c.done, 1);
        assert!((c.accepted - 0.5).abs() < 1e-9);
        // Failed goal 0.5 + stopped run of the open goal 0.1.
        assert!((c.abandoned - 0.6).abs() < 1e-9);
        assert!((u.total - 1.5).abs() < 1e-9);
        assert_eq!(
            u.budgets,
            vec![OpenBudget {
                goal: 3,
                crew: "stats".into(),
                label: "#3 goal 3".into(),
                spent: 0.5,
                budget: 2.
            }]
        );
        assert_eq!(per_change(c.accepted, c.done), "$0.50");
        assert_eq!(per_change(0., 0), "—");
        assert_eq!(u.agents.len(), 1);
        let a = &u.agents[0];
        assert_eq!((a.agent, a.runs, a.running), (Agent::Claude, 5, 1));
        assert!((a.cost - 1.5).abs() < 1e-9);

        let csv = usage_csv(&s);
        assert_eq!(csv.lines().count(), 6);
        assert_eq!(
            csv.lines().nth(1),
            Some("stats,1,goal 1,done,5.00,1,t,claude,succeeded,0.2500,,")
        );
    }

    #[test]
    fn chats_are_listed_by_cost() {
        let s = |id: i64, kind: &str, cost: f64| {
            serde_json::json!({"id": id, "project_id": 1, "kind": kind, "title": format!("c{id}"),
                "state": "idle", "cost_usd": cost, "created_at": 0, "updated_at": 0})
        };
        let p: ProjectView = serde_json::from_value(serde_json::json!({
            "id": 1, "name": "shop", "path": "/shop",
            "sessions": [s(1, "claude", 0.1), s(2, "terminal", 0.), s(3, "codex", 0.), s(4, "claude", 0.46)],
        }))
        .unwrap();
        let got: Vec<_> = chat_costs(&[p])
            .iter()
            .map(|c| (c.key.clone(), c.cost()))
            .collect();
        let want = [
            ("chat:4", "$0.46"),
            ("chat:1", "$0.10"),
            ("chat:3", "not reported"),
        ];
        assert_eq!(got, want.map(|(k, c)| (k.to_string(), c.to_string())));
    }

    #[test]
    fn csv_fields_are_quoted_when_needed() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("a, b"), "\"a, b\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("two\nlines"), "\"two\nlines\"");
    }

    #[test]
    fn money_groups_thousands() {
        assert_eq!(money(1950.), "$1,950");
        assert_eq!(money(0.), "$0");
        assert_eq!(money(0.5), "$0.50");
        assert_eq!(money(682.), "$682");
    }
}
