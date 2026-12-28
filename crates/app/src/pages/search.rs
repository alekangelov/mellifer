//! Search in all chats: what was said, with the words in context, as you
//! type. A click goes to that place in the chat.

use std::time::Duration;

use gpui::{
    AnyElement, ClickEvent, Context, InteractiveElement, IntoElement, ParentElement, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use mellifer_core::Id;
use mellifer_protocol::library::{FoundChat, SearchResult, method};
use mellifer_ui::{c, color::*, px, rd, sans, text, ts};
use serde_json::json;

use super::{Page, empty, text_box, top};
use crate::library::{chat_mark, chat_of, lit};
use crate::library_sheets::{moment, now};
use crate::overlay::Overlay;
use crate::projects::session_key;
use crate::view::{MainView, clipped};

#[derive(Default)]
pub struct State {
    /// What `found` answers.
    asked: String,
    found: SearchResult,
    /// Counts what was typed, so an old answer doesn't replace a new one.
    turn: u64,
    sel: usize,
    scroll: ScrollHandle,
}

/// Long enough to type the next letter in.
const PAUSE: Duration = Duration::from_millis(90);

pub fn open(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    v.go(Page::Search, cx);
    let find = v.inputs.lib.find.clone();
    find.update(cx, |s, cx| s.focus(window, cx));
    // Chats went on since the last time.
    typed(v, cx);
}

/// Something was typed: search once there is a moment's pause.
pub fn typed(v: &mut MainView, cx: &mut Context<MainView>) {
    v.pages.lib.search.turn += 1;
    let turn = v.pages.lib.search.turn;
    cx.notify();
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(PAUSE).await;
        let _ = this.update(cx, |v, cx| {
            if v.pages.lib.search.turn == turn {
                ask(v, turn, cx);
            }
        });
    })
    .detach();
}

fn ask(v: &mut MainView, turn: u64, cx: &mut Context<MainView>) {
    let q = v.inputs.lib.find.read(cx).value().trim().to_string();
    if q.is_empty() {
        let s = &mut v.pages.lib.search;
        (s.asked, s.found, s.sel) = Default::default();
        cx.notify();
        return;
    }
    v.act_then(
        method::SEARCH,
        json!({"text": q}),
        "search",
        None,
        move |this, a, _, cx| {
            let s = &mut this.pages.lib.search;
            if s.turn != turn {
                return;
            }
            if s.asked != q {
                s.sel = 0;
                s.scroll.set_offset(Default::default());
            }
            s.asked = q;
            s.found = serde_json::from_value(a.clone()).unwrap_or_default();
            if s.found.reading {
                // Look again while older chats are being read.
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(PAUSE * 10).await;
                    let _ = this.update(cx, |v, cx| {
                        if v.pages.lib.search.turn == turn {
                            ask(v, turn, cx);
                        }
                    });
                })
                .detach();
            }
            cx.notify();
        },
        cx,
    );
}

/// A line that can be opened: the chat, or one place in it.
#[derive(Clone)]
struct Line {
    key: String,
    seq: Option<i64>,
}

/// Open `key`, which may be of a chat that isn't in the sidebar.
fn go_to(v: &mut MainView, key: String, seq: Option<i64>, cx: &mut Context<MainView>) {
    match crate::projects::session_id(&key).filter(|_| chat_of(v, &key).is_none()) {
        Some(id) => super::earlier::show(v, id, seq, cx),
        None => v.jump_to(key, seq, cx),
    }
}

/// The chats to list, those found by their title first, and every line.
fn listed(v: &MainView) -> (Vec<(String, FoundChat)>, Vec<Line>) {
    let s = &v.pages.lib.search;
    let words: Vec<String> = s.asked.split_whitespace().map(str::to_lowercase).collect();
    let hides = |k: &str| v.toasts.removals.hides(k);
    let mut chats: Vec<(String, FoundChat)> = Vec::new();
    let mut titled = Vec::new();
    for p in v.model.fleet.iter().flat_map(|f| &f.projects) {
        for x in p.sessions.iter().filter(|x| x.kind.is_chat()) {
            let title = x.title.to_lowercase();
            let named = !words.is_empty() && words.iter().all(|w| title.contains(w));
            let key = session_key(x.id, x.kind);
            if named && !hides(&key) && !s.found.chats.iter().any(|c| c.session_id == x.id) {
                let c = FoundChat {
                    session_id: x.id,
                    ..Default::default()
                };
                titled.push((x.updated_at, (key, c)));
            }
        }
    }
    titled.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    chats.extend(titled.into_iter().map(|(_, c)| c));
    for f in &s.found.chats {
        // One in a project that was removed has nothing to open. One that was
        // brought in may not be in the sidebar.
        let earlier = || {
            let kind = f.kind.filter(|_| v.project_view(f.project_id).is_some())?;
            Some(session_key(f.session_id, kind))
        };
        let key = key_of(v, f.session_id).or_else(earlier);
        if let Some(key) = key.filter(|k| !hides(k)) {
            chats.push((key, f.clone()));
        }
    }
    let mut lines = Vec::new();
    for (key, f) in &chats {
        if f.hits.is_empty() {
            lines.push(Line {
                key: key.clone(),
                seq: None,
            });
        }
        lines.extend(f.hits.iter().map(|h| Line {
            key: key.clone(),
            seq: Some(h.seq),
        }));
    }
    (chats, lines)
}

