//! The review page: a stack of finished work, front card on top, with the
//! risk tiers on the right. Reference: docs/screenshots/prototype-review.png
//! (`#v-review`, `RV`, `cardHTML()`, `stack()`).
//!
//! Demo: → or ✓ approves the front card and it slides off to the right;
//! ← or ✕ opens "Send back because", whose reasons slide it off to the left.
//! Red cards can't be swiped (the card shakes): ↑ opens every change, J and
//! K step through them, and once all are seen "Hold to approve" unlocks.
//!
//! Live, the cards are goals that are done or have a pull request, newest
//! first. Mellifer has no risk scoring or approvals yet, so live cards carry
//! no risk meter and the round buttons (and ←/→) step through the cards (↑
//! opens the pull request) instead of approving or sending back.

use std::sync::Arc;

use gpui::{
    AnyElement, BoxShadow, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Radians, SharedString, StatefulInteractiveElement, Styled,
    Transformation, div, hsla, point, prelude::FluentBuilder, px,
};
use mellifer_core::GoalStatus;
use mellifer_protocol::StatusResult;
use mellifer_ui::{
    BtnKind, Tone, button, button_sm, c, ca, color::*, icon, kbd, mono, mono_text, pill_tone, text,
};

use super::{empty, lab, sbody, top, usd};
use crate::view::MainView;

