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
//! no risk meter: ←/→ step through the cards, ↑ (or a click on the card)
//! opens the goal's real diff, and "Ask for changes" writes a follow-up goal
//! in the crew's composer. The diff is read with `git diff` from the crew's
//! own repository; the Ship page opens the same view ([`open_diff`]).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    AnyElement, BoxShadow, ClickEvent, ClipboardItem, Context, Div, FontWeight, InteractiveElement,
    IntoElement, ListHorizontalSizingBehavior, MouseButton, ParentElement, Radians, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Transformation, div, point,
    prelude::FluentBuilder, uniform_list,
};
use mellifer_core::{Author, CheckIn, GoalStatus, RunKind, RunStatus};
use mellifer_protocol::{CrewView, GoalView, StatusResult, method};
use mellifer_ui::{
    BtnKind, Tone, button, button_sm, c, ca, color::*, icon, kbd, mono, mono_text, pill_tone, px,
    rd, text, ts,
};

use super::{Page, empty, lab, sbody, top, usd};
use crate::live::Command;
use crate::model::Reply;
use crate::overlay::Action;
use crate::view::MainView;

/// UI state: how many cards were dealt with and reviewed today (demo), or
/// which goal is in front and which diff is open (live).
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
    /// Live: the goal whose card is in front. None (or a goal that is gone)
    /// is the newest one.
    goal: Option<i64>,
    /// Live: the open diff.
    open: Option<Open>,
    /// Numbers the diff loads, so a late answer for a closed one is dropped.
    loads: u64,
}

/// A live goal's diff, over the page it was opened from.
struct Open {
    goal: i64,
    crew: String,
    repo: PathBuf,
    branch: String,
    title: String,
    /// Ids of the goal's runs, to find where its branch started.
    runs: Vec<i64>,
    from: Page,
    file: usize,
    load: Load,
    seq: u64,
}

