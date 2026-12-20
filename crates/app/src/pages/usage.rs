//! The usage page. Reference: docs/screenshots/prototype-usage.png.
//!
//! Demo: the prototype's `KP` tiles, repository table, agent accounts
//! (`ACC`) and budgets. Live: numbers from the runs and goals in `status`;
//! agent accounts show only that Mellifer uses the user's own `claude`
//! sign-in, never limits it can't see.

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
    px,
};
use mellifer_core::{GoalStatus, RunStatus};
use mellifer_protocol::StatusResult;
use mellifer_ui::{BtnKind, Tone, button_sm, c, color::*, mono_text, pill_tone, text};

use super::{ctx, empty, lab, rank, sbody, top, usd};
use crate::view::MainView;

#[derive(Default)]
pub struct State {
    /// The KPI tile whose definition is open.
    kp_sel: Option<usize>,
    /// Demo: which agent account is in use.
    acc: usize,
    /// Demo: "When a limit is hit", an index into `ON_LIMIT`.
    on_limit: usize,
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
    let right = button_sm(BtnKind::Default).child("Export CSV");
    if v.model.demo {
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
            .child(top("Usage & budgets", None, right))
            .child(empty(
                "Waiting for melliferd",
                v.model
                    .offline
                    .clone()
                    .unwrap_or_else(|| "The daemon hasn't answered yet.".into()),
            ))
            .into_any_element();
    };
    let u = live_usage(s);
    page()
        .child(top(
            "Usage & budgets",
            Some(format!("{} · {}", s.hostname, month_range()).into()),
            right,
        ))
        .child(sbody().child(live_main(&u, v, cx)).child(live_aside(&u)))
        .into_any_element()
}

fn page() -> Div {
    div().flex_1().min_h_0().flex().flex_col()
}

/// "December 1 to 20" for this month so far.
fn month_range() -> String {
    let z = jiff::Zoned::now();
    format!("{} 1 to {}", z.strftime("%B"), z.day())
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
                .rounded(px(14.))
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
            .rounded(px(12.))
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
                    .child(text(k.def.clone(), 14., INK2).line_height(px(22.))),
            )
            .child(mono_text(k.formula.clone(), 13.5, INK).mt(px(6.))),
        None => text(hint, 13.5, MUTE),
    }
}

/// A table cell: fixed `w` (or flexible), right-aligned mono for numbers.
fn td(t: impl Into<SharedString>, w: Option<f32>, num: bool, color: u32, monospace: bool) -> Div {
    let d = if monospace || num {
        mono_text(t, if num { 13.5 } else { 14. }, color)
    } else {
        text(t, 14., color)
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
        .pb(px(10.))
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis();
    let d = if num {
        d.font_family(mellifer_ui::mono())
            .text_size(px(13.5))
            .flex()
            .justify_end()
    } else {
        d
    };
    match w {
        Some(w) => d.w(px(w)).flex_none(),
        None => d.flex_1().min_w_0(),
    }
}

fn tr() -> Div {
    div().flex().py(px(12.)).border_t_1().border_color(c(LINE))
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
                .rounded(px(4.))
                .bg(c(HI))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .rounded(px(4.))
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
        .rounded(px(3.))
        .bg(c(0x2A2A27))
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .rounded(px(3.))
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
            .child(th_cell("Repository", Some(UW[0]), false))
            .child(th_cell("Model", Some(UW[1]), false))
            .child(th_cell("Accepted", Some(UW[2]), true))
            .child(th_cell("Abandoned", Some(UW[3]), true))
            .child(th_cell("Per accepted change", Some(UW[4]), true))
            // The prototype's table is wider than the card: this header is
            // clipped at the card's right edge, so it starts on the left.
            .child(
                th_cell("Failed or repeated attempts", None, false)
                    .font_family(mellifer_ui::mono())
                    .text_size(px(13.5)),
            ),
    );
    for (repo, model, acc, ab, per, failed) in rows {
        table = table.child(
            tr().child(td(repo, Some(UW[0]), false, INK2, true))
                .child(td(model, Some(UW[1]), false, INK2, false))
                .child(td(acc, Some(UW[2]), true, INK2, true))
                .child(td(ab, Some(UW[3]), true, INK2, true))
                .child(td(per, Some(UW[4]), true, INK2, true))
                .child(td(failed, None, true, INK2, true)),
        );
    }
    table = table.child(
        tr().child(
            text("Total", 14., INK)
                .font_weight(FontWeight::MEDIUM)
                .px(px(12.))
                .w(px(UW[0] + UW[1]))
                .flex_none(),
        )
        .child(td("$3,620", Some(UW[2]), true, INK, true))
        .child(td("$1,192", Some(UW[3]), true, INK, true))
        .child(td("$25.49", Some(UW[4]), true, INK, true))
        .child(td("74", None, true, INK, true)),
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
    pub label: String,
    pub spent: f64,
    pub budget: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LiveUsage {
    pub today: f64,
    /// All spend the status covers (open goals and goals finished in the last day).
    pub total: f64,
    pub crews: Vec<CrewUsage>,
    pub budgets: Vec<OpenBudget>,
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
                    label: format!("#{} {}", g.goal.id, g.goal.text),
                    spent,
                    budget: g.goal.budget_usd,
                });
            }
        }
        crews.push(cu);
    }
    LiveUsage {
        today: s.today_usd,
        total,
        crews,
        budgets,
    }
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
            s: "all crews, from midnight".into(),
            s_hi: None,
            def: "What every run cost today, as reported by claude.".into(),
            formula: format!("sum of run costs since midnight = {}", usd(u.today)),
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

