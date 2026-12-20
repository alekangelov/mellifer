//! The review page: a stack of finished work, front card on top, with the
//! risk tiers on the right. Reference: docs/screenshots/prototype-review.png
//! (`#v-review`, `RV`, `cardHTML()`, `stack()`).
//!
//! Live, the cards are goals that are done or have a pull request, newest
//! first. Mellifer has no risk scoring or approvals yet, so live cards carry
//! no risk meter and the round buttons step through the cards (and ↑ opens
//! the pull request) instead of approving or sending back.

use std::sync::Arc;

use gpui::{
    AnyElement, BoxShadow, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Radians, SharedString, StatefulInteractiveElement, Styled, Transformation, div,
    hsla, point, prelude::FluentBuilder, px,
};
use mellifer_core::GoalStatus;
use mellifer_protocol::StatusResult;
use mellifer_ui::{Tone, c, color::*, icon, mono, mono_text, pill_tone, text};

use super::{empty, lab, sbody, top, usd};
use crate::view::MainView;

/// UI state: how many cards were dealt with (demo) or which card is in
/// front (live), and how many were reviewed today (demo).
#[derive(Default)]
pub struct State {
    front: usize,
    done: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tier {
    Green,
    Amber,
    Red,
}

#[derive(Debug, Clone, PartialEq)]
struct Card {
    /// Agent or crew (ink2 in the mono header).
    who: String,
    /// Repo or branch (muted, after `who`).
    repo: String,
    /// Right of the header: `(files, plus, minus)` or a plain string.
    files: Option<(u32, u32, u32)>,
    right: String,
    title: String,
    pill: (String, Tone),
    /// 0..100 risk, drawn on the meter. None live.
    risk: Option<u32>,
    tier: Option<Tier>,
    proof: Vec<(String, String)>,
    /// "Why this risk": text, lowers risk, points.
    fac: Vec<(String, bool, String)>,
    /// Live: the lead's plan summary instead of the risk factors.
    plan: Option<String>,
    /// Flagged line: file, code, why.
    flag: Option<(String, String, String)>,
    note: String,
    pr_url: Option<String>,
}

fn s(v: &str) -> String {
    v.to_string()
}

#[allow(clippy::too_many_arguments)]
fn rv(
    a: &str,
    repo: &str,
    title: &str,
    risk: u32,
    tier: Tier,
    files: (u32, u32, u32),
    proof: [(&str, &str); 3],
    fac: &[(&str, bool, &str)],
    flag: Option<(&str, &str, &str)>,
    note: &str,
) -> Card {
    let (name, tone) = match tier {
        Tier::Green => ("Green", Tone::Sage),
        Tier::Amber => ("Amber", Tone::Amb),
        Tier::Red => ("Red", Tone::Red),
    };
    Card {
        who: s(a),
        repo: s(repo),
        files: Some(files),
        right: String::new(),
        title: s(title),
        pill: (format!("{name} · risk {risk}"), tone),
        risk: Some(risk),
        tier: Some(tier),
        proof: proof.iter().map(|(k, v)| (s(k), s(v))).collect(),
        fac: fac.iter().map(|(t, q, p)| (s(t), *q, s(p))).collect(),
        plan: None,
        flag: flag.map(|(f, l, w)| (s(f), s(l), s(w))),
        note: s(note),
        pr_url: None,
    }
}

/// `RV` from the prototype, lowest risk first.
fn demo() -> Vec<Card> {
    use Tier::*;
    vec![
        rv(
            "api-bot",
            "api-server",
            "Retry the flaky webhook test with backoff",
            12,
            Green,
            (1, 9, 2),
            [
                ("Tests", "47 → 48 passing"),
                ("Flake rate", "6% → 0%"),
                ("Scope", "tests only"),
            ],
            &[
                ("Only touches test files", true, "−20"),
                ("All checks pass", true, "−10"),
            ],
            None,
            "Reviewer agent: fine. Backoff caps at 2 s.",
        ),
        rv(
            "a11y-pass",
            "web",
            "Add accessible labels to nine forms",
            18,
            Green,
            (9, 40, 6),
            [
                ("axe violations", "23 → 0"),
                ("Tests", "212 passing"),
                ("Scope", "web/forms only"),
            ],
            &[("Markup only", true, "−15"), ("Nine files", false, "+8")],
            None,
            "Reviewer agent: one label reads “Email email” on Signup.",
        ),
        rv(
            "checkout-perf",
            "api-server",
            "Memoize line-item pricing: p95 412 → 188 ms",
            46,
            Amber,
            (4, 88, 31),
            [
                ("Tests", "41 / 41"),
                ("Bench", "p95 −54%"),
                ("Screens", "before / after"),
            ],
            &[
                ("Changes how prices are computed", false, "+25"),
                ("New dependency: decimal.js", false, "+15"),
                ("Benchmark attached", true, "−10"),
            ],
            Some((
                "src/checkout/price.ts",
                "return cache.get(item.sku) ?? compute(item)",
                "The cache key ignores the customer’s region.",
            )),
            "Reviewer agent: one concern, the cache key.",
        ),
        rv(
            "migrate-to-vite",
            "web",
            "Move web from webpack to Vite (build 38 s → 4 s)",
            52,
            Amber,
            (14, 212, 340),
            [
                ("Build", "38 s → 4.1 s"),
                ("Routes", "64 / 64"),
                ("Bundle", "−18%"),
            ],
            &[
                ("Build config rewritten", false, "+25"),
                ("Every route smoke-tested", true, "−15"),
            ],
            Some((
                "vite.config.ts",
                "define: { \"process.env\": process.env }",
                "Ships every environment variable to the browser.",
            )),
            "Reviewer agent: replace with an allowlist.",
        ),
        rv(
            "eval-sweep",
            "ml-evals",
            "Bump tokenizer to 0.21",
            74,
            Red,
            (3, 6, 6),
            [
                ("Tests", "48 / 48"),
                ("Expectations", "3 edited"),
                ("Eval score", "−0.4%"),
            ],
            &[
                ("Edits test expectations to pass", false, "+35"),
                ("Dependency major version", false, "+20"),
            ],
            None,
            "Reviewer agent: tests pass only because their expected outputs were edited.",
        ),
        rv(
            "fix-auth-redirect",
            "api-server",
            "Fix the login redirect loop on expired sessions",
            81,
            Red,
            (3, 24, 4),
            [
                ("Tests", "14 + 2 new"),
                ("Redirects", "31 → 1"),
                ("Secret", "stripe-test, once"),
            ],
            &[
                ("Touches auth middleware", false, "+35"),
                ("Used a secret", false, "+15"),
                ("Regression test added", true, "−10"),
            ],
            None,
            "Reviewer agent: agrees. Checked /logout too.",
        ),
    ]
}

/// Goals that are done or have a pull request, newest first.
fn live_cards(st: &StatusResult) -> Vec<Card> {
    let mut out: Vec<(i64, Card)> = Vec::new();
    for cv in &st.crews {
        for gv in &cv.goals {
            let g = &gv.goal;
            if g.status != GoalStatus::Done && g.pr_url.is_none() {
                continue;
            }
            let tone = match g.status {
                GoalStatus::Done => Tone::Sage,
                GoalStatus::Failed => Tone::Red,
                _ => Tone::Amb,
            };
            let status = match g.status {
                GoalStatus::Done => "Done".to_string(),
                o => {
                    let s = o.as_str();
                    let mut c = s.chars();
                    c.next()
                        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                        .unwrap_or_default()
                }
            };
            let mut proof = vec![(
                s("Spent"),
                format!("{} of {}", usd(g.spent_usd), usd(g.budget_usd)),
            )];
            proof.push((s("Runs"), gv.runs.len().to_string()));
            if let Some(dw) = &g.done_when {
                proof.push((s("Done when"), dw.clone()));
            }
            let note = g
                .note
                .clone()
                .or_else(|| g.pr_url.clone())
                .unwrap_or_else(|| s("No pull request for this goal."));
            out.push((
                g.updated_at,
                Card {
                    who: cv.crew.name.clone(),
                    repo: g
                        .branch
                        .as_ref()
                        .map(|b| format!("branch {b}"))
                        .unwrap_or_else(|| s("no branch")),
                    files: None,
                    right: usd(g.spent_usd),
                    title: g.text.clone(),
                    pill: (status, tone),
                    risk: None,
                    tier: None,
                    proof,
                    fac: Vec::new(),
                    plan: g.plan_summary.clone(),
                    flag: None,
                    note,
                    pr_url: g.pr_url.clone(),
                },
            ));
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.0));
    out.into_iter().map(|(_, c)| c).collect()
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let demo_mode = v.model.demo;
    let st = &v.pages.review;
    let (cards, front) = if demo_mode {
        let all = demo();
        let f = st.front.min(all.len());
        (all, f)
    } else {
        let all = v
            .model
            .live
            .as_ref()
            .map(|l: &Arc<StatusResult>| live_cards(l))
            .unwrap_or_default();
        let f = st.front.min(all.len().saturating_sub(1));
        (all, f)
    };
    let waiting = if demo_mode {
        cards.len() - front
    } else {
        cards.len()
    };

    let right = text(
        if demo_mode {
            "Lowest risk first"
        } else {
            "Newest first"
        },
        13.5,
        MUTE,
    )
    .whitespace_nowrap();
    let header = top(
        "Review",
        Some(SharedString::from(format!("{waiting} waiting"))),
        right,
    );

    // The stack: up to two cards behind the front one.
    let visible: Vec<&Card> = if demo_mode {
        cards[front..].iter().take(3).collect()
    } else {
        cards[front.min(cards.len())..].iter().take(3).collect()
    };

    let stack_area = if visible.is_empty() {
        let (t, b) = if demo_mode {
            ("All reviewed", "New work shows up here when agents finish.")
        } else {
            (
                "Nothing to review",
                "Goals show up here when their crew finishes them or opens a pull request.",
            )
        };
        div().flex_1().min_w_0().flex().child(empty(t, b))
    } else {
        let mut stack = div().relative().w(px(600.)).h(px(610.)).flex_none();
        // Back cards first, so the front one paints on top.
        for depth in (1..visible.len()).rev() {
            stack = stack.child(back_card(depth));
        }
        stack = stack.child(front_card(visible[0]));

        let front_card_data = visible[0].clone();
        let n = cards.len();
        let buttons = if demo_mode {
            let red = front_card_data.tier == Some(Tier::Red);
            div()
                .flex()
                .items_center()
                .gap(px(16.))
                .mt(px(22.))
                .child(sw("close", 58., RED).id("rv-no").on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.pages.review.front += 1;
                        this.pages.review.done += 1;
                        cx.notify();
                    },
                )))
                .child(sw("arrow-up", 46., INK2))
                .child(sw("check", 58., SAGE).id("rv-ok").on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        // Red changes can't be swiped.
                        if !red {
                            this.pages.review.front += 1;
                            this.pages.review.done += 1;
                            cx.notify();
                        }
                    },
                )))
        } else {
            let url = front_card_data.pr_url.clone();
            div()
                .flex()
                .items_center()
                .gap(px(16.))
                .mt(px(22.))
                .child(
                    sw_icon(
                        icon("chevron-right", 22., INK2).with_transformation(
                            Transformation::rotate(Radians(std::f32::consts::PI)),
                        ),
                        58.,
                    )
                    .id("rv-prev")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        let f = &mut this.pages.review.front;
                        *f = f.saturating_sub(1);
                        cx.notify();
                    })),
                )
                .child(
                    sw("arrow-up", 46., INK2)
                        .id("rv-open")
                        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                            if let Some(u) = &url {
                                super::open_web_url(u, cx);
                            }
                        })),
                )
                .child(
                    sw("chevron-right", 58., INK2)
                        .id("rv-next")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            let f = &mut this.pages.review.front;
                            if *f + 1 < n {
                                *f += 1;
                            }
                            cx.notify();
                        })),
                )
        };

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(28.))
            .child(stack)
            .child(buttons)
    };

    let aside = div()
        .w(px(320.))
        .flex_none()
        .h_full()
        .border_l_1()
        .border_color(c(LINE))
        .py(px(24.))
        .px(px(22.))
        .flex()
        .flex_col()
        .gap(px(18.))
        .child(
            div()
                .flex()
                .flex_col()
                .child(lab("Risk tiers"))
                .child(tier_row("Green", Tone::Sage, "Swipe right to approve.").mt(px(10.)))
                .child(
                    tier_row(
                        "Amber",
                        Tone::Amb,
                        "Flagged lines are on the card. Read them, then swipe.",
                    )
                    .mt(px(10.)),
                )
                .child(
                    tier_row(
                        "Red",
                        Tone::Red,
                        "Swiping is blocked. Open it, step through every change, then hold to approve.",
                    )
                    .mt(px(10.)),
                ),
        )
        .when(demo_mode, |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .child(lab("Today"))
                    .child(
                        text(st.done.to_string(), 28., INK)
                            .mt(px(4.))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(text("reviewed", 13.5, MUTE)),
            )
        })
        .child(
            text(
                "Risk comes from what a change touches, the proof it carries and what the reviewer agent found. Your repo's policy file sets the tiers.",
                14.,
                MUTE,
            )
            .line_height(px(22.4)),
        );

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(header)
        .child(sbody().child(stack_area).child(aside))
        .into_any_element()
}

