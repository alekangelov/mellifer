//! The tasks page: issues from GitHub, Linear and Slack in one list, with
//! the selected one on the right. Reference:
//! docs/screenshots/prototype-tasks.png (`#v-tasks`, `renderTasks()`).
//!
//! Mellifer has no GitHub, Linear or Slack integration yet, so live mode
//! keeps the header and shows an honest empty state.

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, HighlightStyle, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, StyledText, div,
    prelude::FluentBuilder, px,
};
use mellifer_ui::{BtnKind, SANS, Tone, button, c, color::*, mono_text, pill_tone, text};

use super::{ctx, empty, lab, rank, sbody, seg, top};
use crate::view::MainView;

/// UI state: the source filter (0 all, 1 GitHub, 2 Linear, 3 Slack) and the
/// selected issue's id.
#[derive(Default)]
pub struct State {
    filter: usize,
    selected: Option<&'static str>,
    /// The bot picked in "Hand to bot", an index into `BOTS`.
    bot: usize,
    /// Issues handed to a bot this session (demo): (issue id, bot).
    handed: Vec<(&'static str, usize)>,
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
            Src::Gh => 0x1C1C22,
            Src::Ln => 0x1D1C26,
            Src::Sl => 0x221C21,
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
    button(BtnKind::Primary)
        .id("tasks-new")
        .cursor_pointer()
        .child("New agent")
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            crate::forms::new_agent(this, None, window, cx);
        }))
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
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

    if !v.model.demo {
        return div()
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
            .child(empty(
                "No tasks synced",
                "Connect GitHub, Linear or Slack to see issues here. Not in this build yet.",
            ))
            .into_any_element();
    }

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

/// `.tile`: 26px source badge.
fn tile(src: Src) -> Div {
    div()
        .size(px(26.))
        .flex_none()
        .rounded(px(7.))
        .border_1()
        .border_color(c(LINE2))
        .bg(c(src.tile_bg()))
        .flex()
        .items_center()
        .justify_center()
        .child(
            mono_text(src.short(), 10.5, INK2)
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(px(12.)),
        )
}

/// `.lbl`: small mono label chip.
fn lbl(t: &'static str) -> Div {
    div()
        .ml(px(6.))
        .px(px(6.))
        .rounded(px(5.))
        .border_1()
        .border_color(c(LINE2))
        .child(mono_text(t, 11.5, MUTE).line_height(px(16.)))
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
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .py(px(12.))
        .px(px(14.))
        .rounded(px(12.))
        .border_1()
        .cursor_pointer()
        .when(on, |d| d.bg(c(0x1F1F1D)).border_color(c(BORDER_HOLD)))
        .when(!on, |d| {
            d.bg(c(RAI))
                .border_color(gpui::transparent_black())
                .hover(|s| s.border_color(c(LINE2)))
        })
        .child(tile(i.src))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    text(i.title, 14.5, INK)
                        .font_weight(FontWeight::MEDIUM)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                )
                .child(meta),
        )
        .child(i.st.pill())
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
                .line_height(px(24.))
                .font_weight(FontWeight::SEMIBOLD),
        )
        .when(!i.body.is_empty(), |d| {
            d.child(text(i.body, 14., INK2).line_height(px(22.)))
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
                        .font_family(SANS)
                        .text_size(px(14.))
                        .line_height(px(22.))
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
}
