//! What is around the lines: the bar with what to compare and how much is
//! left, the files, what the agent said, and what waits to be sent.

use std::sync::Arc;

use gpui::{
    AnyElement, AppContext, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, canvas,
    div, prelude::FluentBuilder, uniform_list,
};
use gpui_component::input::{Enter, Escape};
use mellifer_core::Agent;
use mellifer_protocol::review::{
    Claim, FlagKind, Found, ProofLook, Review, ReviewFile, ReviewOf, Since,
};
use mellifer_ui::{
    BtnKind, Dot, button_sm, c, ca, color::*, cs, dn, dot, icon, kbd, mono, mono_text, px, rd, text,
};

use super::acts::{self, count};
use super::draw::{self, clip, counts, quiet};
use super::rows::{self, Row};
use super::{Job, Look, Panel, chat, on_box, ship, title, writer};
use crate::box_files::shown;
use crate::context::{self, item};
use crate::pages;
use crate::view::{MainView, tip};

/// The list of files beside the code.
pub const LIST_W: f32 = 252.;
/// What stands out is listed up to here; the rest is in the list of files.
const MOST_FLAGS: usize = 6;

/// A middle-of-the-page message.
pub fn nothing(title: impl Into<SharedString>, body: impl Into<SharedString>) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(pages::empty(title, body))
        .into_any_element()
}

/// An agent that didn't write it and can look at it there, the last used one
/// first.
pub fn other(v: &MainView, of: ReviewOf) -> Option<(Agent, &'static str)> {
    let wrote = chat(v, of).and_then(|c| c.kind.agent());
    // A crew's own is the first there is.
    let wrote = wrote.unwrap_or_default();
    let (on, _) = v.agents_at(&on_box(v, of).unwrap_or_default());
    let mut able = on.iter().filter(|a| a.agent.can.second_look);
    let a = able.find(|a| a.agent.id != wrote)?.agent.id;
    Some((a, crate::agents::label(a)))
}

/// Who looked, or looks.
pub fn looker(l: &Look) -> &'static str {
    let asked = l.job.as_ref().and_then(|j| j.asks);
    asked.map_or("Another agent", crate::agents::label)
}

pub fn render(v: &MainView, of: ReviewOf, cx: &mut Context<MainView>) -> AnyElement {
    let Some(l) = v.pages.changes.looks.get(&of) else {
        return nothing("Looking for changes…", "");
    };
    let page = v.page == pages::Page::Changes;
    // How wide it is decides what fits. It is known after the first frame.
    let (width, view) = (l.width.clone(), cx.weak_entity());
    let measure = canvas(
        move |at, window, _| {
            let now = at.size.width / px(1.);
            if (now - width.get()).abs() > 0.5 {
                width.set(now);
                let view = view.clone();
                window.on_next_frame(move |_, cx| {
                    let _ = view.update(cx, |_, cx| cx.notify());
                });
            }
        },
        |_, (), _, _| (),
    );
    let mut all = div()
        .id("changes")
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .child(measure.absolute().size_full())
        .when(page, |d| d.child(head(v, of, cx)))
        .child(bar(v, l, cx));
    all = all.children(panel(v, l, cx)).children(job(l, cx));
    let r = match &l.review {
        Some(r) => r.clone(),
        None => return all.child(waiting(v, l, cx)).into_any_element(),
    };
    if let Some(e) = &l.failed {
        all = all.child(trouble(v, of, e, cx));
    }
    let list = !l.narrow() || l.list_open;
    let only = l.narrow() && l.list_open;
    all.child(
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .when(l.stale, |d| d.opacity(0.5))
            .when(list && !r.files.is_empty(), |d| {
                d.child(files(l, r.clone(), only, cx))
            })
            .when(!only || r.files.is_empty(), |d| d.child(code(v, l, &r, cx))),
    )
    .children(bottom(v, l, cx))
    .into_any_element()
}

/// Before the first answer, or when there was none.
fn waiting(v: &MainView, l: &Look, cx: &mut Context<MainView>) -> AnyElement {
    let of = l.of;
    let Some(e) = &l.failed else {
        let more = match on_box(v, of) {
            Some(name) => format!("The first look on {name} can take some seconds."),
            None => String::new(),
        };
        return nothing("Looking for changes…", more);
    };
    let title = match on_box(v, of) {
        Some(name) => format!("Can’t read the changes on {name}"),
        None => "Can’t read the changes".into(),
    };
    let again = button_sm(BtnKind::Default)
        .id("rv-again")
        .cursor_pointer()
        .child("Try again")
        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
            if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                acts::retry(l);
            }
            cx.notify();
        }));
    div()
        .flex_1()
        .flex()
        .flex_col()
        .child(pages::empty_with(title, shown(e), again))
        .into_any_element()
}