/// A pill and its explanation in the "Risk tiers" grid.
fn tier_row(label: &'static str, tone: Tone, body: &'static str) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(12.))
        .child(pill_tone(label, tone).w(px(56.)))
        .child(text(body, 14., INK2).flex_1().min_w_0())
}

/// `.sw`: a round button with a stroke icon.
fn sw(name: &str, size: f32, color: u32) -> Div {
    sw_icon(icon(name, 22., color), size)
}

fn sw_icon(i: gpui::Svg, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .border_1()
        .border_color(c(LINE2))
        .bg(c(RAI))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .child(i)
}

/// A card behind the front one: offset down and scaled about its centre,
/// darker, contents hidden (`stack()`).
fn back_card(depth: usize) -> Div {
    let d = depth as f32;
    let scale = 1. - d * 0.04;
    let inset_x = 600. * (1. - scale) / 2.;
    let inset_y = 610. * (1. - scale) / 2.;
    let (bg, border) = if depth == 1 {
        (0x121211, 0x232321)
    } else {
        (0x0E0E0D, 0x1A1A19)
    };
    div()
        .absolute()
        .left(px(inset_x))
        .right(px(inset_x))
        .top(px(d * 16. + inset_y))
        .h(px(610. * scale))
        .rounded(px(18.))
        .border_1()
        .border_color(c(border))
        .bg(c(bg))
}

