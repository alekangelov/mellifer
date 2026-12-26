//! Settings › Keyboard shortcuts, and the `?` sheet: the table in `keys.rs`,
//! with the user's changes. A click on a key waits for a new one.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder,
};
use mellifer_ui::{BtnKind, button_sm, c, color::*, icon, kbd, kbd_colored, px, text};

use crate::keys::{self, ALL, Chord, Cmd, DIGITS, Keys, NEXT_KEY};
use crate::toast;
use crate::view::{MainView, tip};

/// New keys for a command, while they are pressed.
pub struct Capture {
    id: &'static str,
    /// Which of its keys they replace; a further one if there is none.
    ix: usize,
    keys: Keys,
    /// When the last one was pressed.
    at: Instant,
    /// Who has them now. Enter takes them over.
    clash: Vec<&'static Cmd>,
    refused: Option<&'static str>,
}

fn start(v: &mut MainView, id: &'static str, ix: usize, cx: &mut Context<MainView>) {
    v.keys.capture = Some(Capture {
        id,
        ix,
        keys: Vec::new(),
        at: Instant::now(),
        clash: Vec::new(),
        refused: None,
    });
    cx.notify();
}

/// A key while Settings waits for one.
pub fn pressed(v: &mut MainView, mut ch: Chord, cx: &mut Context<MainView>) {
    let Some(cap) = &mut v.keys.capture else {
        return;
    };
    cx.notify();
    if ch.bare() {
        match ch.key.as_str() {
            "escape" => {
                v.keys.capture = None;
                return;
            }
            "enter" if !cap.clash.is_empty() => return apply(v),
            "backspace" => {
                let (id, ix) = (cap.id, cap.ix);
                return remove(v, id, ix);
            }
            _ => {}
        }
    }
    if cap.id == "tab.nth" && matches!(ch.key.as_bytes(), [b'1'..=b'9']) {
        ch.key = DIGITS.into();
    }
    // After an answer the next key starts over.
    if !cap.clash.is_empty() || cap.refused.is_some() || cap.keys.len() == 2 {
        cap.keys.clear();
        cap.clash.clear();
        cap.refused = None;
    }
    cap.keys.push(ch);
    cap.at = Instant::now();
    // A letter can be the first of two: `G B`.
    if cap.keys.len() == 1 && cap.keys[0].types() {
        let at = cap.at;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NEXT_KEY).await;
            let _ = this.update(cx, |v, cx| {
                if v.keys.capture.as_ref().is_some_and(|c| c.at == at) {
                    settle(v);
                    cx.notify();
                }
            });
        })
        .detach();
        return;
    }
    settle(v);
}

/// The keys are complete: use them, or say what is wrong.
fn settle(v: &mut MainView) {
    let Some(cap) = &v.keys.capture else { return };
    let refused = keys::refused(cap.id, &cap.keys);
    let clash = v.keys.clashes(cap.id, &cap.keys);
    let fine = refused.is_none() && clash.is_empty();
    if let Some(cap) = &mut v.keys.capture {
        cap.refused = refused;
        cap.clash = clash;
    }
    if fine {
        apply(v);
    }
}

fn apply(v: &mut MainView) {
    let Some(cap) = v.keys.capture.take() else {
        return;
    };
    for other in &cap.clash {
        v.keys.take(other.id, &cap.keys);
    }
    let mut all = v.keys.of(cap.id).to_vec();
    if all.contains(&cap.keys) {
        return;
    }
    if cap.ix < all.len() {
        all[cap.ix] = cap.keys;
    } else {
        all.push(cap.keys);
    }
    v.keys.set(cap.id, all);
    save(v);
}

fn remove(v: &mut MainView, id: &str, ix: usize) {
    v.keys.capture = None;
    let mut all = v.keys.of(id).to_vec();
    if ix < all.len() {
        all.remove(ix);
        v.keys.set(id, all);
        save(v);
    }
}

fn save(v: &mut MainView) {
    if let Err(e) = v.keys.save(v.model.demo) {
        toast::error(v, format!("Couldn't save your keys: {e}"));
    }
}