/// There are changes on screen, but no news of them.
fn trouble(v: &MainView, of: ReviewOf, e: &str, cx: &mut Context<MainView>) -> Div {
    let say = match on_box(v, of) {
        Some(name) => format!("{name} doesn’t answer, so this may be old: {}", shown(e)),
        None => format!("This may be old: {}", shown(e)),
    };
    strip()
        .child(icon("info", 13., RED))
        .child(text(say, 13., INK2).min_w_0().flex_1())
        .child(quiet("rv-retry", "Try again").on_click(cx.listener(
            move |v, _: &ClickEvent, _, cx| {
                if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                    acts::retry(l);
                }
                cx.notify();
            },
        )))
}

pub(super) fn strip() -> Div {
    div()
        .w_full()
        .flex_none()
        .px(px(16.))
        .py(px(10.))
        .flex()
        .items_center()
        .gap(px(10.))
        .border_b_1()
        .border_color(c(LINE))
}

/// The title, when this is a page of its own.
fn head(v: &MainView, of: ReviewOf, cx: &mut Context<MainView>) -> Div {
    let label = if v.model.demo { "Chat" } else { "Goal" };
    pages::top_row()
        .px(px(16.))
        .border_b_1()
        .border_color(c(LINE))
        .child(
            quiet("rv-back", label)
                .child(icon("back", 13., MUTE))
                .flex_row_reverse()
                .on_click(cx.listener(|v, _: &ClickEvent, _, cx| acts::back(v, cx))),
        )
        .child(pages::h1("Changes").flex_none())
        .child(text(title(v, of), 13., DIM).min_w_0().truncate())
        .child(pages::drag_space())
}

// -------------------------------------------------------------- the bar

const SINCES: [(Since, &str, &str); 3] = [
    (
        Since::Answer,
        "Last answer",
        "What changed since your last message",
    ),
    (
        Since::Chat,
        "This chat",
        "What changed since the chat began",
    ),
    (
        Since::Base,
        "Last commit",
        "Everything that isn’t committed",
    ),
];

fn bar(v: &MainView, l: &Look, cx: &mut Context<MainView>) -> Div {
    let of = l.of;
    let narrow = l.narrow();
    let picks = l.picks();
    let goal = matches!(of, ReviewOf::Goal(_));
    let mut since = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(rd(8.))
        .border_1()
        .border_color(c(LINE2));
    for (ix, (s, label, why)) in SINCES.into_iter().enumerate() {
        let on = l.since == s;
        since = since.child(
            div()
                .id(("since", ix))
                .h(px(22.))
                .px(px(if narrow { 7. } else { 9. }))
                .flex()
                .items_center()
                .rounded(rd(6.))
                .cursor_pointer()
                .when(on, |d| d.bg(mellifer_ui::selected()))
                .when(!on, |d| d.hover(|d| d.bg(mellifer_ui::hover())))
                .child(text(label, 12., if on { INK } else { MUTE }).whitespace_nowrap())
                .tooltip(tip(why))
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                        acts::since(l, s);
                    }
                    cx.notify();
                })),
        );
    }
    let (left, all) = rows::left(l.all_files());
    let two = crate::prefs::DIFF.is("two");
    let who = other(v, of);
    let wide = l.width.get() > 1000.;
    div()
        .w_full()
        .h(px(42.))
        .flex_none()
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(8.))
        .border_b_1()
        .border_color(c(LINE))
        .when(narrow && !l.all_files().is_empty(), |d| {
            let n = l.all_files().len();
            d.child(
                quiet("rv-list", count(n, "file"))
                    .when(l.list_open, |d| d.bg(mellifer_ui::selected()))
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                            l.list_open = !l.list_open;
                        }
                        cx.notify();
                    })),
            )
        })
        // A commit is always about what isn't committed.
        .when(!goal && !picks, |d| d.child(since))
        .when(all > 0, |d| d.child(progress(left, all, narrow)))
        .child(div().flex_1())
        .when(wide && !l.all_files().is_empty(), |d| {
            d.child(
                quiet("rv-tests", "Do the tests notice?").on_click(cx.listener(
                    move |v, _: &ClickEvent, window, cx| acts::tests_panel(v, of, window, cx),
                )),
            )
            .children(who.map(|(who, name)| {
                quiet("rv-ask", format!("Ask {name} to look")).on_click(cx.listener(
                    move |v, _: &ClickEvent, _, cx| {
                        acts::ask_panel(v, of, who, cx);
                        cx.notify();
                    },
                ))
            }))
            .when(!goal, |d| {
                d.child(quiet("rv-commit", "Commit…").on_click(cx.listener(
                    move |v, _: &ClickEvent, window, cx| acts::commit_panel(v, of, window, cx),
                )))
            })
        })
        .when(!narrow, |d| {
            d.child(
                quiet("rv-two", if two { "One column" } else { "Side by side" })
                    .tooltip(tip(format!("Switch ({})", v.keys.show("changes.two"))))
                    .on_click(cx.listener(|v, _: &ClickEvent, _, cx| acts::two(v, cx))),
            )
        })
        // Also when all of it is committed: then it can still be pushed.
        .when(!goal && !matches!(l.panel, Panel::Ship(_)), |d| {
            let name = if narrow { "Send…" } else { "Pull request…" };
            d.child(
                quiet("rv-ship", name)
                    .tooltip(tip("Commit, push and open a pull request"))
                    .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| {
                        ship::panel_open(v, of, window, cx)
                    })),
            )
        })
        .child(
            div()
                .id("rv-more")
                .p(px(6.))
                .rounded(rd(6.))
                .cursor_pointer()
                .hover(|d| d.bg(mellifer_ui::hover()))
                .child(icon("more", 15., MUTE))
                .on_click(cx.listener(move |v, e: &ClickEvent, _, cx| {
                    let items = more(v, of);
                    context::open_left_of(v, e.position(), items, cx);
                })),
        )
}

