//! Schedules: prompts sent by the clock, in one list.

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use mellifer_core::library::Schedule;
use mellifer_core::usd;
use mellifer_protocol::library::method;
use mellifer_ui::{BtnKind, button_sm, c, color::*, dot, px, text};
use serde_json::json;

use super::prompts::tool;
use super::{empty_with, para, rank, top};
use crate::library::chat_mark;
use crate::library_sheets::{self as sheets, moment, now, switch, when_text};
use crate::projects::session_key;
use crate::view::{MainView, clipped};

const MISSED: &str = "If a time was missed, it is sent once when Mellifer is back. Three \
                      failures in a row turn a schedule off.";

fn when() -> String {
    let when = match crate::home::here() {
        Some(b) => format!("They are sent on {b}, also while this computer is off."),
        None => "They are sent while this computer is on and awake, also with this window \
                 closed."
            .into(),
    };
    format!("{when} {MISSED}")
}

fn new_button(kind: BtnKind, cx: &mut Context<MainView>) -> gpui::Stateful<Div> {
    button_sm(kind)
        .id("new-schedule")
        .cursor_pointer()
        .child("New schedule")
        .on_click(cx.listener(|v, _: &ClickEvent, window, cx| {
            sheets::schedule(v, None, window, cx);
        }))
}

/// What happens next, or happened last.
fn state(s: &Schedule, now: i64) -> (String, u32) {
    if s.running {
        return ("Answering now".into(), INK2);
    }
    if s.paused {
        return match &s.note {
            Some(n) if s.failures > 0 => (n.clone(), RED),
            Some(n) => (n.clone(), AMB),
            None => ("Paused".into(), DIM),
        };
    }
    let next = match s.next_at {
        Some(at) => format!("Next {}", moment(at, now)),
        None => "Done".into(),
    };
    match &s.note {
        Some(n) => (format!("{next}. {n}"), AMB),
        None => (next, MUTE),
    }
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let all = v.library().map_or(&[][..], |l| &l.schedules);
    let page = div().size_full().flex().flex_col();
    if all.is_empty() {
        let none = empty_with(
            "Nothing scheduled",
            "Send a prompt to a project at a time, or on repeat. Each one is a new chat.",
            new_button(BtnKind::Primary, cx),
        );
        return page
            .child(top("Schedules", None, div()))
            .child(none)
            .into_any_element();
    }
    let now = now();
    let mut list = div().flex().flex_col();
    for s in all {
        let n = s.id as usize;
        let (id, on, edit) = (s.id, !s.paused, s.clone());
        let (said, tone) = state(s, now);
        let spent = match (s.kind, s.cap_usd) {
            (k, _) if !k.agent().is_some_and(crate::agents::reports_cost) => String::new(),
            (_, Some(cap)) => format!("{} of {}", usd(s.spent_usd), usd(cap)),
            (_, None) if s.spent_usd > 0. => usd(s.spent_usd),
            _ => String::new(),
        };
        let place = format!("{} · {}", when_text(&s.when), v.project_name(s.project_id));
        let last = s.last_session.map(|id| session_key(id, s.kind));
        let last = last.filter(|k| crate::library::chat_of(v, k).is_some());
        // A single time that has passed can't be switched on again.
        let over = s.next_at.is_none() && !s.paused;
        list = list.child(
            div()
                .py(px(12.))
                .flex()
                .items_center()
                .gap(px(14.))
                .border_b_1()
                .border_color(c(LINE))
                .child(div().w(px(22.)).flex_none().map(|d| {
                    if s.running {
                        d.child(dot(mellifer_ui::Dot::Working))
                    } else {
                        d.child(chat_mark(s.kind))
                    }
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            clipped(text(s.name.clone(), 14., INK)).font_weight(FontWeight::MEDIUM),
                        )
                        .child(clipped(text(place, 13., MUTE)))
                        .child(text(said, 13., tone)),
                )
                .child(text(spent, 12.5, DIM).flex_none())
                .when_some(last, |d, key| {
                    d.child(
                        button_sm(BtnKind::Ghost)
                            .id(("sched-last", n))
                            .cursor_pointer()
                            .text_color(c(INK2))
                            .child("Last answer")
                            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                                v.jump_to(key.clone(), None, cx);
                            })),
                    )
                })
                .when(!s.running, |d| {
                    d.child(
                        button_sm(BtnKind::Ghost)
                            .id(("sched-run", n))
                            .cursor_pointer()
                            .text_color(c(INK2))
                            .child("Send now")
                            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                                act(v, method::SCHEDULE_RUN, json!({"id": id}), cx);
                            })),
                    )
                })
                .child(
                    tool(("sched-edit", n), "pencil", "Edit").on_click(cx.listener(
                        move |v, _: &ClickEvent, window, cx| {
                            sheets::schedule(v, Some(edit.clone()), window, cx);
                        },
                    )),
                )
                .child(
                    tool(("sched-del", n), "trash", "Delete").on_click(cx.listener(
                        move |v, _: &ClickEvent, _, cx| {
                            act(v, method::SCHEDULE_REMOVE, json!({"id": id}), cx);
                        },
                    )),
                )
                .when(!over, |d| {
                    d.child(switch(("sched-on", n), on, cx, move |v, cx| {
                        let p = json!({"id": id, "paused": on});
                        act(v, method::SCHEDULE_PAUSE, p, cx);
                    }))
                }),
        );
    }
    let col = div()
        .w_full()
        .max_w(px(920.))
        .mx_auto()
        .child(para(when(), MUTE).mb(px(10.)))
        .child(list);
    page.child(top("Schedules", None, new_button(BtnKind::Default, cx)))
        .child(rank("schedules").child(col))
        .into_any_element()
}

fn act(
    v: &mut MainView,
    method: &'static str,
    params: serde_json::Value,
    cx: &mut Context<MainView>,
) {
    v.act(method, params, "library", |_| None, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_schedule_says_why_it_is_off() {
        let mut s: Schedule = serde_json::from_value(json!({
            "project_id": 1, "name": "x", "prompt": "y", "kind": "claude",
            "when": {"on": "every", "minutes": 60}, "next_at": 60,
        }))
        .unwrap();
        assert!(state(&s, 0).0.starts_with("Next "));
        s.paused = true;
        assert_eq!(state(&s, 0).0, "Paused");
        s.note = Some("Off after 3 failures in a row: x".into());
        s.failures = 3;
        assert_eq!(state(&s, 0), (s.note.clone().unwrap(), RED));
        s.running = true;
        assert_eq!(state(&s, 0).0, "Answering now");
    }
}