enum Load {
    Busy,
    Ready(Arc<Vec<FileDiff>>),
    Failed(String),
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
    if close_diff(v, Page::Review) {
        return true;
    }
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
        return live_key(v, key, cx);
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
    /// Live: the goal's id. 0 in the demo.
    goal: i64,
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
        goal: 0,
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
                proof.push((s("Done when"), clip(dw, 110)));
            }
            let note = g
                .note
                .as_deref()
                .map(|n| clip(n, 160))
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
                    title: clip(&g.text, 140),
                    pill: (status, tone),
                    risk: None,
                    tier: None,
                    proof,
                    fac: Vec::new(),
                    plan: g.plan_summary.as_deref().map(|p| clip(p, 360)),
                    flag: None,
                    note,
                    pr_url: g.pr_url.clone(),
                    goal: g.id,
                    hunks: Vec::new(),
                },
            ));
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.0));
    out.into_iter().map(|(_, c)| c).collect()
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    if !v.model.demo {
        return live_render(v, cx);
    }
    let st = &v.pages.review;
    let cards = demo();
    let front = st.front.min(cards.len());
    let waiting = cards.len() - front;

    let right = text("Lowest risk first", 13.5, MUTE).whitespace_nowrap();
    let header = top(
        "Review",
        Some(SharedString::from(format!("{waiting} waiting"))),
        right,
    );

    // The full step-through view replaces the page (`#full`).
    if let Some(f) = &st.full
        && let Some(cd) = cards.get(front)
    {
        return full_view(cd, f, cx);
    }

    // The stack: up to two cards behind the front one.
    let visible: Vec<&Card> = cards[front..].iter().take(3).collect();
    // While a card flies off, the rest slide up a place.
    let flying = st
        .fly
        .and_then(|f| cards.get(f.card).map(|c| (c.clone(), f)));
    let rise = flying
        .as_ref()
        .map(|(_, f)| 1. - super::ease_out(f.t / FLY))
        .unwrap_or(0.);

    let stack_area = if visible.is_empty() && flying.is_none() {
        div().flex_1().min_w_0().flex().child(empty(
            "All reviewed",
            "New work shows up here when agents finish.",
        ))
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
            Some(_) => div()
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
        };

        // `.sheet`: why it goes back.
        let sheet = (st.sheet && !visible.is_empty()).then(|| {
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
        .child(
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
        .child(
            text(
                "Risk comes from what a change touches, the proof it carries and what the reviewer agent found. Your repo's policy file sets the tiers.",
                14.,
                MUTE,
            )
            .line_height(ts(22.4)),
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
    let header = super::top_row()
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
        .px(px(24.))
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
                        .line_height(ts(22.))
                        .whitespace_nowrap(),
                )
        };
        list = list.child(
            div()
                .id(("rv-hunk", i))
                .flex_none()
                .rounded(rd(12.))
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
                        .child(line("+", plus, ca(GREEN, 0.09), GREEN_INK)),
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
                    gpui::linear_color_stop(c(0x6C6C6C), 0.),
                    gpui::linear_color_stop(c(AMB), 1.),
                )),
        )
        .child(div().relative().child("Hold to approve"));
    let hold = button(BtnKind::Hold)
        .w_full()
        .justify_center()
        .when(k > 0.55, |d| d.text_color(c(0x000000)))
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
                .rounded(rd(4.))
                .bg(c(HI))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .rounded(rd(4.))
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
            .line_height(ts(22.)),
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
        (0x000000, 0x171717)
    } else {
        (0x000000, 0x0D0D0D)
    };
    div()
        .absolute()
        .left(px(inset_x))
        .right(px(inset_x))
        .top(px(d * 16. + inset_y))
        .h(px(610. * scale))
        .rounded(rd(18.))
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
                .child(mono_text(format!("+{pl}"), 13.5, GREEN))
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
                    .rounded(rd(3.))
                    .bg(c(0x1F1F1F))
                    .relative()
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(gpui::relative(r as f32 / 100.))
                            .w(px(3.))
                            .h_full()
                            .rounded(rd(3.))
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
                .rounded(rd(10.))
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
                    .child(mono_text(p.clone(), 13., if *good { GREEN } else { RED })),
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
                .child(text(p.clone(), 14., INK2).line_height(ts(22.)))
        })
    };

    let flag = cd.flag.as_ref().map(|(file, line, why)| {
        div()
            .flex_none()
            .rounded(rd(12.))
            .border_1()
            .border_color(c(BORDER_STRONG))
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(div().py(px(8.)).px(px(14.)).bg(c(AMBB)).child(
                text(format!("Flagged · {file}"), 13., AMB).font_weight(FontWeight::SEMIBOLD),
            ))
            .child(
                div().bg(c(0x000000)).py(px(8.)).px(px(16.)).child(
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
        .rounded(rd(18.))
        .border_1()
        .border_color(c(LINE2))
        .bg(c(0x0C0C0C))
        .shadow(vec![BoxShadow {
            color: mellifer_ui::shade(0.45),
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
                .line_height(ts(26.))
                .font_weight(FontWeight::SEMIBOLD),
        )
        .child(pill_row.flex_none())
        .child(proof)
        .children(why.map(|w| w.flex_none()))
        .children(flag)
        .child(note.flex_none())
}

// ------------------------------------------------------------------ live

/// `t` on one line, at most `n` characters.
pub(super) fn clip(t: &str, n: usize) -> String {
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= n {
        return t;
    }
    let mut o: String = t.chars().take(n.saturating_sub(1)).collect();
    o.truncate(o.trim_end().len());
    o.push('…');
    o
}

/// [`empty`] with the button that does something about it.
pub(super) fn empty_with(title: &str, body: String, action: impl IntoElement) -> AnyElement {
    empty(title.to_string(), body)
        .child(div().mt(px(10.)).flex().gap(px(8.)).child(action))
        .into_any_element()
}

/// Offline: what to do about it. None once the daemon has answered.
pub(super) fn not_ready(v: &MainView, cx: &mut Context<MainView>) -> Option<AnyElement> {
    if v.model.live.is_none() {
        let why = v
            .model
            .offline
            .clone()
            .unwrap_or_else(|| "Mellifer can't reach its background service yet.".into());
        let retry = super::retry_button(cx);
        return Some(empty_with("Not connected", why.to_string(), retry));
    }
    None
}

/// "New goal", for the empty states.
pub(super) fn new_goal_button(cx: &mut Context<MainView>) -> Stateful<Div> {
    button(BtnKind::Primary)
        .id("rv-new-goal")
        .cursor_pointer()
        .child("New goal")
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            crate::forms::new_goal(this, window, cx);
        }))
}

/// Open a goal's pull request in the browser, or say why not.
pub(super) fn open_pr(v: &mut MainView, url: &str, cx: &mut Context<MainView>) {
    if super::is_web_url(url) {
        super::open_web_url(url, cx);
    } else {
        crate::toast::error(v, format!("Not a web link: {}", clip(url, 80)));
        cx.notify();
    }
}

fn find_goal(st: &StatusResult, id: i64) -> Option<(&CrewView, &GoalView)> {
    st.crews
        .iter()
        .find_map(|cv| cv.goals.iter().find(|g| g.goal.id == id).map(|g| (cv, g)))
}

/// Said when a follow-up is written: the daemon starts every goal at HEAD.
const FROM_HEAD: &str =
    "New goals start from your repo's current commit. Merge this branch first to build on it.";

/// The follow-up goal "Ask for changes" puts in the composer.
fn follow_up(goal: i64, branch: Option<&str>, why: Option<&str>) -> String {
    let at = branch
        .map(|b| format!(" (its work is on branch {b})"))
        .unwrap_or_default();
    let why = why.map(|w| format!("{w}. ")).unwrap_or_default();
    format!("/goal Follow up on goal #{goal}{at}: {why}")
}

/// Put a follow-up goal in the crew's composer for the user to finish.
fn ask_for_changes(
    v: &mut MainView,
    goal: i64,
    why: Option<&str>,
    window: &mut gpui::Window,
    cx: &mut Context<MainView>,
) {
    let Some((crew, text)) = v.model.live.as_deref().and_then(|st| {
        find_goal(st, goal).map(|(cv, gv)| {
            (
                cv.crew.name.clone(),
                follow_up(goal, gv.goal.branch.as_deref(), why),
            )
        })
    }) else {
        crate::toast::error(v, format!("Goal #{goal} is no longer listed"));
        cx.notify();
        return;
    };
    close_any(v);
    v.pages.review.sheet = false;
    v.run_action(
        Action::Compose {
            crew: format!("crew:{crew}"),
            text,
        },
        window,
        cx,
    );
    crate::toast::push(v, FROM_HEAD);
}

/// Index of the card in front.
fn front_ix(goal: Option<i64>, cards: &[Card]) -> usize {
    goal.and_then(|id| cards.iter().position(|c| c.goal == id))
        .unwrap_or(0)
}

/// Bring the card `d` places on to the front.
fn step_card(v: &mut MainView, d: isize) {
    let Some(st) = v.model.live.as_deref() else {
        return;
    };
    let cards = live_cards(st);
    let rs = &mut v.pages.review;
    let to = front_ix(rs.goal, &cards).saturating_add_signed(d);
    if let Some(cd) = cards.get(to) {
        rs.goal = Some(cd.goal);
        rs.sheet = false;
    }
}

/// The review page's keys, live.
fn live_key(v: &mut MainView, key: &str, cx: &mut Context<MainView>) -> bool {
    let rs = &mut v.pages.review;
    if let Some(o) = rs.open.as_mut().filter(|o| o.from == Page::Review) {
        let n = match &o.load {
            Load::Ready(f) => f.len(),
            _ => 0,
        };
        match key {
            "j" | "down" => o.file = (o.file + 1).min(n.saturating_sub(1)),
            "k" | "up" => o.file = o.file.saturating_sub(1),
            _ => return false,
        }
        cx.notify();
        return true;
    }
    match key {
        "left" => step_card(v, -1),
        "right" => step_card(v, 1),
        "up" => {
            let front = v.pages.review.goal;
            let id = v.model.live.as_deref().and_then(|st| {
                let cards = live_cards(st);
                cards.get(front_ix(front, &cards)).map(|c| c.goal)
            });
            if let Some(id) = id {
                open_diff(v, id, Page::Review, cx);
            }
        }
        _ => return false,
    }
    cx.notify();
    true
}

fn live_render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    if let Some(d) = diff_page(v, Page::Review, cx) {
        return d;
    }
    let cards = v.model.live.as_deref().map(live_cards).unwrap_or_default();
    let page = |sub: String, body: AnyElement| {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(top(
                "Review",
                Some(SharedString::from(sub)),
                text("Newest first", 13.5, MUTE).whitespace_nowrap(),
            ))
            .child(body)
            .into_any_element()
    };
    if let Some(e) = not_ready(v, cx) {
        return page("Finished work from your crews".into(), e);
    }
    let ix = front_ix(v.pages.review.goal, &cards);
    let Some(cd) = cards.get(ix) else {
        let body = "Goals show up here when their crew finishes them or opens a pull request.";
        let open = v.model.live.as_deref().is_some_and(|st| {
            st.crews
                .iter()
                .flat_map(|c| &c.goals)
                .any(|g| g.goal.status.is_open())
        });
        let e = if open {
            let b = button(BtnKind::Primary)
                .id("rv-progress")
                .cursor_pointer()
                .child("See goals in progress")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.go(Page::Goal, cx)));
            empty_with("Nothing to review yet", body.into(), b)
        } else {
            empty_with("Nothing to review", body.into(), new_goal_button(cx))
        };
        return page("0 finished".into(), e);
    };
    let (id, n) = (cd.goal, cards.len());

    let mut stack = div().relative().w(px(600.)).h(px(610.)).flex_none();
    for depth in (1..(n - ix).min(3)).rev() {
        stack = stack.child(back_card(depth as f32));
    }
    stack = stack.child(
        front_card(cd)
            .overflow_hidden()
            .id("rv-card")
            .cursor_pointer()
            .hover(|s| s.border_color(c(BORDER_STRONG)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                open_diff(this, id, Page::Review, cx);
            })),
    );

    let arrow = |b: Div, el: &'static str, d: isize, can: bool, cx: &mut Context<MainView>| {
        b.id(el)
            .when(!can, |b| b.opacity(0.35).cursor_default())
            .when(can, |b| {
                b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    step_card(this, d);
                    cx.notify();
                }))
            })
    };
    let back = icon("chevron-right", 22., INK2)
        .with_transformation(Transformation::rotate(Radians(std::f32::consts::PI)));
    let rounds = div()
        .flex()
        .items_center()
        .gap(px(16.))
        .mt(px(22.))
        .child(arrow(sw_icon(back, 58.), "rv-prev", -1, ix > 0, cx))
        .child(
            sw("arrow-up", 46., INK2)
                .id("rv-open")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    open_diff(this, id, Page::Review, cx);
                })),
        )
        .child(arrow(
            sw("chevron-right", 58., INK2),
            "rv-next",
            1,
            ix + 1 < n,
            cx,
        ));

    let acts = div()
        .flex()
        .gap(px(8.))
        .mt(px(14.))
        .child(
            button_sm(BtnKind::Default)
                .id("rv-ask")
                .cursor_pointer()
                .child("Ask for changes")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    let s = &mut this.pages.review.sheet;
                    *s = !*s;
                    cx.notify();
                })),
        )
        .child(pr_button(id, cd.pr_url.clone(), BtnKind::Default, cx))
        .child(
            button_sm(BtnKind::Primary)
                .id("rv-see")
                .cursor_pointer()
                .child("See changes")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    open_diff(this, id, Page::Review, cx);
                })),
        );

    // Each reason starts a follow-up goal in the crew's composer.
    let sheet = v.pages.review.sheet.then(|| {
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .mt(px(12.))
            .child(text("Write a follow-up goal", 13.5, MUTE).mr(px(2.)));
        for (i, (label, why)) in [
            ("Missing test", Some("Missing a test")),
            ("Out of scope", Some("Out of scope")),
            ("Wrong approach", Some("Wrong approach")),
            ("Something else", None),
        ]
        .into_iter()
        .enumerate()
        {
            row = row.child(
                button_sm(BtnKind::Default)
                    .id(("rv-why", i))
                    .cursor_pointer()
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        ask_for_changes(this, id, why, window, cx);
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .child(row)
            .child(text(FROM_HEAD, 12.5, DIM))
    });

    let area = div()
        .id("rv-stack")
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(28.))
        .pb(px(24.))
        .child(stack)
        .child(rounds.flex_none())
        .child(acts.flex_none())
        .children(sheet.map(|s| s.flex_none()));

    let mut list = div().flex().flex_col().gap(px(2.)).mx(px(-10.));
    for (i, k) in cards.iter().enumerate() {
        let goal = k.goal;
        list = list.child(
            div()
                .id(("rv-row", i))
                .py(px(8.))
                .px(px(10.))
                .rounded(rd(9.))
                .cursor_pointer()
                .when(i == ix, |d| d.bg(mellifer_ui::selected()))
                .when(i != ix, |d| d.hover(|s| s.bg(mellifer_ui::hover())))
                .flex()
                .flex_col()
                .child(
                    text(k.title.clone(), 13.5, INK)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                )
                .child(
                    mono_text(format!("#{goal} · {} · {}", k.who, k.right), 12., DIM)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let rs = &mut this.pages.review;
                    rs.goal = Some(goal);
                    rs.sheet = false;
                    cx.notify();
                })),
        );
    }
    let key = |k: &'static str, what: &'static str| {
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(kbd(k))
            .child(text(what, 13.5, MUTE))
    };
    let aside = super::ctx("rv-aside", 320.)
        .child(
            div()
                .flex()
                .flex_col()
                .child(lab("Finished work").mb(px(8.)))
                .child(list),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(key("← →", "Step through the cards"))
                .child(key("↑", "See the changes"))
                .child(key("Esc", "Back to the cards")),
        );

    page(
        format!("{n} finished"),
        sbody().child(area).child(aside).into_any_element(),
    )
}