fn more(v: &MainView, of: ReviewOf) -> Vec<context::Item> {
    let who = other(v, of);
    let goal = matches!(of, ReviewOf::Goal(_));
    let key = |id: &str| v.keys.show(id);
    let mut out = vec![
        item("Side by side", |v, _, cx| acts::two(v, cx))
            .picked(crate::prefs::DIFF.is("two"))
            .keys(key("changes.two")),
        item("Wrap long lines", |v, _, cx| acts::wrap(v, cx))
            .picked(crate::prefs::DIFF_WRAP.on())
            .keys(key("changes.wrap")),
        item("Ignore spaces", |v, _, cx| acts::ignore_space(v, cx))
            .picked(crate::prefs::DIFF_SPACE.on()),
        item("Do the tests notice?", move |v, w, cx| {
            acts::tests_panel(v, of, w, cx)
        })
        .sep(),
    ];
    if let Some((who, name)) = who {
        out.push(item(format!("Ask {name} to look"), move |v, _, cx| {
            acts::ask_panel(v, of, who, cx);
            cx.notify();
        }));
    }
    if !goal {
        out.push(item("Commit…", move |v, w, cx| {
            acts::commit_panel(v, of, w, cx)
        }));
        out.push(item("Pull request…", move |v, w, cx| {
            ship::panel_open(v, of, w, cx)
        }));
    }
    let fold = |label: &'static str, shut: bool| {
        item(label, move |v, _, cx| {
            if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                acts::fold_all(l, shut);
            }
            cx.notify();
        })
    };
    out.push(fold("Fold all files", true).sep());
    out.push(fold("Open all files", false));
    out
}

