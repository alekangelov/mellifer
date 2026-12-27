//! One row of the changes. Only the rows on screen are drawn, and nothing
//! here reads a file or works anything out.

use std::sync::Arc;

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use gpui_base::SelectableText;
use gpui_component::Sizable;
use gpui_component::input::{Enter, Escape, Textarea};
use mellifer_protocol::review::{
    DiffLine, FileState, Flag, FlagKind, Hunk, LineKind, Review, ReviewComment, ReviewFile,
    ReviewOf,
};
use mellifer_ui::{
    BtnKind, button_sm, c, ca, color::*, cs, dn, icon, mono, mono_text, px, rd, text, ts,
};

use super::acts::{self, Open};
use super::ink::{self, InkLine};
use super::rows::{self, Note, Row, Spot};
use super::{LINE_H, Look, Panel, Sel, frame};
use crate::box_files::shown;
use crate::context::{self, RightClick, item};
use crate::view::{MainView, tip};

/// The bar at the left edge of the part the keys are about.
const BAR: f32 = 2.;
/// One figure of a line's number.
const FIGURE: f32 = 7.;

/// Row `ix` of the review `of`.
pub fn row(v: &mut MainView, of: ReviewOf, ix: usize, cx: &mut Context<MainView>) -> AnyElement {
    let Some(l) = v.pages.changes.looks.get(&of) else {
        return div().into_any_element();
    };
    let (Some(r), Some(row)) = (l.review.clone(), l.rows.get(ix).cloned()) else {
        return div().h(px(1.)).into_any_element();
    };
    let files = &r.files;
    match row {
        Row::Top => frame::top(v, l, &r, cx),
        Row::File(f) => file_row(l, f, &files[f], &r, ix > 1, cx),
        Row::Note(f, n) => note_row(&files[f], n),
        Row::Part(f, n) => part_row(l, f, n, &files[f].hunks[n], cx),
        Row::Line(f, n, i) => line_row(l, ix, f, n, i, &files[f].hunks[n], cx),
        Row::Pair(f, n, a, b) => pair_row(l, ix, f, n, (a, b), &files[f].hunks[n], cx),
        Row::Gap(f, n) => gap_row(l, f, n, &files[f], cx),
        Row::Open(f, n, no) => open_row(l, ix, f, n, no, &files[f], cx),
        Row::Flag(f, n, i) => flag_row(match n {
            Some(n) => &files[f].hunks[n].flags[i],
            None => &files[f].flags[i],
        }),
        Row::Comment(id) => match r.comments.iter().find(|c| c.id == id) {
            Some(c) => comment_row(l, c, cx),
            None => div().into_any_element(),
        },
        Row::Draft => draft_row(v, l, cx),
        Row::End => div().h(px(120.)).into_any_element(),
    }
}

// ------------------------------------------------------------------ files

/// `+12 −3`, the only place where green and red are letters.
pub fn counts(added: u32, removed: u32, size: f32) -> Div {
    let n = |sign: &str, n: u32, color: u32| {
        (n > 0).then(|| mono_text(format!("{sign}{n}"), size, color).whitespace_nowrap())
    };
    div()
        .flex()
        .flex_none()
        .gap(px(6.))
        .children(n("+", added, GREEN))
        .children(n("−", removed, RED))
}

/// The folder dim, the name bright.
pub fn path(p: &str, size: f32) -> Div {
    let p = shown(p);
    let at = p.rfind('/').map_or(0, |i| i + 1);
    div()
        .flex()
        .min_w_0()
        .child(
            mono_text(p[..at].to_string(), size, DIM)
                .min_w_0()
                .truncate(),
        )
        .child(
            mono_text(p[at..].to_string(), size, INK)
                .font_weight(FontWeight::MEDIUM)
                .flex_none()
                .max_w_full()
                .truncate(),
        )
}

pub fn state(f: &ReviewFile) -> Option<(&'static str, u32)> {
    Some(match f.state {
        FileState::New => ("New", GREEN),
        // It is still on disk.
        FileState::Deleted if f.untracked => ("No longer tracked", MUTE),
        FileState::Deleted => ("Deleted", RED),
        FileState::Moved => ("Moved", MUTE),
        FileState::Changed if f.generated => ("Made by a program", DIM),
        FileState::Changed => return None,
    })
}

/// A small button of words: it shows its shape under the mouse only.
pub fn quiet(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(24.))
        .px(px(7.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.))
        .rounded(rd(6.))
        .cursor_pointer()
        .hover(|d| d.bg(mellifer_ui::hover()))
        .active(|d| d.bg(mellifer_ui::pressed()))
        .child(text(label, 12., MUTE).whitespace_nowrap())
}