/// "Open pull request" for goals that have one, else "Draft a pull request".
fn pr_button(
    goal: i64,
    url: Option<String>,
    kind: BtnKind,
    cx: &mut Context<MainView>,
) -> Stateful<Div> {
    let b = button_sm(kind).id("rv-pr").cursor_pointer();
    match url {
        Some(url) => b
            .child("Open pull request")
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| open_pr(this, &url, cx))),
        None => b.child("Draft a pull request").on_click(cx.listener(
            move |this, _: &ClickEvent, window, cx| {
                crate::forms::draft_pr_for(this, goal, window, cx);
            },
        )),
    }
}

// ------------------------------------------------------------- live diff

#[derive(Debug, Clone, PartialEq, Default)]
struct FileDiff {
    path: String,
    add: usize,
    del: usize,
    /// "renamed from …", "binary file": shown over the lines.
    note: Option<String>,
    lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq)]
struct DiffLine {
    /// `'c'` context, `'m'` removed, `'p'` added, `'h'` hunk header.
    kind: char,
    no: u32,
    code: String,
}

/// `@@ -a,b +c,d @@`: (a, b, c, d).
fn hunk_header(l: &str) -> Option<(u32, u32, u32, u32)> {
    let mut w = l.strip_prefix("@@ ")?.split(' ');
    let pair = |t: &str, sign: char| -> Option<(u32, u32)> {
        let t = t.strip_prefix(sign)?;
        match t.split_once(',') {
            Some((a, n)) => Some((a.parse().ok()?, n.parse().ok()?)),
            None => Some((t.parse().ok()?, 1)),
        }
    };
    let (a, b) = pair(w.next()?, '-')?;
    let (c, d) = pair(w.next()?, '+')?;
    Some((a, b, c, d))
}