/// "14 of 60 left", with a line that fills up.
fn progress(left: usize, all: usize, narrow: bool) -> Div {
    let done = (all - left) as f32 / all as f32;
    let say = match left {
        0 => "All read".to_string(),
        n => format!("{n} of {all} left"),
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .ml(px(6.))
        .when(!narrow, |d| {
            d.child(
                div()
                    .w(px(64.))
                    .h(px(3.))
                    .rounded_full()
                    .bg(c(LINE2))
                    .child(div().h_full().rounded_full().bg(c(SAGE)).w(px(64. * done))),
            )
        })
        .child(text(say, 12., if left == 0 { INK2 } else { MUTE }).whitespace_nowrap())
}

// ------------------------------------------------------------- the files

fn files(l: &Look, r: Arc<Review>, only: bool, cx: &mut Context<MainView>) -> Div {
    let of = l.of;
    let top = l.list.logical_scroll_top().item_ix;
    let now = rows::file_at(&l.rows, top);
    let now = l.cur_place().map(|p| p.0).or(now);
    let n = r.files.len();
    let list = uniform_list(
        "rv-files",
        n,
        cx.processor(move |v, range: std::ops::Range<usize>, _, cx| {
            let Some(r) = draw::files_of(v, of) else {
                return Vec::new();
            };
            // It may be another review by now.
            let end = range.end.min(r.files.len());
            (range.start.min(end)..end)
                .map(|f| file_line(of, f, &r.files[f], &r, now == Some(f), cx))
                .collect()
        }),
    )
    .track_scroll(&l.files);
    div()
        .h_full()
        .flex_none()
        .map(|d| match only {
            true => d.w_full(),
            false => d.w(px(LIST_W)).border_r_1().border_color(c(LINE)),
        })
        .py(px(6.))
        .child(list.size_full())
}

fn file_line(
    of: ReviewOf,
    f: usize,
    file: &ReviewFile,
    r: &Review,
    on: bool,
    cx: &mut Context<MainView>,
) -> Stateful<Div> {
    let p = shown(&file.path);
    let at = p.rfind('/').map_or(0, |i| i + 1);
    let (left, all) = rows::left(std::slice::from_ref(file));
    let flags: Vec<String> = rows::all_flags(file).map(|x| shown(&x.2.text)).collect();
    let secret = rows::all_flags(file).any(|x| x.2.kind == FlagKind::Secret);
    let said = r.comments.iter().any(|c| c.path == file.path && !c.done);
    let read = all > 0 && left == 0;
    let mut say = p.clone();
    for x in &flags {
        say.push_str(&format!("\n{x}"));
    }
    if left > 0 {
        say.push_str(&format!("\n{left} of {all} left to read"));
    }
    let mark = match () {
        _ if read => icon("check", 12., DIM).into_any_element(),
        _ if left < all => ring().into_any_element(),
        _ => div().size(px(12.)).flex_none().into_any_element(),
    };
    div().id(("rv-file", f)).w_full().px(px(6.)).child(
        div()
            .id("in")
            .h(dn(28.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(7.))
            .rounded(rd(7.))
            .cursor_pointer()
            .when(on, |d| d.bg(mellifer_ui::selected()))
            .when(!on, |d| d.hover(|d| d.bg(mellifer_ui::hover())))
            .child(mark)
            .child(
                text(p[at..].to_string(), 13., if read { DIM } else { INK2 })
                    .flex_shrink_0()
                    .max_w(px(150.))
                    .truncate(),
            )
            .child(
                text(p[..at].trim_end_matches('/').to_string(), 12., DIM)
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            )
            .when(said, |d| d.child(icon("pencil", 11., MUTE)))
            .when(!flags.is_empty(), |d| {
                d.child(icon("info", 12., if secret { RED } else { INK }))
            })
            .child(match file.binary {
                true => text("not text", 11., DIM).flex_none(),
                false => counts(file.added, file.removed, 11.),
            })
            .tooltip(tip(say))
            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                    l.list_open = false;
                    acts::show(l, f, None);
                }
                cx.notify();
            })),
    )
}

/// Begun, but not done.
fn ring() -> Div {
    div()
        .size(px(12.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(7.))
                .rounded_full()
                .border_1()
                .border_color(c(MUTE)),
        )
}

// -------------------------------------------------------------- the code

fn code(v: &MainView, l: &Look, r: &Arc<Review>, cx: &mut Context<MainView>) -> AnyElement {
    let of = l.of;
    if r.files.is_empty() && r.comments.iter().all(|c| c.done) {
        return empty(v, l, r);
    }
    let view = cx.weak_entity();
    let list = gpui::list(l.list.clone(), move |ix, _, cx| {
        let row = view.update(cx, |v, cx| draw::row(v, of, ix, cx));
        row.unwrap_or_else(|_| div().into_any_element())
    });
    // The file whose lines are passing by.
    let top = l.list.logical_scroll_top().item_ix;
    let inside = !matches!(l.rows.get(top), None | Some(Row::Top | Row::File(_)));
    let pinned = rows::file_at(&l.rows, top).filter(|_| inside);
    let pinned = pinned.and_then(|f| Some((f, r.files.get(f)?)));
    let wrap = crate::prefs::DIFF_WRAP.on();
    div()
        .id("rv-code")
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(list.size_full())
        .child(rail(l, cx))
        .children(pinned.map(|(f, file)| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .occlude()
                .child(draw::file_bar(l, f, file, r, true, cx))
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |v, _, window, cx| draw::dropped(v, of, window, cx)),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(move |v, _, window, cx| draw::dropped(v, of, window, cx)),
        )
        .when(!wrap, |d| {
            d.on_scroll(cx.listener(move |v, e: &gpui::ScrollEvent, _, cx| {
                let by = e.delta.pixel_delta(cs(super::LINE_H));
                if by.x.abs() <= by.y.abs() {
                    return;
                }
                if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                    acts::scroll_x(l, -(by.x / px(1.)));
                }
                cx.notify();
            }))
        })
        .into_any_element()
}