/// UI state: how many cards were dealt with (demo) or which card is in
/// front (live), and how many were reviewed today (demo).
#[derive(Default)]
pub struct State {
    front: usize,
    done: usize,
    /// The card sliding off the stack (demo).
    fly: Option<Fly>,
    /// Seconds into the shake of a red card that refused a swipe.
    shake: Option<f32>,
    /// "Send back because" is open under the buttons.
    sheet: bool,
    /// The front card's step-through view (`#full`) is open.
    full: Option<Full>,
    /// A toast to show for what just happened, and whether it can be
    /// undone (moved to `MainView::toasts` by [`flush`]).
    say: Option<(String, bool)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Fly {
    /// Index into the demo cards.
    card: usize,
    /// 1 approve (right), -1 send back (left).
    dir: f32,
    t: f32,
}

#[derive(Debug, Clone, PartialEq)]
struct Full {
    /// The hunk in focus.
    hi: usize,
    seen: Vec<bool>,
    /// "Hold to approve" fill, 0..1.
    hold: f32,
    holding: bool,
}

/// `transform .45s`, `opacity .35s` in the prototype's `fly()`.
const FLY: f32 = 0.45;
const FADE: f32 = 0.35;
const SHAKE: f32 = 0.45;
/// Hold for 0.8 s to approve; the fill drains in 0.25 s when let go.
const HOLD: f32 = 0.8;
const DRAIN: f32 = 0.25;

/// Frames only while something moves: a card flying, a shake, or the hold
/// button filling or draining.
pub fn frame_interval(st: &State) -> Option<std::time::Duration> {
    let holding = st.full.as_ref().is_some_and(|f| f.holding || f.hold > 0.);
    (st.fly.is_some() || st.shake.is_some() || holding).then_some(super::FRAME)
}

pub fn tick(st: &mut State, dt: f32) {
    if let Some(f) = &mut st.fly {
        f.t += dt;
        if f.t >= FLY {
            st.fly = None;
        }
    }
    if let Some(t) = &mut st.shake {
        *t += dt;
        if *t >= SHAKE {
            st.shake = None;
        }
    }
    let mut approved = false;
    if let Some(f) = &mut st.full {
        f.hold = if f.holding {
            f.hold + dt / HOLD
        } else {
            f.hold - dt / DRAIN
        }
        .clamp(0., 1.);
        approved = f.hold >= 1.;
    }
    if approved {
        // Seen every change and held: approve it like a green card.
        st.full = None;
        fly(st, 1., None);
    }
}

/// Slide the front demo card off in `dir` (-1 with the reason it went
/// back).
fn fly(st: &mut State, dir: f32, why: Option<&str>) {
    let Some(card) = demo().into_iter().nth(st.front) else {
        return;
    };
    st.say = Some((
        if dir > 0. {
            format!("Approved · {} · merging", card.who)
        } else {
            format!(
                "Sent back to {}: {}",
                card.who,
                why.unwrap_or("needs changes")
            )
        },
        true,
    ));
    st.fly = Some(Fly {
        card: st.front,
        dir,
        t: 0.,
    });
    st.front += 1;
    st.done += 1;
    st.sheet = false;
}

/// → / ✓: approve the front card, unless it's red, which can't be swiped.
fn approve(st: &mut State) {
    match demo().get(st.front) {
        Some(c) if c.tier == Some(Tier::Red) => {
            st.shake = Some(0.);
            st.say = Some((
                "Red changes can’t be swiped. Open it (↑) and step through every change.".into(),
                false,
            ));
        }
        Some(_) => fly(st, 1., None),
        None => {}
    }
}

/// ↑: step through every change of the front card.
fn open_full(st: &mut State) {
    if let Some(c) = demo().get(st.front) {
        let n = hunks(c).len();
        let mut seen = vec![false; n];
        seen[0] = true;
        st.full = Some(Full {
            hi: 0,
            seen,
            hold: 0.,
            holding: false,
        });
        st.sheet = false;
    }
}

/// Move the step-through focus by `d` hunks, marking it seen.
fn step(f: &mut Full, d: isize) {
    let n = f.seen.len() as isize;
    f.hi = (f.hi as isize + d).clamp(0, n - 1) as usize;
    f.seen[f.hi] = true;
}

/// Show the toast for the last decision. "Undo" puts the card back on top.
pub fn flush(v: &mut MainView) {
    let Some((msg, undo)) = v.pages.review.say.take() else {
        return;
    };
    if undo {
        crate::toast::push_undo(
            v,
            msg,
            std::rc::Rc::new(|v: &mut MainView| {
                let st = &mut v.pages.review;
                st.front = st.front.saturating_sub(1);
                st.done = st.done.saturating_sub(1);
                st.fly = None;
            }),
        );
    } else {
        crate::toast::push(v, msg);
    }
}

/// Escape closes the step-through view or the send-back row first.
pub fn escape(v: &mut MainView) -> bool {
    let st = &mut v.pages.review;
    if st.full.take().is_some() {
        return true;
    }
    std::mem::take(&mut st.sheet)
}

/// ←/→/↑ on the review page (and J/K in the step-through view). Returns
/// whether the key was used.
pub fn on_key(v: &mut MainView, key: &str, cx: &mut Context<MainView>) -> bool {
    if !v.model.demo {
        let n = v
            .model
            .live
            .as_deref()
            .map(|l| live_cards(l).len())
            .unwrap_or(0);
        let f = &mut v.pages.review.front;
        match key {
            "left" => *f = f.saturating_sub(1),
            "right" if *f + 1 < n => *f += 1,
            "right" => {}
            _ => return false,
        }
        cx.notify();
        return true;
    }
    let st = &mut v.pages.review;
    if let Some(f) = &mut st.full {
        match key {
            "j" | "down" => step(f, 1),
            "k" | "up" => step(f, -1),
            _ => return false,
        }
    } else {
        match key {
            "right" => approve(st),
            "left" if st.front < demo().len() => st.sheet = true,
            "up" => open_full(st),
            _ => return false,
        }
    }
    flush(v);
    cx.notify();
    true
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
    /// Every change, for the step-through view: (file, removed, added,
    /// why). Empty: one hunk made from the flag or the title.
    hunks: Vec<Hunk>,
}

type Hunk = (String, String, String, String);

/// The hunks to step through (`openFull`).
fn hunks(c: &Card) -> Vec<Hunk> {
    if !c.hunks.is_empty() {
        return c.hunks.clone();
    }
    vec![match &c.flag {
        Some((file, line, why)) => (file.clone(), String::new(), line.clone(), why.clone()),
        None => (
            s("changes"),
            String::new(),
            c.title.clone(),
            s("Grouped change."),
        ),
    }]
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
        hunks: Vec::new(),
    }
}

/// `RV` from the prototype, lowest risk first.
fn demo() -> Vec<Card> {
    use Tier::*;
    let h = |f: &str, m: &str, p: &str, w: &str| (s(f), s(m), s(p), s(w));
    let mut cards = vec![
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
    ];
    cards[4].hunks = vec![
        h(
            "pyproject.toml",
            "tokenizer = \"0.20.3\"",
            "tokenizer = \"0.21.0\"",
            "The bump itself.",
        ),
        h(
            "tests/test_unicode.py",
            "assert out == \"café\"",
            "assert out == \"cafe\\u0301\"",
            "Changes what the test expects instead of fixing normalization.",
        ),
    ];
    cards[5].hunks = vec![
        h(
            "src/auth/middleware.ts",
            "if (!session) return redirect('/login?next=' + req.url)",
            "if (!session && !isAuthRoute(req)) {",
            "Stops /login from redirecting to itself.",
        ),
        h(
            "src/auth/middleware.ts",
            "",
            "  return redirect(loginUrl(req, { maxDepth: 1 }))",
            "Caps how deep next= can nest.",
        ),
        h(
            "test/auth.spec.ts",
            "",
            "it('does not loop when the session expires')",
            "Regression test for the original bug.",
        ),
    ];
    cards
}