fn key_of(v: &MainView, id: Id) -> Option<String> {
    chat_of(v, &format!("chat:{id}")).map(|(_, s)| session_key(s.id, s.kind))
}

/// Enter: open the marked line.
pub fn open_picked(v: &mut MainView, cx: &mut Context<MainView>) {
    let (_, lines) = listed(v);
    if let Some(l) = lines.get(v.pages.lib.search.sel).cloned() {
        go_to(v, l.key, l.seq, cx);
    }
}

/// The arrows move the mark. Returns whether the key was used.
pub fn key(v: &mut MainView, key: &str, cx: &mut Context<MainView>) -> bool {
    if v.page != Page::Search || v.overlay != Overlay::None {
        return false;
    }
    let last = listed(v).1.len().saturating_sub(1);
    let s = &mut v.pages.lib.search;
    s.sel = match key {
        "down" => (s.sel + 1).min(last),
        "up" => s.sel.saturating_sub(1),
        _ => return false,
    };
    cx.notify();
    true
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let s = &v.pages.lib.search;
    let (chats, lines) = listed(v);
    let mut list = div()
        .id("found")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&s.scroll)
        .px(px(24.))
        .pb(px(40.));
    let mut at = 0;
    let mut col = div().w_full().max_w(px(760.)).mx_auto().flex().flex_col();
    let now = now();
    for (key, f) in &chats {
        let (project, kind, title, last) = match (chat_of(v, key), f.kind) {
            (Some((p, x)), _) => (p.project.id, x.kind, x.title.clone(), x.updated_at),
            (None, Some(k)) => {
                let last = f.hits.first().map_or(0, |h| h.at);
                (f.project_id, k, f.title.clone(), last)
            }
            _ => continue,
        };
        let sel = f.hits.is_empty() && at == s.sel;
        let to = key.clone();
        col = col.child(
            div()
                .id(SharedString::from(format!("found-{key}")))
                .mt(px(14.))
                .h(px(32.))
                .px(px(12.))
                .rounded(rd(7.))
                .flex()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .when(sel, |d| d.bg(mellifer_ui::selected()))
                .hover(|s| s.bg(mellifer_ui::hover()))
                .child(chat_mark(kind))
                .child(clipped(text(title, 14., INK)).font_weight(gpui::FontWeight::MEDIUM))
                .child(text(v.project_name(project), 12.5, DIM).flex_none())
                .child(div().flex_1())
                .child(text(moment(last, now), 12., DIM).flex_none())
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    go_to(v, to.clone(), None, cx);
                })),
        );
        at += usize::from(f.hits.is_empty());
        for h in &f.hits {
            let (to, seq) = (key.clone(), h.seq);
            let who = if h.mine {
                "You"
            } else {
                crate::projects::agent_label(kind)
            };
            col = col.child(
                div()
                    .id(SharedString::from(format!("found-{key}-{seq}")))
                    .px(px(12.))
                    .py(px(7.))
                    .rounded(rd(7.))
                    .flex()
                    .gap(px(12.))
                    .cursor_pointer()
                    .when(at == s.sel, |d| d.bg(mellifer_ui::selected()))
                    .hover(|s| s.bg(mellifer_ui::hover()))
                    .child(text(who, 12.5, DIM).w(px(52.)).flex_none().pt(px(1.)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(sans())
                            .text_size(ts(13.5))
                            .line_height(ts(21.))
                            .text_color(c(INK2))
                            .child(lit(&h.text, &h.marks)),
                    )
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        go_to(v, to.clone(), Some(seq), cx);
                    })),
            );
            at += 1;
        }
        if f.more > 0 {
            let more = format!("{} more in this chat", f.more);
            col = col.child(text(more, 12.5, DIM).pl(px(76.)).py(px(4.)));
        }
    }
    let typed = !v.inputs.lib.find.read(cx).value().trim().is_empty();
    list = if !lines.is_empty() {
        list.child(col)
    } else if typed && !s.asked.is_empty() {
        let why = if s.found.reading {
            "Older chats are still being read. Try again in a moment."
        } else {
            "Try fewer words, or the start of one."
        };
        list.child(empty(format!("Nothing says “{}”", s.asked), why).h(px(420.)))
    } else {
        list.child(
            empty(
                "Find what was said",
                "Looks through what you and the agents wrote, in every project.",
            )
            .h(px(420.)),
        )
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(top("Search", None, div()))
        .child(
            div().px(px(24.)).pt(px(12.)).flex_none().child(
                text_box(v, &v.inputs.lib.find)
                    .w_full()
                    .max_w(px(760.))
                    .mx_auto()
                    .h(px(42.)),
            ),
        )
        .child(list)
        .into_any_element()
}