/// Read `git diff` output made with `a/` and `b/` prefixes.
fn parse_diff(out: &str) -> Vec<FileDiff> {
    // Longer lines (minified files) are cut; nobody reads past this.
    const WIDE: usize = 1000;
    let mut files: Vec<FileDiff> = Vec::new();
    // Line numbers, and how many lines the hunk still has on each side. The
    // counts tell a removed line "-- x" from a "--- a/x" file header.
    let (mut old, mut new, mut left_old, mut left_new) = (0u32, 0u32, 0u32, 0u32);
    for l in out.split('\n') {
        let l = l.strip_suffix('\r').unwrap_or(l);
        if left_old == 0 && left_new == 0 {
            if let Some(rest) = l.strip_prefix("diff --git ") {
                files.push(FileDiff {
                    // The ---/+++/rename lines below correct this if needed.
                    path: rest
                        .rsplit_once(" b/")
                        .map(|(_, p)| p)
                        .unwrap_or(rest)
                        .to_string(),
                    ..Default::default()
                });
                continue;
            }
            let Some(f) = files.last_mut() else { continue };
            if let Some((a, b, c, d)) = hunk_header(l) {
                (old, left_old, new, left_new) = (a, b, c, d);
                f.lines.push(DiffLine {
                    kind: 'h',
                    no: 0,
                    code: l.chars().take(WIDE).collect(),
                });
            } else if let Some(p) = l
                .strip_prefix("+++ b/")
                .or_else(|| l.strip_prefix("--- a/"))
                .or_else(|| l.strip_prefix("rename to "))
            {
                // git ends a name that has spaces with a tab.
                f.path = p.trim_end_matches('\t').to_string();
            } else if let Some(p) = l.strip_prefix("rename from ") {
                f.note = Some(format!("renamed from {p}"));
            } else if l.starts_with("Binary files ") {
                f.note = Some("binary file, not shown".into());
            } else if l.starts_with("deleted file") {
                f.note = Some("deleted".into());
            } else if l.starts_with("new file") {
                f.note = Some("new file".into());
            }
            continue;
        }
        let Some(f) = files.last_mut() else { continue };
        let (kind, no) = match l.as_bytes().first() {
            Some(b'+') => {
                left_new = left_new.saturating_sub(1);
                new += 1;
                f.add += 1;
                ('p', new - 1)
            }
            Some(b'-') => {
                left_old = left_old.saturating_sub(1);
                old += 1;
                f.del += 1;
                ('m', old - 1)
            }
            // "\ No newline at end of file"
            Some(b'\\') => continue,
            _ => {
                left_old = left_old.saturating_sub(1);
                left_new = left_new.saturating_sub(1);
                old += 1;
                new += 1;
                ('c', new - 1)
            }
        };
        f.lines.push(DiffLine {
            kind,
            no,
            code: l
                .get(1..)
                .unwrap_or("")
                .replace('\t', "    ")
                .chars()
                .take(WIDE)
                .collect(),
        });
    }
    files
}