/// The ids of the goals with a live card, in card order.
fn live_goal_ids(st: &StatusResult) -> Vec<i64> {
    let mut v: Vec<(i64, i64)> = st
        .crews
        .iter()
        .flat_map(|cv| cv.goals.iter().map(|gv| &gv.goal))
        .filter(|g| g.status == GoalStatus::Done || g.pr_url.is_some())
        .map(|g| (g.updated_at, g.id))
        .collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.0));
    v.into_iter().map(|(_, id)| id).collect()
}

/// Live: goal `id` has a card here.
pub fn has_goal(st: &StatusResult, id: i64) -> bool {
    live_goal_ids(st).contains(&id)
}

/// Live: put goal `id`'s card in front (Ship › Review).
pub fn show_goal(v: &mut MainView, id: i64) {
    let Some(st) = v.model.live.as_deref() else {
        return;
    };
    if let Some(i) = live_goal_ids(st).iter().position(|g| *g == id) {
        let rs = &mut v.pages.review;
        rs.front = i;
        rs.full = None;
        rs.sheet = false;
    }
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
                    hunks: Vec::new(),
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

    // The full step-through view replaces the page (`#full`).
    if demo_mode
        && let Some(f) = &st.full
        && let Some(cd) = cards.get(front)
    {
        return full_view(cd, f, cx);
    }

    // The stack: up to two cards behind the front one.
    let visible: Vec<&Card> = if demo_mode {
        cards[front..].iter().take(3).collect()
    } else {
        cards[front.min(cards.len())..].iter().take(3).collect()
    };
    // While a card flies off, the rest slide up a place.
    let flying = if demo_mode {
        st.fly
            .and_then(|f| cards.get(f.card).map(|c| (c.clone(), f)))
    } else {
        None
    };
    let rise = flying
        .as_ref()
        .map(|(_, f)| 1. - super::ease_out(f.t / FLY))
        .unwrap_or(0.);

    let stack_area = if visible.is_empty() && flying.is_none() {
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
            stack = stack.child(back_card(depth as f32 + rise));
        }
        if let Some(cd) = visible.first() {
            let shake = st.shake.map(shake_offset).unwrap_or(0.);
            stack = stack.child(
                front_card(cd)
                    .left(px(shake))
                    .top(px(16. * rise))
                    .when(rise > 0., |d| d.opacity(1. - rise * 0.5)),
            );
        }
        if let Some((cd, f)) = &flying {
            let e = super::ease_out(f.t / FLY);
            stack = stack.child(
                front_card(cd)
                    .left(px(f.dir * 720. * e))
                    .top(px(if f.dir > 0. { -40. } else { 40. } * e))
                    .opacity(1. - (f.t / FADE).min(1.)),
            );
        }

        let buttons = match visible.first() {
            None => div(),
            Some(_) if demo_mode => div()
                .flex()
                .items_center()
                .gap(px(16.))
                .mt(px(22.))
                .child(sw("close", 58., RED).id("rv-no").on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        let st = &mut this.pages.review;
                        st.sheet = !st.sheet;
                        cx.notify();
                    },
                )))
                .child(sw("arrow-up", 46., INK2).id("rv-up").on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        open_full(&mut this.pages.review);
                        cx.notify();
                    },
                )))
                .child(sw("check", 58., SAGE).id("rv-ok").on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        approve(&mut this.pages.review);
                        flush(this);
                        cx.notify();
                    },
                ))),
            Some(front_card_data) => {
                let url = front_card_data.pr_url.clone();
                let n = cards.len();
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
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                let f = &mut this.pages.review.front;
                                *f = f.saturating_sub(1);
                                cx.notify();
                            },
                        )),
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
            }
        };

        // `.sheet`: why it goes back.
        let sheet = (demo_mode && st.sheet && !visible.is_empty()).then(|| {
            let mut row = div()
                .flex()
                .items_center()
                .gap(px(8.))
                .mt(px(14.))
                .child(text("Send back because", 13.5, MUTE).mr(px(2.)));
            for (ix, (why, reason)) in [
                ("Missing test", "Missing a test"),
                ("Out of scope", "Out of scope"),
                ("Wrong approach", "Wrong approach"),
            ]
            .into_iter()
            .enumerate()
            {
                row = row.child(
                    button_sm(BtnKind::Default)
                        .id(("rv-why", ix))
                        .cursor_pointer()
                        .child(why)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            fly(&mut this.pages.review, -1., Some(reason));
                            flush(this);
                            cx.notify();
                        })),
                );
            }
            row
        });

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(28.))
            .child(stack)
            .child(buttons)
            .children(sheet)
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