/// A box with a tick: read, or in the commit. `None`: some of it.
pub fn tick(on: Option<bool>) -> Div {
    let full = on == Some(true);
    div()
        .size(px(15.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(rd(4.))
        .border_1()
        .border_color(c(if full { INK } else { BORDER_STRONG }))
        .when(full, |d| d.bg(c(INK)).child(icon("check", 10., BG)))
        .when(on.is_none(), |d| {
            d.child(div().w(px(7.)).h(px(1.5)).bg(c(INK2)))
        })
}

fn seen_tick(id: impl Into<gpui::ElementId>, on: Option<bool>, keys: String) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(24.))
        .px(px(7.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .rounded(rd(6.))
        .cursor_pointer()
        .hover(|d| d.bg(mellifer_ui::hover()))
        .child(tick(on))
        .child(text(
            "Seen",
            12.,
            if on == Some(true) { INK2 } else { MUTE },
        ))
        .tooltip(tip(keys))
}

pub fn file_row(
    l: &Look,
    f: usize,
    file: &ReviewFile,
    r: &Review,
    gap: bool,
    cx: &mut Context<MainView>,
) -> AnyElement {
    div()
        .w_full()
        .when(gap, |d| d.pt(dn(16.)))
        .child(file_bar(l, f, file, r, false, cx))
        .into_any_element()
}

/// A file's own line. Also what stays at the top while its lines pass by.
pub fn file_bar(
    l: &Look,
    f: usize,
    file: &ReviewFile,
    r: &Review,
    pinned: bool,
    cx: &mut Context<MainView>,
) -> Stateful<Div> {
    let of = l.of;
    let shut = l.show.is_shut(file) && !pinned;
    let (left, all) = rows::left(std::slice::from_ref(file));
    let said = r.comments.iter().filter(|c| c.path == file.path && !c.done);
    let said = said.count();
    let going = l.going.contains(&file.path);
    let picks = matches!(l.panel, Panel::Commit(_));
    let id = |what: &str| SharedString::from(format!("rf-{what}{pinned}-{f}"));
    let narrow = l.narrow();
    let was = file.was.as_deref().map(shown);
    div()
        .id(id(""))
        .w_full()
        .h(dn(36.))
        .pl(px(10.))
        .pr(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .bg(c(if pinned { BG } else { RAI }))
        .border_b_1()
        .border_color(c(LINE))
        .when(!pinned, |d| d.border_t_1())
        .when(going, |d| d.opacity(0.45))
        .cursor_pointer()
        .menu(cx, move |v| file_menu(v, of, f))
        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
            if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                match pinned {
                    true => acts::show(l, f, None),
                    false => acts::fold_file(l, f),
                }
            }
            cx.notify();
        }))
        .when(picks, |d| {
            d.child(
                div()
                    .id(id("pick"))
                    .child(tick(acts::file_picked(file, &l.skip)))
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                            acts::pick_file(l, f);
                        }
                        cx.notify();
                    })),
            )
        })
        .child(icon(
            if shut {
                "chevron-right"
            } else {
                "chevron-down"
            },
            12.,
            DIM,
        ))
        .child(path(&file.path, 13.))
        .children(was.map(|w| text(format!("was {w}"), 12., DIM).min_w_0().truncate()))
        .children(state(file).map(|(t, col)| text(t, 12., col).flex_none()))
        .child(counts(file.added, file.removed, 12.))
        .child(div().flex_1())
        .when(said > 0, |d| {
            d.child(text(acts::count(said, "comment"), 12., MUTE).flex_none())
        })
        .when(left > 0 && left < all && !narrow, |d| {
            d.child(text(format!("{left} of {all} left"), 12., DIM).flex_none())
        })
        .when(all > 0, |d| {
            let on = match left {
                0 => Some(true),
                n if n == all => Some(false),
                _ => None,
            };
            let b = seen_tick(id("seen"), on, "Mark all of this file as read".into());
            d.child(b.on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                acts::mark_file(v, of, f, cx);
            })))
        })
        .child(
            div()
                .id(id("more"))
                .p(px(5.))
                .rounded(rd(6.))
                .hover(|d| d.bg(mellifer_ui::hover()))
                .child(icon("more", 14., MUTE))
                .on_click(cx.listener(move |v, e: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    let items = file_menu(v, of, f);
                    context::open_left_of(v, e.position(), items, cx);
                })),
        )
}

