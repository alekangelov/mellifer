//! What the terminal can do besides being one: find in what it printed, copy
//! and paste. The keys for it are in `keys.rs`.

use std::time::{Duration, Instant};

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Direction, Line, Point as Cell};
use alacritty_terminal::term::search::{Match, RegexIter, RegexSearch};
use alacritty_terminal::term::{Term, TermMode};
use gpui::{
    AnyElement, AppContext, ClickEvent, Context, Div, Entity, Focusable, InteractiveElement,
    IntoElement, Keystroke, ParentElement, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder,
};
use gpui_component::input::{Input, InputState};
use mellifer_ui::{BtnKind, button_sm, color::*, icon, kbd, mono_text, px, rd, text, ts};

use crate::tabs::front_key;
use crate::term::TermPane;
use crate::view::{MainView, tip};

/// The most places that are counted and lit.
const MOST: usize = 9_999;
/// While the shell writes, look again no sooner than this.
const AGAIN: Duration = Duration::from_millis(250);

/// The open search box.
pub struct Find {
    /// Its terminal.
    pub key: String,
    input: Entity<InputState>,
    /// What the lit places are for.
    asked: String,
    regex: Option<RegexSearch>,
    /// How much had been printed when they were looked for.
    fed: u64,
    again: Instant,
    /// A repaint is coming to look again.
    waits: bool,
}

/// A paste of several lines that waits for a yes.
pub struct Ask {
    pub key: String,
    text: String,
}

// -------------------------------------------------------------- the front one

fn front(v: &MainView) -> Option<&TermPane> {
    v.stabs.terms.get(&front_key(v)?)
}

pub fn terminal_in_front(v: &MainView) -> bool {
    front(v).is_some()
}

pub fn terminal_selected(v: &MainView) -> bool {
    front(v).is_some_and(TermPane::has_selection)
}

pub fn term_copy(v: &mut MainView, _: &mut Window, cx: &mut Context<MainView>) {
    if let Some(p) = front(v) {
        p.copy(cx);
        cx.notify();
    }
}

pub fn term_paste(v: &mut MainView, _: &mut Window, cx: &mut Context<MainView>) {
    if let Some(key) = front_key(v) {
        paste(v, &key, cx);
    }
}

/// A screen up or down.
pub fn term_page(v: &mut MainView, up: bool, cx: &mut Context<MainView>) {
    if let Some(p) = front(v) {
        let by = if up { Scroll::PageUp } else { Scroll::PageDown };
        p.grid(|g| g.term.scroll_display(by));
        cx.notify();
    }
}

// --------------------------------------------------------------------- paste

/// Paste the clipboard into the terminal `key`.
pub fn paste(v: &mut MainView, key: &str, cx: &mut Context<MainView>) {
    if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
        paste_text(v, key, &text, cx);
    }
}

/// A shell that doesn't know what is pasted runs each line at once, so several
/// lines are asked about.
pub fn paste_text(v: &mut MainView, key: &str, text: &str, cx: &mut Context<MainView>) {
    let Some(p) = v.stabs.terms.get(key).filter(|p| p.is_live()) else {
        return;
    };
    let knows = p.grid(|g| g.term.mode().contains(TermMode::BRACKETED_PASTE));
    match to_paste(text, knows) {
        Ok(text) => p.paste(text),
        Err(text) => {
            v.stabs.ask = Some(Ask {
                key: key.into(),
                text: text.into(),
            });
        }
    }
    cx.notify();
}

/// What to paste, or what to ask about. The end of a single line is left out:
/// it would run before anyone has read it.
fn to_paste(text: &str, knows: bool) -> Result<&str, &str> {
    if knows {
        return Ok(text);
    }
    let text = text.trim_end_matches(['\r', '\n']);
    if text.contains(['\r', '\n']) {
        Err(text)
    } else {
        Ok(text)
    }
}

fn answer(v: &mut MainView, yes: bool, cx: &mut Context<MainView>) {
    let Some(ask) = v.stabs.ask.take() else {
        return;
    };
    if yes && let Some(p) = v.stabs.terms.get(&ask.key) {
        p.paste(&ask.text);
    }
    cx.notify();
}

// ---------------------------------------------------------------------- find