/// The `.shake` keyframes: x offset `t` seconds in.
fn shake_offset(t: f32) -> f32 {
    let k = (t / SHAKE).clamp(0., 1.);
    let keys = [
        (0., 0.),
        (0.2, -4.),
        (0.4, 4.),
        (0.6, -3.),
        (0.8, 3.),
        (1., 0.),
    ];
    keys.windows(2)
        .find(|w| k <= w[1].0)
        .map(|w| {
            let (k0, x0) = w[0];
            let (k1, x1) = w[1];
            x0 + (x1 - x0) * (k - k0) / (k1 - k0)
        })
        .unwrap_or(0.)
}

/// `#full`: every change of the front card, one hunk at a time, with
/// "Hold to approve" unlocked once all are seen.
fn full_view(cd: &Card, f: &Full, cx: &mut Context<MainView>) -> AnyElement {
    let hs = hunks(cd);
    let n = hs.len();
    let seen = f.seen.iter().filter(|x| **x).count();
    let all_seen = seen == n;
    let back = button_sm(BtnKind::Ghost)
        .id("rv-back")
        .cursor_pointer()
        .child(kbd("Esc"))
        .child("Back")
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.pages.review.full = None;
            cx.notify();
        }));
    let header = div()
        .h(px(64.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(14.))
        .px(px(24.))
        .border_b_1()
        .border_color(c(LINE))
        .child(back)
        .child(
            text(cd.title.clone(), 18., INK)
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap(),
        )
        .child(super::drag_space())
        .child(pill_tone(cd.pill.0.clone(), cd.pill.1));

    let mut list = div()
        .id("rv-hunks")
        .flex_1()
        .min_w_0()
        .overflow_y_scroll()
        .pt(px(24.))
        .px(px(28.))
        .pb(px(40.))
        .flex()
        .flex_col()
        .gap(px(18.));
    for (i, (file, minus, plus, why)) in hs.iter().enumerate() {
        let now = i == f.hi;
        let line = |sign: &str, code: &str, bg: gpui::Rgba, fg: u32| {
            div()
                .flex()
                .gap(px(14.))
                .px(px(14.))
                .bg(bg)
                .child(div().w(px(24.)).flex_none())
                .child(
                    mono_text(format!("{sign} {code}"), 13., fg)
                        .line_height(px(22.))
                        .whitespace_nowrap(),
                )
        };
        list = list.child(
            div()
                .id(("rv-hunk", i))
                .flex_none()
                .rounded(px(12.))
                .border_1()
                .border_color(c(if now { BORDER_HOLD } else { LINE }))
                .overflow_hidden()
                .cursor_pointer()
                .when(f.seen[i] && !now, |d| d.opacity(0.6))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(f) = &mut this.pages.review.full {
                        f.hi = i;
                        f.seen[i] = true;
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .py(px(10.))
                        .px(px(14.))
                        .bg(c(RAI))
                        .child(mono_text(format!("{} / {n}", i + 1), 14., DIM).flex_none())
                        .child(mono_text(file.clone(), 14., INK).flex_none())
                        .child(
                            text(why.clone(), 14., INK2)
                                .ml_auto()
                                .min_w_0()
                                .text_right(),
                        ),
                )
                .child(
                    div()
                        .bg(c(SEG))
                        .py(px(8.))
                        .flex()
                        .flex_col()
                        .when(!minus.is_empty(), |d| {
                            d.child(line("−", minus, ca(RED, 0.09), 0xEBB3AA))
                        })
                        .child(line("+", plus, ca(SAGE, 0.09), 0xC6DECB)),
                ),
        );
    }

    // `.hold`: fills while pressed, drains when let go.
    let k = f.hold;
    let hold = div()
        .id("rv-hold")
        .relative()
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .h_full()
                .w(gpui::relative(k))
                .bg(gpui::linear_gradient(
                    90.,
                    gpui::linear_color_stop(c(0x6E6E69), 0.),
                    gpui::linear_color_stop(c(AMB), 1.),
                )),
        )
        .child(div().relative().child("Hold to approve"));
    let hold = button(BtnKind::Hold)
        .w_full()
        .justify_center()
        .when(k > 0.55, |d| d.text_color(c(0x121211)))
        .child(
            hold.absolute()
                .left_0()
                .top_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center(),
        )
        .h(px(36.));
    let hold = div()
        .id("rv-hold-wrap")
        .flex_none()
        .when(!all_seen, |d| d.opacity(0.4))
        .when(all_seen, |d| {
            d.cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        if let Some(f) = &mut this.pages.review.full {
                            f.holding = true;
                        }
                        cx.notify();
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        if let Some(f) = &mut this.pages.review.full {
                            f.holding = false;
                        }
                        cx.notify();
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        if let Some(f) = &mut this.pages.review.full {
                            f.holding = false;
                        }
                        cx.notify();
                    }),
                )
                .on_hover(cx.listener(|this, on: &bool, _, cx| {
                    if !*on && let Some(f) = &mut this.pages.review.full {
                        f.holding = false;
                        cx.notify();
                    }
                }))
        })
        .child(hold);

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
        .child(lab("Step through every change"))
        .child(
            div()
                .h(px(8.))
                .rounded(px(4.))
                .bg(c(HI))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .rounded(px(4.))
                        .w(gpui::relative(seen as f32 / n as f32))
                        .bg(c(SAGE)),
                ),
        )
        .child(text(format!("{seen} of {n} seen"), 13.5, MUTE))
        .child(hold)
        .child(
            button(BtnKind::Default)
                .id("rv-full-no")
                .justify_center()
                .cursor_pointer()
                .child("Send back")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    let st = &mut this.pages.review;
                    st.full = None;
                    st.sheet = true;
                    cx.notify();
                })),
        )
        .child(
            text(
                "J and K step through. Approve unlocks after you've seen every change.",
                14.,
                MUTE,
            )
            .line_height(px(22.)),
        );

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(header)
        .child(sbody().child(list).child(aside))
        .into_any_element()
}