fn file_menu(v: &MainView, of: ReviewOf, f: usize) -> Vec<context::Item> {
    let Some(l) = v.pages.changes.looks.get(&of) else {
        return Vec::new();
    };
    let Some(file) = l.all_files().get(f) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if v.page == crate::pages::Page::Session && file.state != FileState::Deleted {
        out.push(
            item("Open the file", move |v, w, cx| {
                acts::open_file(v, of, f, w, cx)
            })
            .icon("file"),
        );
    }
    let p = file.path.clone();
    out.push(
        item("Comment on this file", move |v, w, cx| {
            let spot = Spot {
                path: p.clone(),
                ..Default::default()
            };
            acts::write(v, of, spot, None, w, cx);
        })
        .icon("pencil"),
    );
    out.push(
        item("Take back this file", move |v, _, cx| {
            acts::undo(v, of, f, None, cx)
        })
        .icon("back"),
    );
    out.push(context::copy("Copy path", file.path.clone()));
    let all = |label: &'static str, shut: bool| {
        item(label, move |v, _, cx| {
            if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                acts::fold_all(l, shut);
            }
            cx.notify();
        })
    };
    out.push(all("Fold all files", true).sep());
    out.push(all("Open all files", false));
    out
}

fn note_row(f: &ReviewFile, n: Note) -> AnyElement {
    let own = f.note.as_deref().map(shown);
    let say = match n {
        _ if own.is_some() && !matches!(n, Note::LeftOut(_)) => own.unwrap_or_default(),
        Note::Binary => "Not text, so its changes can’t be shown here.".into(),
        Note::NoLines if f.was.is_some() => "Moved. No line in it changed.".into(),
        Note::NoLines => "No line in it changed.".into(),
        Note::LeftOut(n) => format!(
            "This file is too big to show whole: {} not shown. Open the file to read them.",
            match n {
                1 => "1 more part is".into(),
                n => format!("{n} more parts are"),
            }
        ),
    };
    div()
        .px(px(30.))
        .py(dn(12.))
        .child(text(say, 13., MUTE))
        .into_any_element()
}

// ------------------------------------------------------------------ parts

fn is_cur(l: &Look, h: &Hunk) -> bool {
    let cur = l.cur.as_ref().and_then(|c| c.1.as_ref());
    cur == Some(&h.id)
}

fn bar(on: bool) -> Div {
    div()
        .w(px(BAR))
        .h_full()
        .flex_none()
        .when(on, |d| d.bg(c(SAGE)))
}

fn part_row(l: &Look, f: usize, n: usize, h: &Hunk, cx: &mut Context<MainView>) -> AnyElement {
    let of = l.of;
    let on = is_cur(l, h);
    let folded = l.show.folds(h);
    let going = l.going.contains(&h.id);
    let picks = matches!(l.panel, Panel::Commit(_));
    let group = SharedString::from(format!("part-{f}-{n}"));
    let id = |what: &str| SharedString::from(format!("rp-{what}-{f}-{n}"));
    let count = |k| h.lines.iter().filter(|x| x.kind == k).count() as u32;
    let (added, removed) = (count(LineKind::Added), count(LineKind::Removed));
    let changed = h.lines.iter().find(|x| x.kind != LineKind::Same);
    let first = changed.and_then(|x| x.new.or(x.old));
    let within = match h.within.trim() {
        "" => format!("Line {}", first.unwrap_or(h.new_start)),
        w => shown(w),
    };
    let (click, seen) = (h.id.clone(), h.seen);
    let (mark, pick) = (h.id.clone(), h.id.clone());
    // For the others the buttons wait for the mouse.
    let hidden = move |d: Stateful<Div>, group: &SharedString| match on {
        true => d,
        false => d.invisible().group_hover(group, |s| s.visible()),
    };
    let act = |what: &str, label: &'static str, keys: &str| {
        let tipped = match keys {
            "" => label.to_string(),
            k => format!("{label} ({k})"),
        };
        hidden(quiet(id(what), label).tooltip(tip(tipped)), &group)
    };
    let mut d = div()
        .id(id(""))
        .group(group.clone())
        .w_full()
        .h(dn(30.))
        .flex()
        .items_center()
        .gap(px(6.))
        .pr(px(8.))
        .when(going, |d| d.opacity(0.45))
        .when(n > 0, |d| d.border_t_1().border_color(c(LINE)))
        .child(bar(on))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, _: &MouseDownEvent, _, cx| {
                if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                    l.set_cur(f, Some(n));
                }
                cx.notify();
            }),
        );
    if folded {
        d = d
            .cursor_pointer()
            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                    acts::fold_part(l, &click);
                }
                cx.notify();
            }));
    }
    if picks {
        d = d.child(
            div()
                .id(id("pick"))
                .ml(px(8.))
                .cursor_pointer()
                .child(tick(Some(!l.skip.contains(&h.id))))
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                        acts::pick_part(l, &pick);
                    }
                    cx.notify();
                })),
        );
    }
    d = d
        .child(
            mono_text(within, 12., if on { INK2 } else { DIM })
                .font_features(gpui::FontFeatures::disable_ligatures())
                .ml(px(8.))
                .min_w_0()
                .truncate(),
        )
        .when(folded, |d| {
            d.child(counts(added, removed, 11.))
                .child(text("Seen", 12., DIM))
        })
        .child(div().flex_1());
    if !folded {
        let why = h.why.as_ref().map(|w| {
            let mut say = String::new();
            if !w.asked.is_empty() {
                say.push_str(&format!("You asked: {}\n", clip(&w.asked, 240)));
            }
            if !w.said.is_empty() {
                say.push_str(&format!("It said: {}\n", clip(&w.said, 400)));
            }
            say + "Click to go to that moment in the chat."
        });
        let narrow = l.narrow();
        d = d
            .children(why.map(|w| {
                hidden(quiet(id("why"), "Why"), &group)
                    .tooltip(tip(w))
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        acts::why(v, of, Some((f, n)), cx);
                        cx.notify();
                    }))
            }))
            .when(!narrow, |d| {
                d.child(act("say", "Comment", "M").on_click(cx.listener(
                    move |v, _: &ClickEvent, window, cx| {
                        acts::press(v, acts::Do::Comment, window, cx);
                    },
                )))
            })
            .child(act("undo", "Undo", "U").on_click(cx.listener(
                move |v, _: &ClickEvent, _, cx| {
                    acts::undo(v, of, f, Some(n), cx);
                    cx.notify();
                },
            )));
    }
    let tick = seen_tick(
        id("seen"),
        Some(seen),
        "Read, on to the next (Space)".into(),
    );
    d.child(tick.on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
        cx.stop_propagation();
        acts::mark(v, of, vec![mark.clone()], !seen, cx);
    })))
    .into_any_element()
}