fn reset_all(v: &mut MainView, cx: &mut Context<MainView>) {
    let before = RefCell::new(Some(v.keys.reset_all()));
    save(v);
    let undo = Rc::new(move |v: &mut MainView| {
        if let Some(k) = before.borrow_mut().take() {
            v.keys = k;
            save(v);
        }
    });
    toast::push_undo(v, "All keys are back to how they came", undo);
    cx.notify();
}

fn heading(t: &'static str) -> Div {
    text(t, 13., MUTE)
        .font_weight(FontWeight::MEDIUM)
        .mt(px(16.))
        .mb(px(2.))
}

fn line(label: &'static str) -> Div {
    div()
        .min_h(px(34.))
        .flex()
        .items_center()
        .gap(px(6.))
        .border_b_1()
        .border_color(c(LINE))
        .child(text(label, 14., INK2).flex_1().min_w_0())
}

/// The commands of this user, in groups.
fn groups(v: &MainView) -> Vec<(&'static str, Vec<&'static Cmd>)> {
    let mut out: Vec<(&'static str, Vec<&'static Cmd>)> = Vec::new();
    for cmd in ALL.iter().filter(|c| c.shown(v)) {
        match out.iter_mut().find(|(g, _)| *g == cmd.group) {
            Some((_, all)) => all.push(cmd),
            None => out.push((cmd.group, vec![cmd])),
        }
    }
    out
}

fn small(id: String, glyph: &'static str, hint: &'static str) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .size(px(22.))
        .rounded(px(6.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(mellifer_ui::hover()))
        .active(|s| s.bg(mellifer_ui::pressed()))
        .child(icon(glyph, 12., MUTE))
        .tooltip(tip(hint))
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let lead = "Click a key to change it. A letter by itself works while you aren’t typing.";
    let title = div()
        .flex_1()
        .min_w_0()
        .child(text("Keyboard shortcuts", 20., INK).font_weight(FontWeight::SEMIBOLD))
        .child(text(lead, 13., MUTE).mt(px(4.)));
    let top = div().flex().items_start().gap(px(16.)).child(title);
    let mut out = div()
        .flex()
        .flex_col()
        .child(top.when(v.keys.any_changed(), |d| {
            d.child(
                button_sm(BtnKind::Default)
                    .id("keys-reset")
                    .flex_none()
                    .cursor_pointer()
                    .child("Reset all")
                    .on_click(cx.listener(|v, _: &ClickEvent, _, cx| reset_all(v, cx))),
            )
        }));
    for (group, all) in groups(v) {
        out = out.child(heading(group));
        out = out.children(all.into_iter().map(|cmd| row(v, cmd, cx)));
    }
    out = out.child(heading("In the message box, always the same"));
    out.children(fixed().into_iter().map(|(label, k)| line(label).child(k)))
}

/// The message box's keys: what they do, and the key's cap.
fn fixed() -> Vec<(&'static str, Div)> {
    let all = keys::fixed(crate::prefs::SEND.index() == 0).into_iter();
    all.map(|(label, k)| {
        let k = keys::parse_keys(k).unwrap_or_default();
        (label, kbd(keys::show_keys(&k)))
    })
    .collect()
}

fn row(v: &MainView, cmd: &'static Cmd, cx: &mut Context<MainView>) -> AnyElement {
    let id = cmd.id;
    let cap = v.keys.capture.as_ref().filter(|c| c.id == id);
    let all = v.keys.of(id);
    let mut r = line(cmd.label).group("key-row");
    if v.keys.is_changed(id) {
        let reset = small(format!("reset:{id}"), "reload", "Back to the default");
        r = r.child(reset.on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
            v.keys.reset(id);
            save(v);
            cx.notify();
        })));
    }
    for (ix, k) in all.iter().enumerate() {
        r = r.child(match cap.filter(|c| c.ix == ix) {
            Some(cap) => waiting(cap).into_any_element(),
            None => cap_button(id, ix, keys::show_keys(k), cx).into_any_element(),
        });
    }
    match cap.filter(|c| c.ix >= all.len()) {
        Some(cap) => r = r.child(waiting(cap)),
        None if all.is_empty() => r = r.child(cap_button(id, 0, "None".into(), cx)),
        None => {
            let at = all.len();
            let add = small(format!("add:{id}"), "plus", "Another key for it");
            r = r.child(
                add.opacity(0.)
                    .group_hover("key-row", |s| s.opacity(1.))
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| start(v, id, at, cx))),
            );
        }
    }
    let Some(cap) = cap else {
        return r.into_any_element();
    };
    div()
        .id(SharedString::from(format!("capture:{id}")))
        .border_b_1()
        .border_color(c(LINE))
        .child(r.border_b_0())
        .child(answer(cap, cx))
        .on_mouse_down_out(cx.listener(|v, _, _, cx| {
            v.keys.capture = None;
            cx.notify();
        }))
        .into_any_element()
}