/// Open the search box of the terminal in front, with what is selected.
pub fn find_open(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(key) = front_key(v) else { return };
    let Some(p) = v.stabs.terms.get(&key) else {
        return;
    };
    let picked = p.grid(|g| g.term.selection_to_string());
    let picked = picked.filter(|t| !t.is_empty() && !t.contains('\n'));
    if v.stabs.find.as_ref().is_none_or(|f| f.key != key) {
        close(v, window, cx);
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
        cx.observe(&input, |_, _, cx| cx.notify()).detach();
        v.stabs.find = Some(Find {
            key,
            input,
            asked: String::new(),
            regex: None,
            fed: 0,
            again: Instant::now(),
            waits: false,
        });
    }
    if let Some(f) = &v.stabs.find {
        f.input.update(cx, |s, cx| {
            if let Some(t) = picked {
                s.set_value(t, window, cx);
            }
            s.focus(window, cx);
        });
    }
    cx.notify();
}

pub fn close(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let Some(f) = v.stabs.find.take() else { return };
    if let Some(p) = v.stabs.terms.get(&f.key) {
        p.grid(|g| g.marks.clear_hits());
        if let Some(h) = &p.focus {
            window.focus(h, cx);
        }
    }
    cx.notify();
}

/// The keys of the search box and of the question about a paste. They come
/// before all others; returns whether it was one.
pub fn key(
    v: &mut MainView,
    ks: &Keystroke,
    window: &mut Window,
    cx: &mut Context<MainView>,
) -> bool {
    if v.stabs.ask.is_some() && v.stabs.terms.focused(window).is_some() {
        let yes = ks.key == "enter";
        answer(v, yes, cx);
        // Any other key means no, and is typed.
        return yes || ks.key == "escape";
    }
    let Some(f) = &v.stabs.find else { return false };
    if !f.input.focus_handle(cx).is_focused(window) {
        return false;
    }
    let m = &ks.modifiers;
    match ks.key.as_str() {
        _ if m.control || m.alt || m.platform => return false,
        "escape" => close(v, window, cx),
        // The newest is at the bottom, so the next one is above.
        "enter" => step(v, m.shift, cx),
        "up" => step(v, false, cx),
        "down" => step(v, true, cx),
        _ => return false,
    }
    true
}

/// Go to the next place below, or above.
fn step(v: &mut MainView, down: bool, cx: &mut Context<MainView>) {
    let Some(p) = v
        .stabs
        .find
        .as_ref()
        .and_then(|f| v.stabs.terms.get(&f.key))
    else {
        return;
    };
    p.grid(|g| {
        let n = g.marks.hits.len();
        if n > 0 {
            let by = if down { 1 } else { n - 1 };
            g.marks.at = (g.marks.at + by) % n;
            g.show_hit();
        }
    });
    cx.notify();
}