/// A card behind the front one: offset down and scaled about its centre,
/// darker, contents hidden (`stack()`).
fn back_card(d: f32) -> Div {
    let scale = 1. - d * 0.04;
    let inset_x = 600. * (1. - scale) / 2.;
    let inset_y = 610. * (1. - scale) / 2.;
    let (bg, border) = if d < 1.5 {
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
    fn swipes_fly_and_red_cards_need_every_change_seen() {
        let mut st = State::default();
        approve(&mut st);
        assert_eq!((st.front, st.done), (1, 1));
        assert!(
            st.say
                .take()
                .is_some_and(|(t, undo)| t.starts_with("Approved · ") && undo)
        );
        assert!(frame_interval(&st).is_some());
        tick(&mut st, FLY);
        assert!(st.fly.is_none() && frame_interval(&st).is_none());
        // Send back slides left.
        fly(&mut st, -1., None);
        assert_eq!(st.fly.unwrap().dir, -1.);
        tick(&mut st, 1.);
        // Skip to the first red card: a swipe only shakes it.
        st.front = 4;
        approve(&mut st);
        assert_eq!(st.front, 4);
        assert!(st.shake.is_some());
        tick(&mut st, SHAKE);
        assert!(st.shake.is_none());
        // Step through both hunks, then hold.
        open_full(&mut st);
        let f = st.full.as_mut().unwrap();
        assert_eq!(f.seen, [true, false]);
        step(f, 1);
        assert!(f.seen.iter().all(|x| *x));
        f.holding = true;
        tick(&mut st, HOLD / 2.);
        assert!(st.full.as_ref().unwrap().hold > 0.4);
        st.full.as_mut().unwrap().holding = false;
        tick(&mut st, DRAIN);
        assert_eq!(st.full.as_ref().unwrap().hold, 0.);
        st.full.as_mut().unwrap().holding = true;
        tick(&mut st, HOLD);
        assert!(st.full.is_none());
        assert_eq!(st.front, 5);
        assert!(shake_offset(SHAKE * 0.2) < 0. && shake_offset(SHAKE) == 0.);
    }

    #[test]
    fn demo_is_lowest_risk_first() {
        let d = demo();
        assert_eq!(d.len(), 6);
        assert!(d.windows(2).all(|w| w[0].risk <= w[1].risk));
    }
}