/// `s` on one line, not longer than `n` letters.
pub fn clip(s: &str, n: usize) -> String {
    let s = shown(&s.split_whitespace().collect::<Vec<_>>().join(" "));
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s,
    }
}

fn flag_row(f: &Flag) -> AnyElement {
    let bad = f.kind == FlagKind::Secret;
    div()
        .w_full()
        .pl(px(30.))
        .pr(px(16.))
        .py(px(3.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(icon("info", 13., if bad { RED } else { INK }))
                .child(
                    text(
                        super::frame::plain(&f.text),
                        13.,
                        if bad { RED } else { INK },
                    )
                    .font_weight(FontWeight::MEDIUM),
                ),
        )
        .into_any_element()
}

// ------------------------------------------------------------------ lines

fn width_of_numbers(l: &Look) -> gpui::Pixels {
    cs(FIGURE * l.figures.max(2) as f32 + 12.)
}

fn number(n: Option<u32>, w: gpui::Pixels) -> Div {
    div()
        .w(w)
        .flex_none()
        .pr(px(6.))
        .text_right()
        .children(n.map(|n| SharedString::from(n.to_string())))
}

/// Takes the click that starts a comment, on a line or down to another one.
fn numbers(
    l: &Look,
    ix: usize,
    side: usize,
    line: Option<(LineKind, Option<u32>, Option<u32>)>,
    cx: &mut Context<MainView>,
) -> Stateful<Div> {
    let of = l.of;
    let w = width_of_numbers(l);
    let one = l.show.two || l.narrow();
    let removed = match l.show.two {
        true => side == 0,
        false => line.is_some_and(|x| x.0 == LineKind::Removed),
    };
    let (kind, old, new) = line.unwrap_or_default();
    // The lines the open comment is about.
    let about = l.show.draft.as_ref().is_some_and(|d| {
        let f = l.rows.get(ix).and_then(rows::place);
        let path = f.and_then(|(f, _)| l.all_files().get(f)).map(|f| &f.path);
        path == Some(&d.path) && d.removed == removed && d.covers(if removed { old } else { new })
    });
    let sign = match kind {
        LineKind::Added => "+",
        LineKind::Removed => "−",
        LineKind::Same => " ",
    };
    div()
        .id(("num", ix * 2 + side))
        .h_full()
        .flex()
        .flex_none()
        .text_color(c(match kind {
            _ if about => SAGE,
            LineKind::Same => DIM,
            _ => MUTE,
        }))
        .when(!one, |d| d.child(number(old, w)).child(number(new, w)))
        .when(one, |d| d.child(number(if removed { old } else { new }, w)))
        .child(div().w(cs(12.)).flex_none().child(sign))
        .when(line.is_some(), |d| {
            d.cursor_pointer()
                .hover(|d| d.bg(mellifer_ui::selected()).text_color(c(INK)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, e: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let Some(l) = v.pages.changes.looks.get_mut(&of) else {
                            return;
                        };
                        // With Shift: from the lines that were picked to here.
                        let from = l.sel.filter(|s| e.modifiers.shift && s.removed == removed);
                        l.sel = Some(Sel {
                            from: from.map_or(ix, |s| s.from),
                            to: ix,
                            removed,
                        });
                        l.drag = true;
                        cx.notify();
                    }),
                )
        })
}