/// Before drawing the terminal `key`: look again if other words are asked
/// for, or more was printed. Only called while a search box is open.
pub fn settle(v: &mut MainView, key: &str, cx: &mut Context<MainView>) {
    let Some(f) = v.stabs.find.as_mut().filter(|f| f.key == key) else {
        return;
    };
    let Some(p) = v.stabs.terms.get(key) else {
        return;
    };
    let q = f.input.read(cx).value().to_string();
    let new = q != f.asked;
    if !new && (f.regex.is_none() || p.grid(|g| g.fed) == f.fed) {
        return;
    }
    let now = Instant::now();
    if !new && now < f.again {
        // The last output may be the last for long.
        if !f.waits {
            f.waits = true;
            let wait = f.again - now;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |v, cx| {
                    if let Some(f) = &mut v.stabs.find {
                        f.waits = false;
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        return;
    }
    if new {
        f.regex = pattern(&q);
        f.asked = q;
    }
    f.fed = p.grid(|g| {
        let was = g.marks.current(&g.term);
        let hits = f.regex.as_mut().map(|r| every(&g.term, r));
        let hits = hits.unwrap_or_default();
        // The last one on screen, or the one it was.
        let seen = g.term.screen_lines() as i32 - 1 - g.term.grid().display_offset() as i32;
        let near = was.filter(|_| !new);
        let near = near.unwrap_or(Cell::new(Line(seen), Column(g.term.columns())));
        let at = hits.partition_point(|h| *h.start() <= near);
        g.marks.set_hits(hits, at.saturating_sub(1), &g.term);
        if new {
            g.show_hit();
        }
        g.fed
    });
    f.again = now + AGAIN.max(now.elapsed() * 20);
}

/// `q` as it is written; without a capital letter, capitals don't matter.
fn pattern(q: &str) -> Option<RegexSearch> {
    if q.is_empty() {
        return None;
    }
    let mut s = String::new();
    for ch in q.chars() {
        if ch.is_ascii_punctuation() {
            s.push('\\');
        }
        s.push(ch);
    }
    // `\<` and `\>` would be the edges of a word.
    let s = s.replace("\\<", "<").replace("\\>", ">");
    RegexSearch::new(&s).ok()
}

/// Every place it is at, from the top.
fn every<T>(term: &Term<T>, regex: &mut RegexSearch) -> Vec<Match> {
    let from = Cell::new(term.topmost_line(), Column(0));
    let to = Cell::new(term.bottommost_line(), term.last_column());
    RegexIter::new(from, to, Direction::Right, term, regex)
        .take(MOST)
        .collect()
}

// ------------------------------------------------------------------- drawing

fn small(id: &'static str, glyph: &'static str, hint: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .size(px(24.))
        .rounded(rd(6.))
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

/// What floats over the terminal `key`: the search box, the question about a
/// paste, and where a link goes.
pub fn over(v: &MainView, key: &str, cx: &mut Context<MainView>) -> Vec<AnyElement> {
    let mut out = Vec::new();
    if let Some(f) = v.stabs.find.as_ref().filter(|f| f.key == key) {
        out.push(find_box(v, f, cx));
    }
    if let Some(a) = v.stabs.ask.as_ref().filter(|a| a.key == key) {
        out.push(question(a, cx));
    }
    if let Some(l) = v.stabs.link.as_ref().filter(|l| l.key == key) {
        out.push(
            mellifer_ui::float()
                .absolute()
                .left(px(10.))
                .bottom(px(10.))
                .max_w(px(560.))
                .px(px(10.))
                .py(px(4.))
                .child(mono_text(l.says.clone(), 12., INK2).truncate())
                .into_any_element(),
        );
    }
    out
}

fn find_box(v: &MainView, f: &Find, cx: &mut Context<MainView>) -> AnyElement {
    let hits = v.stabs.terms.get(&f.key);
    let (at, n) = hits.map_or((0, 0), |p| p.grid(|g| (g.marks.at, g.marks.hits.len())));
    let count = match n {
        _ if f.asked.is_empty() => String::new(),
        0 => "None".into(),
        MOST => format!("{} of {MOST}+", at + 1),
        n => format!("{} of {n}", at + 1),
    };
    mellifer_ui::float()
        .id("term-find")
        .absolute()
        .top(px(8.))
        .right(px(12.))
        .w(px(300.))
        .h(px(36.))
        .pl(px(10.))
        .pr(px(6.))
        .flex()
        .items_center()
        .gap(px(2.))
        .cursor_default()
        // The terminal behind it would start selecting.
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(icon("search", 13., MUTE))
        .child(
            Input::new(&f.input)
                .appearance(false)
                .text_size(ts(13.))
                .flex_1(),
        )
        .child(
            text(count, 12., if n == 0 { RED } else { MUTE })
                .flex_none()
                .mr(px(4.)),
        )
        .child(
            small("find-up", "chevron-up", "Further up (Enter)")
                .on_click(cx.listener(|v, _: &ClickEvent, _, cx| step(v, false, cx))),
        )
        .child(
            small("find-down", "chevron-down", "Further down (Shift Enter)")
                .on_click(cx.listener(|v, _: &ClickEvent, _, cx| step(v, true, cx))),
        )
        .child(
            small("find-close", "close", "Close (Esc)")
                .on_click(cx.listener(|v, _: &ClickEvent, w, cx| close(v, w, cx))),
        )
        .into_any_element()
}

/// Lines of the paste that are shown.
const SHOWN: usize = 4;

fn question(a: &Ask, cx: &mut Context<MainView>) -> AnyElement {
    let clean = crate::term::sanitize_paste(&a.text);
    let lines: Vec<&str> = clean.split('\r').collect();
    let first = lines.iter().take(SHOWN).map(|l| {
        let l: String = l.chars().take(200).collect();
        mono_text(l, 12., INK2).truncate()
    });
    let button = |id, kind, label: &str, key: &str, yes: bool, cx: &mut Context<MainView>| {
        button_sm(kind)
            .id(id)
            .flex_none()
            .cursor_pointer()
            .child(label.to_string())
            .child(kbd(key.to_string()))
            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| answer(v, yes, cx)))
    };
    let more = lines.len().saturating_sub(SHOWN);
    mellifer_ui::float()
        .id("term-paste")
        .absolute()
        .left(px(12.))
        .right(px(12.))
        .bottom(px(12.))
        .p(px(12.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .cursor_default()
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(text(
            format!("Paste {} lines? Each one may run right away.", lines.len()),
            13.,
            INK,
        ))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .children(first)
                .when(more > 0, |d| {
                    d.child(text(format!("and {more} more"), 12., DIM))
                }),
        )
        .child(
            div()
                .flex()
                .gap(px(8.))
                .child(button(
                    "paste-yes",
                    BtnKind::Primary,
                    "Paste",
                    "Enter",
                    true,
                    cx,
                ))
                .child(button(
                    "paste-no",
                    BtnKind::Default,
                    "Don’t paste",
                    "Esc",
                    false,
                    cx,
                )),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::{Grid, GridSize, Listener};

    fn grid(text: &str) -> Grid {
        let size = GridSize { cols: 20, rows: 4 };
        let mut g = Grid::new(size, Listener::silent());
        g.feed(text.as_bytes());
        g
    }

    fn hits(g: &Grid, q: &str) -> Vec<(i32, usize)> {
        let all = every(&g.term, &mut pattern(q).unwrap());
        all.iter()
            .map(|m| (m.start().line.0, m.start().column.0))
            .collect()
    }

    #[test]
    fn finds_in_what_scrolled_away() {
        let mut g = grid("");
        for i in 0..10 {
            g.feed(format!("line {i} Error\r\n").as_bytes());
        }
        // 10 lines and an empty one on 4 rows: 7 have scrolled away.
        assert_eq!(hits(&g, "line 0"), [(-7, 0)]);
        assert_eq!(hits(&g, "error").len(), 10);
        assert_eq!(hits(&g, "Error").len(), 10);
        // A capital means that very word.
        assert_eq!(hits(&g, "ERROR").len(), 0);
    }

    #[test]
    fn what_is_typed_is_no_pattern() {
        let g = grid("a.b a+b <x> [1] C:\\d");
        for q in ["a.b", "a+b", "<x>", "[1]", "c:\\d"] {
            assert_eq!(hits(&g, q).len(), 1, "{q}");
        }
        assert!(pattern("").is_none());
        // Over the edge of a row, and wide characters.
        let g = grid("0123456789012345678xyz 日本語");
        assert_eq!(hits(&g, "xyz"), [(0, 19)]);
        assert_eq!(hits(&g, "本"), [(1, 5)]);
    }

    /// The lit places stay on their text while more is printed.
    #[test]
    fn places_move_with_the_text() {
        let mut g = grid("one\r\ntwo\r\n");
        let all = every(&g.term, &mut pattern("one").unwrap());
        g.marks.set_hits(all, 0, &g.term);
        assert_eq!(g.marks.on_row(Line(0), &g.term), [(0, 2, true)]);
        g.feed(b"a\r\nb\r\nc\r\n");
        assert!(g.marks.on_row(Line(0), &g.term).is_empty());
        assert_eq!(g.marks.on_row(Line(-2), &g.term), [(0, 2, true)]);
        g.show_hit();
        assert_eq!(g.lines()[0], "one");
    }

    #[test]
    fn several_lines_are_asked_about() {
        assert_eq!(to_paste("ls\n", false), Ok("ls"));
        assert_eq!(to_paste("ls\r\nrm x\r\n", false), Err("ls\r\nrm x"));
        // The shell holds them until Enter.
        assert_eq!(to_paste("ls\nrm x\n", true), Ok("ls\nrm x\n"));
    }
}