/// Where the goal's work starts, from `git log --first-parent` lines of
/// `<sha>\t<subject>`, newest first: the commit under the oldest merge of one
/// of its task runs ("Merge task #<run>: …", see the daemon's merge.rs).
fn base_from_log(log: &str, runs: &[i64]) -> Option<String> {
    let lines: Vec<(&str, &str)> = log.lines().filter_map(|l| l.split_once('\t')).collect();
    let last = lines.iter().rposition(|(_, subject)| {
        subject
            .strip_prefix("Merge task #")
            .and_then(|r| r.split(':').next())
            .and_then(|id| id.parse::<i64>().ok())
            .is_some_and(|id| runs.contains(&id))
    })?;
    lines.get(last + 1).map(|(sha, _)| sha.to_string())
}

/// What the goal's branch changed, read from the crew's repository. Runs
/// git a few times, so call it off the UI thread.
fn load_diff(repo: &Path, branch: &str, runs: &[i64]) -> Result<Vec<FileDiff>, String> {
    if !repo.is_dir() {
        return Err(format!("{} isn't there any more.", repo.display()));
    }
    let git = |args: &[&str]| {
        let all: Vec<&str> = mellifer_worktree::HARDENED
            .iter()
            .chain(args)
            .copied()
            .collect();
        mellifer_worktree::run_git(repo, &all)
    };
    let commit = |r: String| {
        git(&[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{r}^{{commit}}"),
        ])
    };
    let tip = match commit(format!("refs/heads/{branch}")) {
        Ok(t) => t,
        Err(mellifer_worktree::Error::Spawn(e)) => return Err(format!("Could not run git: {e}")),
        // Deleted here, but maybe still on the remote as last fetched.
        Err(_) => commit(format!("refs/remotes/origin/{branch}")).map_err(|_| {
            format!(
                "Branch {branch} isn't in {} any more. It may have been deleted after merging.",
                repo.display()
            )
        })?,
    };
    let log = git(&[
        "log",
        "--first-parent",
        "-n",
        "500",
        "--format=%H%x09%s",
        &tip,
    ])
    .map_err(|e| e.to_string())?;
    let base = match base_from_log(&log, runs) {
        Some(b) => b,
        None => git(&["merge-base", "HEAD", &tip]).map_err(|e| e.to_string())?,
    };
    git(&[
        "-c",
        "core.quotePath=false",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--find-renames",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        &base,
        &tip,
        "--",
    ])
    .map(|o| parse_diff(&o))
    .map_err(|e| e.to_string())
}

/// Live: open goal `id`'s diff over the page `from`.
pub(crate) fn open_diff(v: &mut MainView, id: i64, from: Page, cx: &mut Context<MainView>) {
    // The repository is on the box, and only the service there reads it.
    if crate::home::here().is_some() {
        return super::changes::open_goal(v, id, cx);
    }
    let found = v.model.live.as_deref().and_then(|st| {
        let (cv, gv) = find_goal(st, id)?;
        Some((
            cv.crew.name.clone(),
            cv.crew.repo.clone(),
            gv.goal.branch.clone()?,
            clip(&gv.goal.text, 140),
            gv.runs.iter().map(|r| r.id).collect::<Vec<_>>(),
        ))
    });
    let Some((crew, repo, branch, title, runs)) = found else {
        crate::toast::error(v, format!("Goal #{id} has no branch to show"));
        cx.notify();
        return;
    };
    close_any(v);
    // The crew's report on the goal is in its chat.
    v.backend.send(Command::Rpc {
        tag: report_tag(id),
        method: method::CHAT_LIST.into(),
        params: serde_json::json!({"crew": crew, "after_id": 0, "limit": 5000}),
    });
    v.pages.review.open = Some(Open {
        goal: id,
        crew,
        repo,
        branch,
        title,
        runs,
        from,
        file: 0,
        load: Load::Busy,
        seq: 0,
    });
    start_load(v, cx);
}

/// Read the open diff in the background.
fn start_load(v: &mut MainView, cx: &mut Context<MainView>) {
    let rs = &mut v.pages.review;
    rs.loads += 1;
    let seq = rs.loads;
    let Some(o) = &mut rs.open else { return };
    o.seq = seq;
    o.load = Load::Busy;
    let (repo, branch, runs) = (o.repo.clone(), o.branch.clone(), o.runs.clone());
    cx.spawn(async move |this, cx| {
        let r = cx
            .background_executor()
            .spawn(async move { load_diff(&repo, &branch, &runs) })
            .await;
        let _ = this.update(cx, |this, cx| {
            if let Some(o) = &mut this.pages.review.open
                && o.seq == seq
            {
                o.load = match r {
                    Ok(f) => Load::Ready(Arc::new(f)),
                    Err(e) => Load::Failed(e),
                };
                cx.notify();
            }
        });
    })
    .detach();
    cx.notify();
}