/// "By crew" columns.
const LW: [f32; 2] = [150., 130.];

fn live_main(u: &LiveUsage, v: &MainView, cx: &mut Context<MainView>) -> impl IntoElement {
    let tiles = live_tiles(u);
    let sel = v.pages.usage.kp_sel;
    let mut body = rank("usage-rank")
        .child(kp_tiles(&tiles, sel, cx))
        .child(def_or_hint(
            &tiles,
            sel,
            format!(
                "Click any number to see how it's calculated. Counts open goals and goals finished in the last day: {} in all.",
                usd(u.total)
            ),
        ));
    if u.crews.is_empty() {
        return body.child(div().py(px(40.)).flex().child(empty(
            "No crews yet",
            "Spending shows up here once a crew has worked on a goal.",
        )));
    }
    let mut table = div().flex().flex_col().child(
        div()
            .flex()
            .child(th_cell("Crew", Some(LW[0]), false))
            .child(th_cell("Model", Some(LW[1]), false))
            .child(th_cell("Accepted", None, true))
            .child(th_cell("Abandoned", None, true))
            .child(th_cell("Per accepted change", None, true)),
    );
    for cu in &u.crews {
        table = table.child(
            tr().child(td(cu.crew.clone(), Some(LW[0]), false, INK2, true))
                .child(td(cu.model.clone(), Some(LW[1]), false, INK2, false))
                .child(td(usd(cu.accepted), None, true, INK2, true))
                .child(td(usd(cu.abandoned), None, true, INK2, true))
                .child(td(per_change(cu.accepted, cu.done), None, true, INK2, true)),
        );
    }
    table = table.child(
        tr().child(
            text("Total", 14., INK)
                .font_weight(FontWeight::MEDIUM)
                .px(px(12.))
                .w(px(LW[0] + LW[1]))
                .flex_none(),
        )
        .child(td(usd(u.accepted()), None, true, INK, true))
        .child(td(usd(u.abandoned()), None, true, INK, true))
        .child(td(
            per_change(u.accepted(), u.done()),
            None,
            true,
            INK,
            true,
        )),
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

fn live_aside(u: &LiveUsage) -> impl IntoElement {
    let blk = div().flex().flex_col().child(lab("Agent accounts")).child(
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
                    .child(
                        text("Claude (your sign-in)", 14., INK).font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(pill_tone("In use", Tone::Sage)),
            )
            .child(text(
                "Usage limits are shown inside claude; Mellifer never reads your login.",
                12.5,
                MUTE,
            )),
    );
    let mut aside = ctx("usage-ctx", 320.).child(blk).child(lab("Budgets"));
    if u.budgets.is_empty() {
        aside = aside.child(text("No open goals.", 13.5, MUTE));
    }
    for b in &u.budgets {
        aside = aside.child(budget(
            text(b.label.clone(), 14., INK)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis(),
            b.spent,
            b.budget,
            " · warned in the crew chat",
        ));
    }
    aside.child(text(
        "A goal that reaches its budget pauses. Nothing is lost: raise it with /budget in the crew chat.",
        13.5,
        MUTE,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::{Agent, Crew, Goal, Run, RunKind};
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
                label: "#3 goal 3".into(),
                spent: 0.5,
                budget: 2.
            }]
        );
        assert_eq!(per_change(c.accepted, c.done), "$0.50");
        assert_eq!(per_change(0., 0), "—");
    }

    #[test]
    fn money_groups_thousands() {
        assert_eq!(money(1950.), "$1,950");
        assert_eq!(money(0.), "$0");
        assert_eq!(money(0.5), "$0.50");
        assert_eq!(money(682.), "$682");
    }
}
