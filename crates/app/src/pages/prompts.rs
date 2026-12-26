//! Saved prompts: messages to use again, from `/` in the message box, the
//! palette, or here.

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, div,
};
use mellifer_core::library::{Prompt, blanks};
use mellifer_protocol::library::method;
use mellifer_ui::{BtnKind, button_sm, c, color::*, icon, px, rd, text};
use serde_json::json;

use super::{empty_with, rank, top};
use crate::library_sheets as sheets;
use crate::view::{MainView, clipped, tip};

fn new_button(kind: BtnKind, cx: &mut Context<MainView>) -> gpui::Stateful<Div> {
    button_sm(kind)
        .id("new-prompt")
        .cursor_pointer()
        .child("New prompt")
        .on_click(cx.listener(|v, _: &ClickEvent, window, cx| {
            sheets::prompt(v, Prompt::default(), window, cx);
        }))
}

pub fn tool(id: (&'static str, usize), name: &'static str, t: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .size(px(28.))
        .rounded(rd(7.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(mellifer_ui::hover()))
        .child(icon(name, 14., MUTE))
        .tooltip(tip(t))
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let all = v.library().map_or(&[][..], |l| &l.prompts);
    if all.is_empty() {
        let none = empty_with(
            "No saved prompts",
            "Save a message you send often. Type / in the message box to use it, with blanks for \
             what changes.",
            new_button(BtnKind::Primary, cx),
        );
        return div()
            .size_full()
            .flex()
            .flex_col()
            .child(top("Prompts", None, div()))
            .child(none)
            .into_any_element();
    }
    let mut list = div().flex().flex_col();
    for p in all {
        let n = p.id as usize;
        let (id, edit, old) = (p.id, p.clone(), p.clone());
        let place = p
            .project_id
            .map_or("Every project".into(), |id| v.project_name(id));
        let first = p.text.lines().find(|l| !l.trim().is_empty());
        let blanks = blanks(&p.text).len();
        let about = match blanks {
            0 => place,
            1 => format!("1 blank · {place}"),
            n => format!("{n} blanks · {place}"),
        };
        list = list.child(
            div()
                .id(("prompt", n))
                .py(px(10.))
                .px(px(12.))
                .rounded(rd(9.))
                .flex()
                .items_center()
                .gap(px(14.))
                .cursor_pointer()
                .hover(|s| s.bg(mellifer_ui::hover()))
                .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| {
                    v.use_prompt(id, window, cx);
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            text(format!("/{}", p.name), 14., INK).font_weight(FontWeight::MEDIUM),
                        )
                        .child(clipped(text(first.unwrap_or("").to_string(), 13., MUTE))),
                )
                .child(text(about, 12.5, DIM).flex_none())
                .child(
                    tool(("prompt-edit", n), "pencil", "Edit").on_click(cx.listener(
                        move |v, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            sheets::prompt(v, edit.clone(), window, cx);
                        },
                    )),
                )
                .child(
                    tool(("prompt-del", n), "trash", "Delete").on_click(cx.listener(
                        move |v, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            delete(v, old.clone(), cx);
                        },
                    )),
                ),
        );
        list = list.child(div().h(px(1.)).mx(px(12.)).bg(c(LINE)));
    }
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(top("Prompts", None, new_button(BtnKind::Default, cx)))
        .child(rank("prompts").child(list.w_full().max_w(px(860.)).mx_auto()))
        .into_any_element()
}

/// Gone at once; Undo writes it again.
fn delete(v: &mut MainView, old: Prompt, cx: &mut Context<MainView>) {
    v.act(
        method::PROMPT_REMOVE,
        json!({"id": old.id}),
        "library",
        |_| None,
        cx,
    );
    let text = format!("Deleted /{}", old.name);
    let back = Prompt { id: 0, ..old };
    let undo = move |v: &mut MainView| {
        let said = Box::new(|_: &serde_json::Value| None);
        v.start_act(method::PROMPT_SAVE, json!(back), "library", said, None);
    };
    crate::toast::push_undo(v, text, std::rc::Rc::new(undo));
}