/// Close the diff opened from `page`. True if there was one.
pub(super) fn close_diff(v: &mut MainView, page: Page) -> bool {
    let ours = v.pages.review.open.as_ref().is_some_and(|o| o.from == page);
    if ours {
        close_any(v);
    }
    ours
}

fn close_any(v: &mut MainView) {
    if let Some(o) = v.pages.review.open.take() {
        v.backend.clear_reply(&report_tag(o.goal));
    }
}

fn report_tag(goal: i64) -> String {
    format!("review:report:{goal}")
}

/// The lead's last message about goal `id` in the crew's chat: whether the
/// tests ran and passed, and why there is no pull request.
fn report(chat: &[CheckIn], id: i64) -> Option<String> {
    chat.iter()
        .rev()
        .find(|m| m.goal_id == Some(id) && m.author == Author::Lead)
        .map(|m| m.text.trim().to_string())
}

/// The open diff, when it was opened from `page`: files on the left, the
/// code, and the goal's proof on the right (`#dview`).
pub(super) fn diff_page(
    v: &MainView,
    page: Page,
    cx: &mut Context<MainView>,
) -> Option<AnyElement> {
    let o = v.pages.review.open.as_ref().filter(|o| o.from == page)?;
    let id = o.goal;
    let gv = v
        .model
        .live
        .as_deref()
        .and_then(|st| find_goal(st, id))
        .map(|(_, g)| g);

    let branch = o.branch.clone();
    let head = super::top_row()
        .child(
            button_sm(BtnKind::Ghost)
                .id("ld-back")
                .flex_none()
                .cursor_pointer()
                .child(if page == Page::Ship {
                    "← Ship"
                } else {
                    "← Review"
                })
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    close_any(this);
                    cx.notify();
                })),
        )
        .child(
            mono_text(format!("#{id}"), 17., INK)
                .font_weight(FontWeight::SEMIBOLD)
                .flex_none(),
        )
        .child(
            text(o.title.clone(), 14., MUTE)
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis(),
        )
        .child(super::drag_space())
        .child(
            mono_text(o.crew.clone(), 12.5, MUTE)
                .flex_none()
                .whitespace_nowrap(),
        )
        .child(
            button_sm(BtnKind::Default)
                .id("ld-copy")
                .flex_none()
                .cursor_pointer()
                .child("Copy branch name")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(branch.clone()));
                    crate::toast::push(this, format!("Copied {branch}"));
                    cx.notify();
                })),
        );

    let centre = |d: Div| {
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .child(d)
    };
    let (body, sum) = match &o.load {
        Load::Busy => (
            centre(text("Reading the changes…", 14., MUTE)).into_any_element(),
            String::new(),
        ),
        Load::Failed(e) => (
            centre(
                text(e.clone(), 14., RED)
                    .max_w(px(460.))
                    .text_center()
                    .line_height(ts(22.)),
            )
            .child(
                button_sm(BtnKind::Default)
                    .id("ld-retry")
                    .cursor_pointer()
                    .child("Try again")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| start_load(this, cx))),
            )
            .into_any_element(),
            "Could not read the changes".into(),
        ),
        Load::Ready(files) if files.is_empty() => (
            centre(text("This branch changes no files.", 14., MUTE)).into_any_element(),
            "No changes".into(),
        ),
        Load::Ready(files) => {
            let fi = o.file.min(files.len() - 1);
            let (a, d) = files.iter().fold((0, 0), |t, f| (t.0 + f.add, t.1 + f.del));
            (
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .child(file_nav(files, fi, cx))
                    .child(code_view(files, fi))
                    .into_any_element(),
                format!("{} · +{a} −{d}", count_files(files.len())),
            )
        }
    };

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
        .child(text(sum, 13.5, MUTE))
        .child(div().flex_1())
        .when(gv.is_some(), |d| {
            d.child(
                button_sm(BtnKind::Default)
                    .id("ld-ask")
                    .cursor_pointer()
                    .child("Ask for changes")
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        ask_for_changes(this, id, None, window, cx);
                    })),
            )
        })
        .children(
            // A goal still being worked on gets its pull request at the end.
            gv.filter(|g| g.goal.pr_url.is_some() || g.goal.status == GoalStatus::Done)
                .map(|g| pr_button(id, g.goal.pr_url.clone(), BtnKind::Primary, cx)),
        );

    Some(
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
                    .child(body)
                    .children(gv.map(|g| proof(v, g, cx))),
            )
            .child(tray)
            .into_any_element(),
    )
}

fn count_files(n: usize) -> String {
    format!("{n} file{}", if n == 1 { "" } else { "s" })
}