/// The scrollbar, with a mark where something stands out or was said.
fn rail(l: &Look, cx: &mut Context<MainView>) -> impl IntoElement + use<> {
    let of = l.of;
    let list = l.list.clone();
    let marks = l.marks.clone();
    let to = move |v: &mut MainView, y: gpui::Pixels, cx: &mut Context<MainView>| {
        if let Some(l) = v.pages.changes.looks.get(&of) {
            let room = l.list.viewport_bounds();
            let k = ((y - room.top()) / room.size.height).clamp(0., 1.);
            let end = l.list.max_offset_for_scrollbar().y;
            l.list
                .set_offset_from_scrollbar(gpui::point(px(0.), -end * k));
        }
        cx.notify();
    };
    let bar = canvas(
        |_, _, _| (),
        move |at, _, window, _| {
            let end = list.max_offset_for_scrollbar().y;
            if end <= px(1.) {
                return;
            }
            let tall = at.size.height;
            let mut draw = |y: gpui::Pixels, w: f32, h: gpui::Pixels, color: gpui::Hsla| {
                let from = gpui::point(at.right() - px(w + 1.), at.top() + y);
                let area = gpui::Bounds::new(from, gpui::size(px(w), h));
                window.paint_quad(gpui::fill(area, color).corner_radii(px(2.)));
            };
            let thumb = (tall * (tall / (tall + end))).max(px(28.));
            let k = (-list.scroll_px_offset_for_scrollbar().y / end).clamp(0., 1.);
            draw((tall - thumb) * k, 5., thumb, ca(INK, 0.22).into());
            for (k, said) in &marks {
                let color = if *said { SAGE } else { INK };
                draw(tall * *k, 7., px(2.), ca(color, 0.8).into());
            }
        },
    );
    div()
        .id("rv-rail")
        .absolute()
        .top_0()
        .right_0()
        .w(px(9.))
        .h_full()
        .cursor_default()
        .occlude()
        .child(bar.size_full())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, e: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                to(v, e.position.y, cx);
            }),
        )
        .on_drag(Rail, |_, _, _, cx| cx.new(|_| gpui::Empty))
        .on_drag_move(
            cx.listener(move |v, e: &gpui::DragMoveEvent<Rail>, _, cx| {
                to(v, e.event.position.y, cx)
            }),
        )
}

/// The scrollbar being dragged.
struct Rail;

fn empty(v: &MainView, l: &Look, r: &Review) -> AnyElement {
    let who = writer(v, l.of);
    let (title, body) = match (&r.note, l.since) {
        _ if l.stale => ("Looking for changes…".into(), String::new()),
        (Some(n), _) => ("Nothing to show".to_string(), shown(n)),
        _ if l.sent > 0 => (
            format!("Sent {} to {who}", count(l.sent, "comment")),
            "What it changes because of them is shown here.".into(),
        ),
        (_, Since::Answer) => (
            "No changes since your last message".into(),
            "Earlier ones are under This chat and Last commit.".into(),
        ),
        (_, Since::Chat) => (
            "This chat changed nothing".into(),
            "What was changed before it is under Last commit.".into(),
        ),
        (_, Since::Base) => (
            "Nothing has changed".into(),
            match l.of {
                ReviewOf::Goal(_) => "The goal’s branch is the same as where it began.".into(),
                _ => "All of it is committed. New changes show up here by themselves.".into(),
            },
        ),
    };
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .child(pages::empty(title, body))
        .into_any_element()
}

// --------------------------------------------- the first row of the list

/// What the agent said against what the chat shows, and what stands out.
pub fn top(v: &MainView, l: &Look, r: &Review, cx: &mut Context<MainView>) -> AnyElement {
    let of = l.of;
    let mut col = div()
        .w_full()
        .px(px(16.))
        .pt(px(14.))
        .pb(px(14.))
        .flex()
        .flex_col()
        .gap(px(14.));
    let who = writer(v, of);
    let mut notes: Vec<String> = Vec::new();
    if l.sent > 0 {
        let n = count(l.sent, "comment");
        notes.push(match r.files.is_empty() {
            true => format!("Sent {n}. What {who} changes because of them shows up here."),
            false => format!("Sent {n}. This is what {who} changed since."),
        });
    }
    notes.extend(r.note.as_deref().filter(|_| !r.files.is_empty()).map(shown));
    if r.shared {
        notes.push("Others work in this folder too, so some of this may be theirs.".into());
    }
    if l.ignores_space() {
        notes.push("Changes in spaces only are left out.".into());
    }
    col = col.children(notes.into_iter().map(|n| text(n, 13., MUTE)));
    if !r.claims.is_empty() {
        let all = r.claims.iter().enumerate();
        let all: Vec<_> = all.map(|(i, x)| claim(of, i, x, cx)).collect();
        col = col.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(label(format!("What {who} said")))
                .children(all),
        );
    }
    let flags = r.files.iter().enumerate();
    let mut flags: Vec<_> = flags
        .flat_map(|(f, file)| rows::all_flags(file).map(move |x| (f, file, x)))
        .collect();
    // Keys and tests before the rest.
    flags.sort_by_key(|x| x.2.2.kind);
    let more = flags.len().saturating_sub(MOST_FLAGS);
    if !r.files.is_empty() {
        let list: Vec<AnyElement> = flags
            .iter()
            .take(MOST_FLAGS)
            .enumerate()
            .map(|(i, (f, file, (n, _, flag)))| {
                let (f, n) = (*f, *n);
                let bad = flag.kind == FlagKind::Secret;
                line_link(("rv-flag", i))
                    .child(icon("info", 13., if bad { RED } else { INK }).mt(px(3.)))
                    .child(text(plain(&flag.text), 13., INK).min_w_0())
                    .child(mono_text(name(&file.path), 12., DIM).flex_none().mt(px(1.)))
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                            acts::show(l, f, n);
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        let none = list.is_empty();
        col = col.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(label("What stands out"))
                .children(list)
                .when(more > 0, |d| {
                    d.child(text(
                        format!("And {more} more. They are marked in the files."),
                        12.,
                        DIM,
                    ))
                })
                .when(none, |d| {
                    d.child(text(
                        "Nothing the rules look for. They only catch some things, so read it as usual.",
                        13.,
                        MUTE,
                    ))
                }),
        );
    }
    col.into_any_element()
}