fn cap_button(
    id: &'static str,
    ix: usize,
    shown: String,
    cx: &mut Context<MainView>,
) -> Stateful<Div> {
    div()
        .id(SharedString::from(format!("key:{id}:{ix}")))
        .cursor_pointer()
        .rounded(px(4.))
        .hover(|s| s.bg(mellifer_ui::selected()))
        .child(kbd_colored(shown, KBD, LINE2, INK2))
        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| start(v, id, ix, cx)))
}

/// In place of the key that is being changed.
fn waiting(cap: &Capture) -> Div {
    let shown = if cap.keys.is_empty() {
        "Press the new keys".to_string()
    } else {
        keys::show_keys(&cap.keys)
    };
    kbd_colored(shown, SAGEB, SAGE_LINE, INK)
}

/// Under the row: what can be pressed, or what is wrong with the keys.
fn answer(cap: &Capture, cx: &mut Context<MainView>) -> Div {
    let d = div()
        .pb(px(8.))
        .flex()
        .items_center()
        .justify_end()
        .gap(px(8.));
    if let Some(why) = cap.refused {
        return d.child(text(format!("{why}. Press other keys."), 12., RED));
    }
    if cap.clash.is_empty() {
        return d.child(text("Esc cancels, Backspace takes it away", 12., DIM));
    }
    let who: Vec<_> = cap.clash.iter().take(2).map(|c| c.label).collect();
    let more = match cap.clash.len() - who.len() {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    let what = format!("Used by “{}”{more}", who.join("”, “"));
    let take = button_sm(BtnKind::Default)
        .id("key-take")
        .cursor_pointer()
        .child("Use it here")
        .child(kbd("Enter"))
        .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
            apply(v);
            cx.notify();
        }));
    d.child(text(what, 12., AMB)).child(take)
}

/// For the `?` sheet: the same rows, only to look at, in `n` columns.
pub fn columns(v: &MainView, n: usize) -> Div {
    let show = |cmd: &Cmd| {
        let caps = v.keys.of(cmd.id).iter().map(|k| kbd(keys::show_keys(k)));
        line(cmd.label).min_h(px(26.)).children(caps)
    };
    let mut all: Vec<(&'static str, Vec<Div>)> = Vec::new();
    for (group, cmds) in groups(v) {
        // A command without keys has nothing to show here.
        let with = cmds.into_iter().filter(|c| !v.keys.of(c.id).is_empty());
        all.push((group, with.map(show).collect()));
    }
    let rows = fixed().into_iter();
    let rows = rows.map(|(label, k)| line(label).min_h(px(26.)).child(k));
    all.push(("In the message box", rows.collect()));

    let col = || (0, div().flex_1().flex_basis(px(0.)).min_w_0());
    let mut cols: Vec<(usize, Div)> = (0..n.max(1)).map(|_| col()).collect();
    for (title, rows) in all.into_iter().filter(|(_, r)| !r.is_empty()) {
        // Into the shortest one.
        let to = (0..cols.len()).min_by_key(|i| cols[*i].0).unwrap_or(0);
        let (high, d) = std::mem::replace(&mut cols[to], (0, div()));
        cols[to] = (
            high + rows.len() + 2,
            d.child(heading(title)).children(rows),
        );
    }
    let cols = cols.into_iter().map(|(_, d)| d);
    div().flex().items_start().gap(px(32.)).children(cols)
}