/// The text of a line, wrapped or moved sideways.
fn words(l: &Look, id: usize, line: &InkLine, color: u32) -> Div {
    let wrap = crate::prefs::DIFF_WRAP.on();
    let say = SelectableText::new(("dt", id), line.text.clone())
        .document_order(id as u64)
        .highlights(line.runs.iter().cloned());
    let cut = (line.cut > 0).then(|| format!("… {} more characters", line.cut).into());
    let more = cut.map(|t: SharedString| text(t, 11., DIM).ml(px(8.)).whitespace_nowrap());
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .text_color(c(color))
        .map(|d| match wrap {
            true => d.child(div().w_full().child(say)).children(more),
            false => d.child(
                div()
                    .ml(px(-l.x))
                    .flex()
                    .whitespace_nowrap()
                    .child(div().flex_none().child(say))
                    .children(more),
            ),
        })
}

fn ink_of(l: &Look, h: &Hunk, i: usize) -> InkLine {
    match (l.ink.get(&h.id), &l.colours) {
        (Some(ink), _) if ink.len() == h.lines.len() => ink[i].clone(),
        (_, Some(cs)) => ink::line(&h.lines[i], cs),
        _ => ink::plain(&h.lines[i].text),
    }
}

/// What stands behind a line. A line that only moved is nearly plain.
fn ground(d: &DiffLine) -> Option<gpui::Rgba> {
    let k = if mellifer_ui::theme::is_light() {
        0.13
    } else {
        0.10
    };
    match d.kind {
        LineKind::Same => None,
        _ if d.moved => Some(ca(INK, 0.045)),
        LineKind::Added => Some(ca(GREEN, k)),
        LineKind::Removed => Some(ca(RED, k)),
    }
}

/// What can't be seen in the words of a line.
fn unseen(h: &Hunk, i: usize) -> Option<SharedString> {
    let d = &h.lines[i];
    let mut out = Vec::new();
    if d.moved {
        out.push("moved");
    }
    if d.kind != LineKind::Same {
        // Said only where the two sides differ in it.
        let other = |x: &&DiffLine| x.kind != d.kind;
        if h.lines.iter().filter(other).any(|x| x.cr != d.cr) {
            out.push(if d.cr {
                "Windows line end"
            } else {
                "Unix line end"
            });
        }
        if d.no_end {
            out.push("no line end at the end of the file");
        }
    }
    (!out.is_empty()).then(|| out.join(" · ").into())
}

fn base(l: &Look, ix: usize, cx: &mut Context<MainView>) -> Stateful<Div> {
    let of = l.of;
    let sel = l.sel.map(|s| (s.from.min(s.to), s.from.max(s.to)));
    let on = sel.is_some_and(|(a, b)| ix >= a && ix <= b);
    let drag = l.drag;
    let wrap = crate::prefs::DIFF_WRAP.on();
    div()
        .id(("dl", ix))
        .w_full()
        .flex()
        .when(!wrap, |d| d.h(cs(LINE_H)))
        .when(wrap, |d| d.min_h(cs(LINE_H)))
        .font_family(mono())
        // `<=` must not look like another sign.
        .font_features(gpui::FontFeatures::disable_ligatures())
        .text_size(cs(12.5))
        .line_height(cs(LINE_H))
        .when(on, |d| d.bg(ca(SAGE, 0.18)))
        .when(drag, |d| {
            d.on_mouse_move(cx.listener(move |v, e: &MouseMoveEvent, _, cx| {
                let Some(l) = v.pages.changes.looks.get_mut(&of) else {
                    return;
                };
                if !e.dragging() {
                    return;
                }
                if let Some(s) = l.sel.as_mut().filter(|s| s.to != ix) {
                    s.to = ix;
                    cx.notify();
                }
            }))
        })
}

fn picked(l: &Look, ix: usize) -> bool {
    l.sel
        .is_some_and(|s| ix >= s.from.min(s.to) && ix <= s.from.max(s.to))
}

/// A click in the words makes this the part the keys are about.
fn focuses(
    d: Stateful<Div>,
    l: &Look,
    f: usize,
    n: usize,
    h: &Hunk,
    cx: &mut Context<MainView>,
) -> Stateful<Div> {
    let of = l.of;
    if is_cur(l, h) {
        return d;
    }
    d.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |v, _: &MouseDownEvent, _, cx| {
            if let Some(l) = v.pages.changes.looks.get_mut(&of) {
                l.set_cur(f, Some(n));
            }
            cx.notify();
        }),
    )
}