/// `.card.front` (`cardHTML()`).
fn front_card(cd: &Card) -> Div {
    let header = div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(mono_text(cd.who.clone(), 13.5, INK2))
        .child(
            mono_text(cd.repo.clone(), 13.5, MUTE)
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis(),
        )
        .child(div().flex_1())
        .child(match cd.files {
            Some((f, pl, mi)) => div()
                .flex()
                .flex_none()
                .child(mono_text(
                    format!("{f} file{} · ", if f > 1 { "s" } else { "" }),
                    13.5,
                    MUTE,
                ))
                .child(mono_text(format!("+{pl}"), 13.5, SAGE))
                .child(mono_text(format!(" −{mi}"), 13.5, RED)),
            None => mono_text(cd.right.clone(), 13.5, MUTE).flex_none(),
        });

    let pill_row = div()
        .flex()
        .items_center()
        .gap(px(12.))
        .child(pill_tone(cd.pill.0.clone(), cd.pill.1))
        .when_some(cd.risk, |d, r| {
            d.child(
                div()
                    .flex_1()
                    .h(px(6.))
                    .mt(px(6.))
                    .rounded(px(3.))
                    .bg(c(0x2A2A27))
                    .relative()
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(gpui::relative(r as f32 / 100.))
                            .w(px(3.))
                            .h_full()
                            .rounded(px(3.))
                            .bg(c(INK2)),
                    ),
            )
        });

    // `.proof`: a 340px column with a hairline on the left, as the capture
    // shows it (the later `.proof` rule wins in the prototype's CSS).
    let mut proof = div()
        .w(px(340.))
        .flex_none()
        .border_l_1()
        .border_color(c(LINE))
        .p(px(18.))
        .flex()
        .flex_col()
        .gap(px(16.));
    for (k, v) in &cd.proof {
        proof = proof.child(
            div()
                .bg(c(WELL))
                .rounded(px(10.))
                .py(px(10.))
                .px(px(12.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .py(px(10.))
                        .px(px(12.))
                        .child(text(k.clone(), 12.5, MUTE)),
                )
                .child(div().mt(px(2.)).py(px(10.)).px(px(12.)).child(mono_text(
                    v.clone(),
                    13.5,
                    INK,
                ))),
        );
    }

    let why = if !cd.fac.is_empty() {
        let mut rows = div().flex().flex_col().gap(px(7.));
        for (t, good, p) in &cd.fac {
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .child(text(t.clone(), 14., INK2).flex_1())
                    .child(mono_text(p.clone(), 13., if *good { SAGE } else { RED })),
            );
        }
        Some(
            div()
                .flex()
                .flex_col()
                .child(lab("Why this risk").mb(px(8.)))
                .child(rows),
        )
    } else {
        cd.plan.as_ref().map(|p| {
            div()
                .flex()
                .flex_col()
                .child(lab("Plan").mb(px(8.)))
                .child(text(p.clone(), 14., INK2).line_height(px(22.)))
        })
    };

    let flag = cd.flag.as_ref().map(|(file, line, why)| {
        div()
            .flex_none()
            .rounded(px(12.))
            .border_1()
            .border_color(c(BORDER_STRONG))
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(div().py(px(8.)).px(px(14.)).bg(c(AMBB)).child(
                text(format!("Flagged · {file}"), 13., AMB).font_weight(FontWeight::SEMIBOLD),
            ))
            .child(
                div().bg(c(0x0E0E0D)).py(px(8.)).px(px(16.)).child(
                    mono_text(line.clone(), 13., SAGE)
                        .font_family(mono())
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                ),
            )
            .child(
                div()
                    .py(px(8.))
                    .px(px(14.))
                    .child(text(why.clone(), 14., INK2)),
            )
    });

    let note = div()
        .mt_auto()
        .pt(px(12.))
        .border_t_1()
        .border_color(c(LINE))
        .child(text(cd.note.clone(), 14., INK2));

    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded(px(18.))
        .border_1()
        .border_color(c(LINE2))
        .bg(c(0x1A1A18))
        .shadow(vec![BoxShadow {
            color: hsla(0., 0., 0., 0.45),
            offset: point(px(0.), px(22.)),
            blur_radius: px(60.),
            spread_radius: px(0.),
            inset: false,
        }])
        .py(px(22.))
        .px(px(24.))
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(header.flex_none())
        .child(
            text(cd.title.clone(), 20., INK)
                .flex_none()
                .line_height(px(26.))
                .font_weight(FontWeight::SEMIBOLD),
        )
        .child(pill_row.flex_none())
        .child(proof)
        .children(why.map(|w| w.flex_none()))
        .children(flag)
        .child(note.flex_none())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::{Crew, Goal};
    use mellifer_protocol::{CrewView, GoalView};

    fn goal(id: i64, status: GoalStatus, pr: Option<&str>, updated: i64) -> GoalView {
        GoalView {
            goal: Goal {
                id,
                crew_id: 1,
                text: format!("goal {id}"),
                done_when: None,
                budget_usd: 1.0,
                spent_usd: 0.25,
                status,
                plan_summary: Some("plan".into()),
                branch: Some(format!("mellifer/goal-{id}-x")),
                pr_url: pr.map(String::from),
                note: None,
                created_at: 0,
                updated_at: updated,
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
    fn live_cards_are_done_or_pr_goals_newest_first() {
        let st = status(vec![
            goal(1, GoalStatus::Done, None, 10),
            goal(2, GoalStatus::Running, None, 30),
            goal(3, GoalStatus::Failed, Some("https://x/pr/3"), 20),
        ]);
        let cards = live_cards(&st);
        let titles: Vec<&str> = cards.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["goal 3", "goal 1"]);
        assert_eq!(cards[0].who, "stats");
        assert_eq!(cards[0].repo, "branch mellifer/goal-3-x");
        assert_eq!(cards[0].right, "$0.25");
        assert_eq!(cards[0].note, "https://x/pr/3");
        assert_eq!(cards[1].pill.0, "Done");
        assert!(cards[0].risk.is_none());
    }

    #[test]
    fn demo_is_lowest_risk_first() {
        let d = demo();
        assert_eq!(d.len(), 6);
        assert!(d.windows(2).all(|w| w[0].risk <= w[1].risk));
    }
}
