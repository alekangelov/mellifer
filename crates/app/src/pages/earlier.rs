//! Chats that were brought in from Claude and Codex. The latest are in the
//! sidebar as well; the rest only here and in the search.

use gpui::{
    AnyElement, ClickEvent, Context, Div, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use mellifer_core::Id;
use mellifer_protocol::start::{Earlier, Elsewhere, Open, method};
use mellifer_ui::{BtnKind, button_sm, color::*, dn, px, rd, text};
use serde_json::json;

use super::{Page, empty, start, top};
use crate::library::chat_mark;
use crate::library_sheets::{moment, now};
use crate::model::SessionView;
use crate::projects::session_key;
use crate::view::{MainView, clipped};

#[derive(Default)]
pub struct State {
    list: Option<Vec<Earlier>>,
    /// Only of this project.
    of: Option<Id>,
    /// Asked once before the copies are deleted.
    sure: bool,
}

const LIST: &str = "earlier-list";

pub(crate) fn open(v: &mut MainView, of: Option<Id>, cx: &mut Context<MainView>) {
    v.pages.earlier = State {
        of,
        ..Default::default()
    };
    v.go(Page::Earlier, cx);
    load(v, cx);
}

fn load(v: &mut MainView, cx: &mut Context<MainView>) {
    v.act_then(
        method::LIST,
        json!({"project_id": v.pages.earlier.of, "limit": 1000}),
        LIST,
        None,
        |v, a, _, cx| {
            v.pages.earlier.list = serde_json::from_value(a.clone()).ok();
            cx.notify();
        },
        cx,
    );
}

/// How many chats of the agents themselves are here.
pub(crate) fn count(v: &MainView, of: Option<Id>) -> u32 {
    let Some(f) = v.model.fleet.as_deref() else {
        return 0;
    };
    let all = f.history.projects.iter();
    all.filter(|(p, _)| of.is_none_or(|o| o == **p))
        .map(|(_, n)| n)
        .sum()
}

/// Show a chat that may not be in the sidebar yet, at `seq` of it.
pub(crate) fn show(v: &mut MainView, id: Id, seq: Option<i64>, cx: &mut Context<MainView>) {
    v.act_then(
        method::OPEN,
        json!({"id": id}),
        "earlier-open",
        None,
        move |v, s, _, cx| {
            let Ok(s) = serde_json::from_value::<mellifer_core::Session>(s.clone()) else {
                return;
            };
            v.jump_to(session_key(s.id, s.kind), seq, cx);
            check(v, id, cx);
        },
        cx,
    );
}

/// Say it when another window has this chat open, before anything is written.
pub(crate) fn check(v: &mut MainView, id: Id, cx: &mut Context<MainView>) {
    let of = |f: &crate::model::Fleet| {
        let p = f
            .projects
            .iter()
            .find(|p| p.sessions.iter().any(|s| s.id == id));
        // Not in the list yet: it was brought in.
        p.is_none_or(|p| f.history.projects.contains_key(&p.project.id))
    };
    if !v.model.fleet.as_deref().is_some_and(of) {
        return;
    }
    let ask = json!({"id": id});
    let quiet = crate::composer::QUIET;
    v.act_then(
        method::ELSEWHERE,
        ask,
        quiet,
        None,
        move |v, a, _, cx| {
            let e: Elsewhere = serde_json::from_value(a.clone()).unwrap_or_default();
            let here = v.model.selected.as_deref() == Some(&format!("chat:{id}"));
            match e.open {
                Open::Yes if here => v.composer_err = Some(e.text),
                Open::Maybe if here => crate::toast::push(v, e.text),
                _ => return,
            }
            cx.notify();
        },
        cx,
    );
}

/// Below the message that another window has the chat open: the way that is
/// left without closing it there.
pub(crate) fn new_chat_from_here(
    v: &MainView,
    s: &SessionView,
    cx: &mut Context<MainView>,
) -> Option<Div> {
    let said = v.composer_err.as_ref()?;
    // As the service says it.
    if !said.contains("in another window") {
        return None;
    }
    let (_, chat) = v.model.cur_project()?;
    let (id, seq) = (chat?.id, *s.seqs.last()?);
    let b = button_sm(BtnKind::Default)
        .id("branch-instead")
        .cursor_pointer()
        .child("New chat from here")
        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| v.branch_chat(id, seq, cx)));
    Some(div().flex().child(b))
}

fn take_out(v: &mut MainView, cx: &mut Context<MainView>) {
    if !std::mem::replace(&mut v.pages.earlier.sure, true) {
        cx.notify();
        return;
    }
    v.act_then(
        method::TAKE_OUT,
        json!({"project_id": v.pages.earlier.of}),
        LIST,
        None,
        |v, a, _, cx| {
            let n = a.as_u64().unwrap_or_default();
            crate::toast::push(v, format!("Took {n} chats out again"));
            v.pages.earlier.sure = false;
            load(v, cx);
        },
        cx,
    );
}

fn head(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let small = |id: &'static str, kind, label: &'static str| {
        button_sm(kind).id(id).cursor_pointer().child(label)
    };
    let st = &v.pages.earlier;
    let more = small("earlier-more", BtnKind::Default, "Bring in more")
        .on_click(cx.listener(|v, _: &ClickEvent, _, cx| v.go(Page::Start, cx)));
    let any = count(v, st.of) > 0;
    let out = small(
        "earlier-out",
        BtnKind::Ghost,
        match st.sure {
            true => "Yes, delete the copies",
            false => "Take them out again",
        },
    )
    .on_click(cx.listener(|v, _: &ClickEvent, _, cx| take_out(v, cx)));
    let buttons = div()
        .flex()
        .gap(px(8.))
        .when(any, |d| d.child(out))
        .child(more);
    let name = st.of.map(|p| SharedString::from(v.project_name(p)));
    top("Earlier chats", name, buttons)
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let st = &v.pages.earlier;
    let now = now();
    let mut col = div().w_full().max_w(px(760.)).mx_auto().flex().flex_col();
    col = col.children(start::progress_line(v).map(|p| p.px(px(12.)).py(px(8.))));
    if st.sure {
        let why = "This deletes Mellifer's copies. The files of Claude and Codex stay, and so do \
                   chats you went on with here.";
        col = col.child(text(why, 13., MUTE).px(px(12.)).py(px(8.)));
    }
    let list = st.list.as_deref().unwrap_or_default();
    for e in list {
        let id = e.id;
        col = col.child(
            div()
                .id(("earlier", id as usize))
                .min_h(dn(34.))
                .px(px(12.))
                .rounded(rd(7.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .hover(|s| s.bg(mellifer_ui::hover()))
                .child(chat_mark(e.kind))
                .child(clipped(text(e.title.clone(), 13.5, INK)).flex_1())
                .when(st.of.is_none(), |d| {
                    d.child(text(v.project_name(e.project_id), 12.5, DIM).flex_none())
                })
                .child(
                    text(moment(e.at, now), 12., DIM)
                        .flex_none()
                        .w(px(92.))
                        .text_right(),
                )
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| show(v, id, None, cx))),
        );
    }
    let nothing = st.list.is_some() && list.is_empty();
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(head(v, cx))
        .child(
            div()
                .id("earlier-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(24.))
                .pt(px(8.))
                .pb(px(40.))
                .child(col)
                .when(nothing, |d| {
                    d.child(
                        empty(
                            "No earlier chats",
                            "Bring in the ones you had with Claude and Codex, to read them, \
                             search them and go on with them.",
                        )
                        .h(px(380.)),
                    )
                }),
        )
        .into_any_element()
}