fn label(t: impl Into<SharedString>) -> Div {
    text(t, 12., DIM).font_weight(FontWeight::MEDIUM)
}

fn name(path: &str) -> String {
    shown(path.rsplit('/').next().unwrap_or(path))
}

fn line_link(id: impl Into<gpui::ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .ml(px(-8.))
        .px(px(8.))
        .py(px(2.))
        .flex()
        .items_start()
        .gap(px(8.))
        .rounded(rd(6.))
        .cursor_pointer()
        .hover(|d| d.bg(mellifer_ui::hover()))
}

fn claim(of: ReviewOf, i: usize, x: &Claim, cx: &mut Context<MainView>) -> AnyElement {
    let (mark, color) = match x.found {
        Found::Shown => ("check", GOOD),
        Found::Failed => ("close", RED),
        Found::Outdated => ("clock", INK),
        Found::NotShown => ("info", INK),
    };
    let row = line_link(("rv-said", i))
        .child(icon(mark, 13., color).mt(px(3.)))
        .child(
            div()
                .min_w_0()
                .child(text(format!("“{}”", clip(&x.said, 160)), 13., INK2))
                .child(text(plain(&x.text), 13., MUTE)),
        );
    let Some(event) = x.event else {
        return row
            .cursor_default()
            .hover(|d| d.bg(gpui::transparent_black()))
            .into_any_element();
    };
    row.tooltip(tip("Go to that moment in the chat"))
        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
            acts::jump(v, of, event, None, cx);
            cx.notify();
        }))
        .into_any_element()
}

/// Commands come in backticks: here they are only words.
pub fn plain(t: &str) -> String {
    shown(&t.replace('`', ""))
}

// ----------------------------------------------- what opens under the bar

fn panel(v: &MainView, l: &Look, cx: &mut Context<MainView>) -> Option<Div> {
    let of = l.of;
    let close =
        quiet("rv-shut", "Cancel").on_click(cx.listener(move |v, _: &ClickEvent, window, cx| {
            acts::shut_panel(v, of, cx);
            v.focus_page(window, cx);
        }));
    let yes = |label: String| {
        button_sm(BtnKind::Primary)
            .id("rv-yes")
            .flex_none()
            .cursor_pointer()
            .child(label)
    };
    let body = div().flex_1().min_w_0().flex().flex_col().gap(px(8.));
    // Enter does it, Escape shuts it.
    let keys = |d: Div, cx: &mut Context<MainView>| {
        d.capture_action(cx.listener(move |v, _: &Enter, window, cx| {
            cx.stop_propagation();
            go(v, of, window, cx);
        }))
        .capture_action(cx.listener(move |v, _: &Escape, window, cx| {
            cx.stop_propagation();
            acts::shut_panel(v, of, cx);
            v.focus_page(window, cx);
        }))
    };
    let out = match &l.panel {
        Panel::None => return None,
        Panel::Ship(f) => return Some(ship::panel(v, l, f, close, cx)),
        Panel::Tests(input) => {
            let d = strip().items_end().child(
                body.child(
                    text(
                        tests_note(mellifer_sys::LOCAL_SANDBOX || on_box(v, of).is_some()),
                        13.,
                        INK2,
                    )
                    .whitespace_normal(),
                )
                .child(pages::text_box(v, input).font_family(mono())),
            );
            keys(d, cx).child(close).child(
                yes("Run it".into()).on_click(
                    cx.listener(move |v, _: &ClickEvent, window, cx| go(v, of, window, cx)),
                ),
            )
        }
        Panel::Ask(who) => {
            let who = *who;
            let name = crate::agents::label(who);
            strip()
                .child(body.child(text(
                    format!(
                        "{name} reads these changes and leaves comments. It can’t change \
                             anything. It costs one message of your {name} plan."
                    ),
                    13.,
                    INK2,
                )))
                .child(close)
                .child(yes(format!("Ask {name}")).on_click(cx.listener(
                    move |v, _: &ClickEvent, _, cx| {
                        acts::second_look(v, of, who, cx);
                    },
                )))
        }
        Panel::Commit(input) => {
            let parts = l.all_files().iter().flat_map(|f| &f.hunks);
            let n = parts.filter(|h| !l.skip.contains(&h.id)).count();
            let files = l.all_files().iter();
            let files = files.filter(|f| acts::file_picked(f, &l.skip) != Some(false));
            let files = files.count();
            let what = format!(
                "Commits {} in {}. Untick what stays out. Nothing is pushed.",
                count(n, "part"),
                count(files, "file")
            );
            let d = strip().items_end().child(
                body.child(text(what, 13., INK2))
                    .child(pages::text_box(v, input))
                    .children(l.hooks.as_ref().map(|h| {
                        text(
                            format!(
                                "Not committed yet: committing runs scripts that are new or \
                                 changed since this chat began. Look at them first: {}",
                                shown(&h.0)
                            ),
                            13.,
                            RED,
                        )
                    })),
            );
            let label = match l.hooks {
                _ if l.going.contains(acts::COMMITTING) => "Committing…",
                Some(_) => "Commit anyway",
                None => "Commit",
            };
            keys(d, cx)
                .child(close)
                .child(
                    yes(label.into()).on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        let anyway = v.pages.changes.looks.get(&of);
                        let anyway = anyway.is_some_and(|l| l.hooks.is_some());
                        acts::commit(v, of, anyway, cx);
                    })),
                )
        }
    };
    Some(out)
}