fn line_menu(
    d: Stateful<Div>,
    f: usize,
    n: usize,
    i: usize,
    of: ReviewOf,
    cx: &mut Context<MainView>,
) -> Stateful<Div> {
    d.menu(cx, move |v| {
        let Some(l) = v.pages.changes.looks.get(&of) else {
            return Vec::new();
        };
        let Some(h) = l.all_files().get(f).and_then(|x| x.hunks.get(n)) else {
            return Vec::new();
        };
        let new: Vec<&str> = h
            .lines
            .iter()
            .filter(|x| x.kind != LineKind::Removed)
            .map(|x| x.text.as_str())
            .collect();
        let mut out = Vec::new();
        if let Some(x) = h.lines.get(i) {
            out.push(context::copy("Copy line", x.text.clone()));
        }
        out.push(context::copy("Copy this part as it is now", new.join("\n")));
        out.push(
            item("Take back this part", move |v, _, cx| {
                acts::undo(v, of, f, Some(n), cx)
            })
            .icon("back")
            .sep(),
        );
        out.extend(file_menu(v, of, f));
        out
    })
}

fn line_row(
    l: &Look,
    ix: usize,
    f: usize,
    n: usize,
    i: usize,
    h: &Hunk,
    cx: &mut Context<MainView>,
) -> AnyElement {
    let d = &h.lines[i];
    let dim = l.going.contains(&h.id);
    let row = base(l, ix, cx)
        .when_some(ground(d).filter(|_| !picked(l, ix)), |r, g| r.bg(g))
        .when(dim, |r| r.opacity(0.45))
        .child(bar(is_cur(l, h)))
        .child(numbers(l, ix, 0, Some((d.kind, d.old, d.new)), cx))
        .child(words(
            l,
            ix * 2,
            &ink_of(l, h, i),
            if d.moved { MUTE } else { INK2 },
        ))
        .children(tail(h, i));
    let row = focuses(row, l, f, n, h, cx);
    line_menu(row, f, n, i, l.of, cx).into_any_element()
}

/// The note at the right edge of a line: it stays there when lines are long.
fn tail(h: &Hunk, i: usize) -> Option<Div> {
    let say = unseen(h, i)?;
    // "moved" once for a run of lines, not on each.
    let same = |j: usize| unseen(h, j).as_ref() == Some(&say) && h.lines[j].kind == h.lines[i].kind;
    if i > 0 && same(i - 1) {
        return None;
    }
    Some(
        text(say, 11., DIM)
            .flex_none()
            .px(px(8.))
            .line_height(cs(LINE_H))
            .whitespace_nowrap(),
    )
}

fn pair_row(
    l: &Look,
    ix: usize,
    f: usize,
    n: usize,
    (a, b): (Option<usize>, Option<usize>),
    h: &Hunk,
    cx: &mut Context<MainView>,
) -> AnyElement {
    let sel = l.sel.filter(|_| picked(l, ix));
    let mut half = |i: Option<usize>, side: usize| {
        let d = i.map(|i| &h.lines[i]);
        let hot = sel.is_some_and(|s| s.removed == (side == 0));
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .when(side == 1, |r| r.border_l_1().border_color(c(LINE)))
            .when_some(d.and_then(ground), |r, g| r.bg(g))
            .when(d.is_none(), |r| r.bg(ca(INK, 0.02)))
            .when(hot, |r| r.bg(ca(SAGE, 0.18)))
            .child(numbers(l, ix, side, d.map(|d| (d.kind, d.old, d.new)), cx))
            .children(i.map(|i| {
                let color = if h.lines[i].moved { MUTE } else { INK2 };
                words(l, ix * 2 + side, &ink_of(l, h, i), color)
            }))
            // Said once: on the side it is about.
            .children(
                i.filter(|i| h.lines[*i].kind != LineKind::Same)
                    .and_then(|i| tail(h, i)),
            )
    };
    let (left, right) = (half(a, 0), half(b, 1));
    let row = base(l, ix, cx)
        .bg(gpui::transparent_black())
        .when(l.going.contains(&h.id), |r| r.opacity(0.45))
        .child(bar(is_cur(l, h)))
        .child(left)
        .child(right);
    let row = focuses(row, l, f, n, h, cx);
    line_menu(row, f, n, b.or(a).unwrap_or_default(), l.of, cx).into_any_element()
}