/// `.dfiles`: the changed files.
fn file_nav(files: &[FileDiff], on: usize, cx: &mut Context<MainView>) -> Stateful<Div> {
    let mut nav = div()
        .id("ld-files")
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
            lab(count_files(files.len()))
                .flex_none()
                .px(px(8.))
                .pb(px(8.)),
        );
    for (i, f) in files.iter().enumerate() {
        let name = f.path.rsplit('/').next().unwrap_or(&f.path).to_string();
        nav = nav.child(
            div()
                .id(("ld-f", i))
                .flex_none()
                .flex()
                .gap(px(8.))
                .py(px(7.))
                .px(px(8.))
                .rounded(rd(7.))
                .cursor_pointer()
                .when(i == on, |d| d.bg(mellifer_ui::selected()))
                .when(i != on, |d| d.hover(|s| s.bg(mellifer_ui::hover())))
                .child(
                    mono_text(name, 12.5, if i == on { INK } else { INK2 })
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                )
                .child(
                    mono_text(format!("+{} −{}", f.add, f.del), 12.5, DIM)
                        .flex_none()
                        .whitespace_nowrap(),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(o) = &mut this.pages.review.open {
                        o.file = i;
                    }
                    cx.notify();
                })),
        );
    }
    nav
}

/// `.dcode`: one file's lines. Only the visible ones are laid out.
fn code_view(files: &Arc<Vec<FileDiff>>, fi: usize) -> Div {
    let f = &files[fi];
    let title = match &f.note {
        Some(n) => format!("{} · {n}", f.path),
        None => f.path.clone(),
    };
    let widest = (0..f.lines.len()).max_by_key(|i| f.lines[*i].code.len());
    let all = files.clone();
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .py(px(10.))
        .flex()
        .flex_col()
        .child(
            mono_text(title, 12.5, MUTE)
                .flex_none()
                .pt(px(4.))
                .px(px(20.))
                .pb(px(10.)),
        )
        .child(if f.lines.is_empty() {
            text("No lines to show.", 13.5, DIM)
                .px(px(20.))
                .into_any_element()
        } else {
            uniform_list(("ld-code", fi), f.lines.len(), move |range, _, _| {
                range.map(|i| diff_row(&all[fi].lines[i])).collect()
            })
            .with_width_from_item(widest)
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
            .flex_1()
            .min_h_0()
            .into_any_element()
        })
}

fn diff_row(l: &DiffLine) -> Div {
    let row = div().h(px(22.)).flex().items_center().whitespace_nowrap();
    let (bg, sign, tint) = match l.kind {
        'h' => {
            return row
                .bg(c(RAI))
                .child(mono_text(l.code.clone(), 12.5, DIM).pl(px(20.)));
        }
        'p' => (Some(ca(GREEN, 0.07)), "+", GREEN),
        'm' => (Some(ca(RED, 0.07)), "−", RED),
        _ => (None, " ", DIM),
    };
    row.when_some(bg, |d, b| d.bg(b))
        .child(
            mono_text(l.no.to_string(), 13., DIM)
                .w(px(54.))
                .flex_none()
                .pr(px(14.))
                .flex()
                .justify_end(),
        )
        .child(mono_text(sign, 13., tint).w(px(18.)).flex_none())
        .child(mono_text(l.code.clone(), 13., INK).flex_none())
}