fn go(v: &mut MainView, of: ReviewOf, window: &mut gpui::Window, cx: &mut Context<MainView>) {
    match v.pages.changes.looks.get(&of).map(|l| &l.panel) {
        Some(Panel::Tests(_)) => {
            acts::run_tests(v, of, cx);
            v.focus_page(window, cx);
        }
        // Enter alone never goes past the warning about hooks.
        Some(Panel::Commit(_)) => acts::commit(v, of, false, cx),
        _ => {}
    }
    cx.notify();
}

/// What the command does, next to where it is typed.
fn tests_note(sandboxed: bool) -> &'static str {
    match sandboxed {
        true => {
            "Runs this command twice in a copy of the project: with the change, and without it \
             but with its tests. Good tests fail without the change."
        }
        false => {
            "Runs this command twice in a copy of the project: with the change, and without it \
             but with its tests. Good tests fail without the change. There is no sandbox for it \
             on this computer: the command and the agent’s code can do all that you can do."
        }
    }
}

/// What the check of the tests found, in words anyone understands.
fn verdict(p: &ProofLook) -> &'static str {
    match (p.with_change, p.without_change) {
        (Some(true), Some(false)) => {
            "Yes, the tests notice. They pass with the change and fail without it."
        }
        (Some(true), Some(true)) => {
            "No, the tests don’t notice. They pass without the change too, so they don’t check it."
        }
        (Some(false), _) => {
            "The tests fail with the change, so this says nothing yet. Fix that first."
        }
        (Some(true), None) => "The tests pass with the change. Without it, they weren’t run.",
        (None, _) => "The tests didn’t run.",
    }
}

fn job(l: &Look, cx: &mut Context<MainView>) -> Option<Div> {
    let of = l.of;
    let j: &Job = l.job.as_ref()?;
    let p = &j.look;
    let who = looker(l);
    let flat = |t: &str| t.lines().map(shown).collect::<Vec<_>>().join(" ");
    let say = match (&p.error, p.running) {
        (Some(e), _) if j.asks.is_some() => format!("{who} couldn’t look: {}", flat(e)),
        (Some(e), _) => format!("Couldn’t check the tests: {}", flat(e)),
        (_, true) if j.asks.is_some() => format!("{who} is reading the changes…"),
        (_, true) if p.with_change.is_some() => "Running the tests without the change…".into(),
        (_, true) => "Running the tests with the change…".into(),
        // Both ran: say what the pair of results means.
        _ if p.with_change == Some(true) && p.without_change.is_some() => verdict(p).into(),
        _ if !p.verdict.is_empty() => flat(&p.verdict),
        _ if j.asks.is_some() => format!("{who} is done. Its comments are at the lines."),
        _ => verdict(p).into(),
    };
    let good = p.with_change == Some(true) && p.without_change == Some(false);
    let mark = match () {
        _ if p.running => dot(Dot::Working),
        _ if p.error.is_some() => icon("info", 13., RED).into_any_element(),
        _ if good || j.asks.is_some() => icon("check", 13., GOOD).into_any_element(),
        _ => icon("info", 13., INK).into_any_element(),
    };
    let has = !p.output.trim().is_empty();
    let open = j.open && has;
    let out: Vec<String> = p.output.lines().map(shown).collect();
    let row = strip()
        .border_b_0()
        .child(mark)
        .child(text(say, 13., INK2).flex_1().min_w_0())
        .when(has, |d| {
            d.child(
                quiet("rv-out", if open { "Hide output" } else { "Show output" }).on_click(
                    cx.listener(move |v, _: &ClickEvent, _, cx| {
                        let l = v.pages.changes.looks.get_mut(&of);
                        if let Some(j) = l.and_then(|l| l.job.as_mut()) {
                            j.open = !j.open;
                        }
                        cx.notify();
                    }),
                ),
            )
        })
        .child(match p.running {
            true => quiet("rv-stop", "Stop")
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| acts::stop_job(v, of, cx))),
            false => {
                quiet("rv-ok", "Close").on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                        l.job = None;
                    }
                    cx.notify();
                }))
            }
        });
    Some(
        div()
            .w_full()
            .flex_none()
            .border_b_1()
            .border_color(c(LINE))
            .child(row)
            .when(open, |d| {
                d.child(
                    div()
                        .id("rv-output")
                        .mx(px(16.))
                        .mb(px(12.))
                        .p(px(10.))
                        .max_h(px(220.))
                        .overflow_y_scroll()
                        .rounded(rd(8.))
                        .border_1()
                        .border_color(c(LINE2))
                        .children(out.into_iter().map(|l| mono_text(l, 12., MUTE))),
                )
            }),
    )
}