fn open_row(
    l: &Look,
    ix: usize,
    _f: usize,
    n: usize,
    no: u32,
    file: &ReviewFile,
    cx: &mut Context<MainView>,
) -> AnyElement {
    let read = l.show.opened.get(&file.path);
    let say = read.and_then(|r| r.lines.get(no as usize - 1).cloned());
    let shift = rows::gap(file, n, read).map_or(0, |g| g.shift);
    let old = u32::try_from(i64::from(no) + shift).ok();
    let line = ink::plain(&say.unwrap_or_default());
    let nums = Some((LineKind::Same, old, Some(no)));
    let mut row = base(l, ix, cx).child(bar(false));
    if l.show.two {
        row = row
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .child(numbers(l, ix, 0, nums, cx))
                    .child(words(l, ix * 2, &line, MUTE)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .border_l_1()
                    .border_color(c(LINE))
                    .child(numbers(l, ix, 1, nums, cx))
                    .child(words(l, ix * 2 + 1, &line, MUTE)),
            );
    } else {
        row = row
            .child(numbers(l, ix, 0, nums, cx))
            .child(words(l, ix * 2, &line, MUTE));
    }
    row.into_any_element()
}

fn gap_row(
    l: &Look,
    f: usize,
    n: usize,
    file: &ReviewFile,
    cx: &mut Context<MainView>,
) -> AnyElement {
    let of = l.of;
    let read = l.show.opened.get(&file.path);
    let open = read.and_then(|r| r.open.get(&n).copied());
    let (a, b) = open.unwrap_or_default();
    let reading = open.is_some() && read.is_some_and(|r| r.lines.is_empty());
    let len = rows::gap(file, n, read).and_then(|g| g.len());
    let left = len.map(|x| x.saturating_sub(a).saturating_sub(b));
    let say = match left {
        _ if reading => "Reading the file…".to_string(),
        Some(1) => "1 unchanged line".into(),
        Some(x) => format!("{x} unchanged lines"),
        None => "The rest of the file".into(),
    };
    let more = left.is_none_or(|x| x > rows::STEP);
    let go = |id: &'static str, mark: &'static str, how: Open, cx: &mut Context<MainView>| {
        div()
            .id(SharedString::from(format!("{id}-{f}-{n}")))
            .size(px(22.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(rd(6.))
            .cursor_pointer()
            .hover(|d| d.bg(mellifer_ui::hover()))
            .child(icon(mark, 12., DIM))
            .tooltip(tip(format!("Show {} more lines", rows::STEP)))
            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                acts::unfold(v, of, f, n, how, cx);
                cx.notify();
            }))
    };
    // Down: under the part above. Up: over the part below.
    let down = (more && n > 0).then(|| go("gd", "chevron-down", Open::Down, cx));
    let up = (more && n < file.hunks.len()).then(|| go("gu", "chevron-up", Open::Up, cx));
    div()
        .id(SharedString::from(format!("gap-{f}-{n}")))
        .w_full()
        .h(dn(28.))
        .pl(px(8.))
        .flex()
        .items_center()
        .gap(px(4.))
        .cursor_pointer()
        .hover(|d| d.bg(ca(INK, 0.03)))
        .children(down)
        .children(up)
        .child(text(say, 12., DIM).ml(px(4.)))
        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
            acts::unfold(v, of, f, n, Open::All, cx);
            cx.notify();
        }))
        .into_any_element()
}

// --------------------------------------------------------------- comments

fn card() -> Div {
    div()
        .w_full()
        .max_w(px(720.))
        .rounded(rd(10.))
        .border_1()
        .border_color(c(LINE2))
        .bg(c(POP))
        .px(px(14.))
        .py(px(10.))
        .flex()
        .flex_col()
        .gap(px(6.))
}

fn around(card: Div) -> Div {
    div()
        .w_full()
        .pl(px(30.))
        .pr(px(16.))
        .py(px(6.))
        .child(card)
}

/// "line 4" or "lines 4–6", when it isn't right under them.
fn lines_of(s: &Spot) -> Option<String> {
    let n = s.line?;
    let more = s.quote.split('\n').count() as u32 - 1;
    Some(match more {
        0 => format!("line {n}"),
        _ => format!("lines {n}–{}", n + more),
    })
}