/// `aside.proof`: what the goal asked for, the crew's report, and its tasks.
fn proof(v: &MainView, gv: &GoalView, cx: &mut Context<MainView>) -> Stateful<Div> {
    let g = &gv.goal;
    let part = |t: &'static str, b: AnyElement| {
        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(lab(t).mb(px(6.)))
            .child(b)
    };
    let para = |t: String, col: u32| text(t, 13.5, col).line_height(ts(20.)).into_any_element();
    let said = match v.model.replies.get(&report_tag(g.id)) {
        Some(Reply::Ok(j)) => {
            let chat: Vec<CheckIn> = serde_json::from_value(j.clone()).unwrap_or_default();
            match report(&chat, g.id) {
                Some(t) => para(t, INK2),
                None => para("The crew hasn't reported on this goal yet.".into(), MUTE),
            }
        }
        Some(Reply::Err(e)) => para(format!("Could not read the crew's report: {e}"), RED),
        _ => para("Reading the crew's report…".into(), MUTE),
    };
    let mut tasks = div().flex().flex_col().gap(px(6.));
    for r in gv.runs.iter().filter(|r| r.kind == RunKind::Worker) {
        let (label, tone) = match r.status {
            RunStatus::Queued => ("Queued", Tone::Mute),
            RunStatus::Running => ("Running", Tone::Amb),
            RunStatus::Succeeded => ("Done", Tone::Sage),
            RunStatus::Stopped => ("Stopped", Tone::Mute),
            RunStatus::Failed => ("Failed", Tone::Red),
        };
        let key = format!("run:{}", r.id);
        tasks = tasks.child(
            div()
                .id(("ld-run", r.id as usize))
                .flex()
                .items_center()
                .gap(px(10.))
                .py(px(8.))
                .px(px(10.))
                .rounded(rd(10.))
                .border_1()
                .border_color(c(LINE))
                .cursor_pointer()
                .hover(|s| s.border_color(c(LINE2)).bg(mellifer_ui::hover()))
                .child(pill_tone(label, tone).flex_none())
                .child(
                    text(r.title.clone(), 13., INK)
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                )
                .children(
                    crate::agents::cost(r.agent, r.cost_usd)
                        .map(|t| mono_text(t, 12., DIM).flex_none()),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.go(Page::Session, cx);
                    this.select(key.clone(), cx);
                })),
        );
    }
    div()
        .id("ld-proof")
        .w(px(340.))
        .flex_none()
        .h_full()
        .overflow_y_scroll()
        .border_l_1()
        .border_color(c(LINE))
        .p(px(18.))
        .flex()
        .flex_col()
        .gap(px(18.))
        .child(part("Goal", para(g.text.clone(), INK)))
        .when_some(g.done_when.clone(), |d, t| {
            d.child(part("Done when", para(t, INK2)))
        })
        .child(part("Crew's report", said))
        .child(part("Tasks", tasks.into_any_element()))
        .child(part(
            "Spent",
            mono_text(
                format!("{} of {}", usd(g.spent_usd), usd(g.budget_usd)),
                13.5,
                INK,
            )
            .into_any_element(),
        ))
        .when_some(g.plan_summary.clone(), |d, t| {
            d.child(part("Plan", para(t, INK2)))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::{Crew, Goal};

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
    fn the_front_card_follows_its_goal() {
        let mut st = status(vec![
            goal(1, GoalStatus::Done, None, 10),
            goal(2, GoalStatus::Done, None, 20),
        ]);
        assert_eq!(front_ix(None, &live_cards(&st)), 0);
        assert_eq!(front_ix(Some(1), &live_cards(&st)), 1);
        // Newer work doesn't swap the card being read.
        st.crews[0].goals.push(goal(3, GoalStatus::Done, None, 30));
        assert_eq!(front_ix(Some(1), &live_cards(&st)), 2);
        assert_eq!(front_ix(Some(99), &live_cards(&st)), 0);
    }

    #[test]
    fn follow_ups_are_goals() {
        let t = follow_up(4, Some("mellifer/goal-4-x"), Some("Missing a test"));
        assert_eq!(
            t,
            "/goal Follow up on goal #4 (its work is on branch mellifer/goal-4-x): Missing a test. "
        );
        assert!(matches!(
            mellifer_core::parse_chat(&t),
            mellifer_core::ChatCommand::Goal { .. }
        ));
    }

    #[test]
    fn clips_to_one_line() {
        assert_eq!(clip("a\n  b", 10), "a b");
        assert_eq!(clip("héllo wörld", 7), "héllo…");
    }

    #[test]
    fn reads_a_git_diff() {
        let out = "\
diff --git a/src/a.rs b/src/a.rs
index 1..2 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -4,3 +4,3 @@ fn x() {
 ctx
--- old
+\tnew
 end
\\ No newline at end of file
diff --git a/old name.txt b/new name.txt
similarity index 100%
rename from old name.txt
rename to new name.txt
diff --git a/i.png b/i.png
new file mode 100644
Binary files /dev/null and b/i.png differ
diff --git a/gone b/gone
deleted file mode 100644
--- a/gone
+++ /dev/null
@@ -1 +0,0 @@
-bye";
        let f = parse_diff(out);
        let paths: Vec<&str> = f.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["src/a.rs", "new name.txt", "i.png", "gone"]);
        assert_eq!((f[0].add, f[0].del), (1, 1));
        let l: Vec<(char, u32, &str)> = f[0]
            .lines
            .iter()
            .map(|l| (l.kind, l.no, l.code.as_str()))
            .collect();
        assert_eq!(
            l,
            [
                ('h', 0, "@@ -4,3 +4,3 @@ fn x() {"),
                ('c', 4, "ctx"),
                ('m', 5, "-- old"),
                ('p', 5, "    new"),
                ('c', 6, "end"),
            ]
        );
        assert_eq!(f[1].note.as_deref(), Some("renamed from old name.txt"));
        assert_eq!(f[2].note.as_deref(), Some("binary file, not shown"));
        assert_eq!((f[3].add, f[3].del), (0, 1));
        assert!(parse_diff("").is_empty());
    }

    #[test]
    fn the_base_is_under_the_goals_own_merges() {
        let log = "e\tfix typo by hand\nd\tMerge task #9: b\nc\tMerge task #8: a\n\
                   b\tMerge task #3: other goal\na\tinit";
        assert_eq!(base_from_log(log, &[7, 8, 9]).as_deref(), Some("b"));
        assert_eq!(base_from_log(log, &[1]), None);
    }

    /// The diff stays readable after the branch was merged into main.
    #[test]
    fn diffs_a_goal_branch() {
        let repo = std::env::temp_dir().join(format!("mellifer-review-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        let git = |a: &[&str]| {
            let mut all = vec![
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
            ];
            all.extend(a);
            mellifer_worktree::run_git(&repo, &all).unwrap()
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "init"]);
        git(&["checkout", "-q", "-b", "task"]);
        std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
        git(&["commit", "-qam", "work"]);
        git(&["checkout", "-q", "-b", "mellifer/goal-1", "main"]);
        git(&[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            "Merge task #5: work",
            "task",
        ]);
        git(&["checkout", "-q", "main"]);
        let read = || load_diff(&repo, "mellifer/goal-1", &[5]).unwrap();
        assert_eq!((read()[0].path.as_str(), read()[0].add), ("a.txt", 1));
        git(&["merge", "-q", "mellifer/goal-1"]);
        assert_eq!(read().len(), 1);
        let e = load_diff(&repo, "gone", &[]).unwrap_err();
        assert!(e.contains("Branch gone isn't in"), "{e}");
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn the_report_is_the_leads_last_word_on_the_goal() {
        let say = |id, goal, author, text: &str| CheckIn {
            id,
            crew_id: 1,
            goal_id: Some(goal),
            author,
            text: text.into(),
            at: 0,
        };
        let chat = [
            say(1, 4, Author::Lead, "Merging."),
            say(2, 4, Author::Lead, "Ready. Tests passed.\n"),
            say(3, 4, Author::Crew, "Paused."),
            say(4, 5, Author::Lead, "Other."),
        ];
        assert_eq!(report(&chat, 4).as_deref(), Some("Ready. Tests passed."));
        assert_eq!(report(&chat, 6), None);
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