// ------------------------------------------------------------- the bottom

fn bottom(v: &MainView, l: &Look, cx: &mut Context<MainView>) -> Option<Div> {
    let of = l.of;
    let n = l.unsent();
    let who = writer(v, of);
    let base = div()
        .w_full()
        .h(px(40.))
        .flex_none()
        .px(px(16.))
        .flex()
        .items_center()
        .gap(px(10.))
        .border_t_1()
        .border_color(c(LINE));
    if n > 0 && matches!(of, ReviewOf::Session(_)) {
        let busy = chat(v, of).is_some_and(|c| c.working);
        return Some(
            base.child(text(format!("{} not sent", count(n, "comment")), 13., INK2))
                .when(busy, |d| {
                    d.child(
                        text(format!("{who} is working; it reads them next"), 12., DIM)
                            .min_w_0()
                            .truncate(),
                    )
                })
                .child(div().flex_1())
                .child(kbd(v.keys.show("changes.send")))
                .child(
                    button_sm(BtnKind::Primary)
                        .id("rv-send")
                        .cursor_pointer()
                        .child(match n {
                            1 => format!("Send 1 comment to {who}"),
                            n => format!("Send {n} comments to {who}"),
                        })
                        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                            acts::send(v, of, cx);
                            cx.notify();
                        })),
                ),
        );
    }
    if n > 0 {
        let say = match n {
            1 => "It stays here for you: no agent is left on this goal to read it.",
            _ => "They stay here for you: no agent is left on this goal to read them.",
        };
        return Some(
            base.child(text(count(n, "comment"), 13., INK2))
                .child(text(say, 12., DIM).min_w_0().truncate()),
        );
    }
    // The keys worth knowing, until there is something to send.
    if l.narrow() || l.all_files().is_empty() {
        return None;
    }
    let hint = |id: &str, what: &'static str| {
        let k = v.keys.show(id);
        (!k.is_empty()).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(kbd(k))
                .child(text(what, 12., DIM))
        })
    };
    Some(
        base.gap(px(16.))
            .children(hint("changes.seen", "Read, next"))
            .children(hint("changes.next", "Next"))
            .children(hint("changes.prev", "Back"))
            .children(hint("changes.comment", "Comment"))
            .children(hint("changes.undo", "Undo"))
            .children(hint("changes.why", "Why")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_said_where_there_is_no_sandbox() {
        assert!(tests_note(false).contains("no sandbox"));
        assert!(!tests_note(true).contains("sandbox"));
    }

    #[test]
    fn the_two_runs_are_told_in_plain_words() {
        let say = |a, b| {
            verdict(&ProofLook {
                with_change: a,
                without_change: b,
                ..Default::default()
            })
        };
        assert!(say(Some(true), Some(false)).starts_with("Yes, the tests notice"));
        assert!(say(Some(true), Some(true)).starts_with("No, the tests don’t notice"));
        assert!(say(Some(false), Some(false)).contains("says nothing"));
        assert!(say(Some(false), None).contains("says nothing"));
        assert!(say(None, None).contains("didn’t run"));
        // Never more than was found.
        for a in [None, Some(true), Some(false)] {
            for b in [None, Some(true), Some(false)] {
                assert!(!say(a, b).contains("safe"));
            }
        }
    }
}