fn comment_row(l: &Look, m: &ReviewComment, cx: &mut Context<MainView>) -> AnyElement {
    let of = l.of;
    let id = m.id;
    let spot = Spot::of(m);
    let who = match m.by_agent {
        true => frame::looker(l),
        false => "You",
    };
    let here = l.all_files().iter().any(|f| f.path == m.path);
    let mut place = Vec::new();
    if !here {
        place.push(shown(&m.path));
    }
    place.extend(lines_of(&spot).filter(|_| !here || spot.quote.contains('\n')));
    if spot.line.is_none() && !m.quote.is_empty() {
        place.push("its line is gone".into());
    }
    let place = (!place.is_empty()).then(|| place.join(", "));
    let state = match (m.sent, m.by_agent) {
        (true, _) => "Sent",
        (false, true) if matches!(of, ReviewOf::Goal(_)) => "Its remark",
        (false, false) if matches!(of, ReviewOf::Goal(_)) => "For you only",
        (false, true) => "Its remark, not sent",
        (false, false) => "Not sent yet",
    };
    let quote = (spot.line.is_none() || !here) && !m.quote.is_empty();
    let edit = m.clone();
    let done = m.clone();
    let key = |w: &str| SharedString::from(format!("rc-{w}-{id}"));
    around(
        card()
            .when(m.sent, |d| d.opacity(0.75))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(text(who, 12., INK2).font_weight(FontWeight::MEDIUM))
                    .children(place.map(|p| text(p, 12., DIM).min_w_0().truncate()))
                    .child(text(state, 12., DIM).flex_none())
                    .child(div().flex_1())
                    .when(!m.sent, |d| {
                        d.child(quiet(key("edit"), "Edit").on_click(cx.listener(
                            move |v, _: &ClickEvent, window, cx| {
                                let old = Some((edit.id, edit.text.clone()));
                                acts::write(v, of, Spot::of(&edit), old, window, cx);
                            },
                        )))
                    })
                    .child(
                        quiet(key("done"), if m.sent { "Done" } else { "Delete" }).on_click(
                            cx.listener(move |v, _: &ClickEvent, _, cx| {
                                acts::close_comment(v, of, done.clone(), !done.sent, cx);
                            }),
                        ),
                    ),
            )
            .when(quote, |d| {
                d.child(
                    mono_text(clip(&m.quote, 160), 12., DIM)
                        .pl(px(8.))
                        .border_l_2()
                        .border_color(c(LINE2)),
                )
            })
            .child(text(shown_text(&m.text), 14., INK)),
    )
    .into_any_element()
}

/// Many lines stay many lines.
fn shown_text(t: &str) -> String {
    t.lines().map(shown).collect::<Vec<_>>().join("\n")
}

fn draft_row(v: &MainView, l: &Look, cx: &mut Context<MainView>) -> AnyElement {
    let of = l.of;
    let (Some(d), Some(s)) = (&l.draft, &l.show.draft) else {
        return div().into_any_element();
    };
    let what = match lines_of(s) {
        None => format!("About {}", shown(&s.path)),
        Some(p) if s.removed => format!("About {p}, before the change"),
        Some(p) => format!("About {p}"),
    };
    let who = super::writer(v, of);
    around(
        card()
            .border_color(c(BORDER_HOLD))
            // Keys are letters here.
            .capture_action(cx.listener(move |v, a: &Enter, window, cx| {
                if !a.shift {
                    acts::save(v, of, window, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(move |v, _: &Escape, window, cx| {
                acts::stop_writing(v, of, cx);
                v.focus_page(window, cx);
                cx.stop_propagation();
            }))
            .own_menu()
            .child(text(what, 12., DIM))
            .child(
                Textarea::new(&d.input)
                    .appearance(false)
                    .xsmall()
                    .p_0()
                    .text_size(ts(14.))
                    .line_height(ts(21.))
                    .font_family(mellifer_ui::sans()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text(
                            match of {
                                ReviewOf::Goal(_) => {
                                    "A note for you. Nobody works on this goal any more".into()
                                }
                                _ => format!("{who} gets it when you send your comments"),
                            },
                            12.,
                            DIM,
                        )
                        .min_w_0()
                        .truncate(),
                    )
                    .child(div().flex_1())
                    .child(quiet("draft-no", "Cancel").on_click(cx.listener(
                        move |v, _: &ClickEvent, window, cx| {
                            acts::stop_writing(v, of, cx);
                            v.focus_page(window, cx);
                        },
                    )))
                    .child(
                        button_sm(BtnKind::Primary)
                            .id("draft-yes")
                            .cursor_pointer()
                            .child(if d.id == 0 { "Add comment" } else { "Save" })
                            .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| {
                                acts::save(v, of, window, cx);
                            })),
                    ),
            ),
    )
    .into_any_element()
}

/// The lines were picked: write about them.
pub fn dropped(v: &mut MainView, of: ReviewOf, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(l) = v.pages.changes.looks.get_mut(&of) else {
        return;
    };
    if !std::mem::take(&mut l.drag) {
        return;
    }
    let spot = l.sel.and_then(|s| acts::spot(l, s.from, s.to, s.removed));
    match spot {
        Some(s) => acts::write(v, of, s, None, window, cx),
        None => l.sel = None,
    }
    cx.notify();
}

/// The review as it is now, for a list that outlives a frame.
pub fn files_of(v: &MainView, of: ReviewOf) -> Option<Arc<Review>> {
    v.pages.changes.looks.get(&of)?.review.clone()
}
