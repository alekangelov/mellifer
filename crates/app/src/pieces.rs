//! A long message in pieces of a few paragraphs. Only those on screen are
//! laid out, and only the last one is parsed again while more is written, so
//! a word costs the same at the end of a long answer as at its start.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext, AvailableSpace, Bounds, Context, Element, ElementId, Entity,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, ParentElement, Pixels,
    SharedString, Style, Styled, WeakEntity, Window, div, prelude::FluentBuilder, relative, size,
};
use gpui_component::text::TextViewState;

use crate::markdown;
use crate::view::MainView;

/// A piece ends at the first paragraph or heading after so many bytes.
const LEAST: usize = 400;
/// Longer texts are parsed beside the window's thread, so their height is not
/// known in the first frame.
const PARSED_LATER: usize = 4 * 1024;

/// How tall a piece was, and how wide the feed was then.
type Known = Rc<Cell<Option<(Pixels, Pixels)>>>;

struct Piece {
    said: SharedString,
    ready: usize,
    state: Entity<TextViewState>,
    /// It has had its height once.
    parsed: bool,
    known: Known,
}

impl Piece {
    fn new(t: &str, grows: bool, cx: &mut App) -> Piece {
        let ready = markdown::prepare(t);
        // What an empty text grows by fades in like any other word.
        let first = if grows { "" } else { &ready };
        let state = cx.new(|cx| TextViewState::markdown(first, cx));
        if grows {
            state.update(cx, |s, cx| s.set_text(&ready, cx));
        }
        Piece {
            said: t.to_string().into(),
            ready: ready.len(),
            state,
            parsed: false,
            known: Known::default(),
        }
    }

    fn set(&mut self, t: &str, cx: &mut App) {
        let ready = markdown::prepare(t);
        self.said = t.to_string().into();
        self.ready = ready.len();
        self.known.set(None);
        self.state.update(cx, |s, cx| s.set_text(&ready, cx));
    }
}

pub struct Pieces {
    said: SharedString,
    all: Vec<Piece>,
}

impl Pieces {
    pub fn new(t: &SharedString, cx: &mut App) -> Pieces {
        Pieces {
            said: t.clone(),
            all: split(t).map(|p| Piece::new(p, false, cx)).collect(),
        }
    }

    pub fn set(&mut self, t: &SharedString, cx: &mut App) {
        if self.said == *t {
            return;
        }
        self.said = t.clone();
        let mut n = 0;
        for text in split(t) {
            match self.all.get_mut(n) {
                Some(p) if p.said == text => {}
                Some(p) => p.set(text, cx),
                None => self.all.push(Piece::new(text, true, cx)),
            }
            n += 1;
        }
        self.all.truncate(n);
    }

    /// Whether the height is known by now.
    pub fn ready(&mut self, cx: &App) -> bool {
        self.all.iter_mut().fold(true, |all, p| {
            p.parsed |= p.ready <= PARSED_LATER || !p.state.read(cx).is_parsing();
            all && p.parsed
        })
    }

    /// The message, in a feed that is `width` wide.
    pub fn draw(&self, width: Pixels, fade: bool, cx: &mut Context<MainView>) -> AnyElement {
        let main = cx.weak_entity();
        let last = self.all.len().saturating_sub(1);
        div()
            .flex()
            .flex_col()
            .children(self.all.iter().enumerate().map(|(i, p)| {
                let drawn = Drawn {
                    main: main.clone(),
                    state: p.state.clone(),
                    said: p.said.clone(),
                    fade,
                    width,
                    // It grows, also between two frames that look alike.
                    known: (!fade || i < last).then(|| p.known.clone()),
                };
                div()
                    .when(i > 0, |d| d.mt(markdown::above(&p.said)))
                    .child(drawn)
            }))
            .into_any_element()
    }
}

/// Where the pieces of `t` begin and end. A text that grows keeps all of them
/// but the last.
fn split(t: &str) -> impl Iterator<Item = &str> {
    let mut ends = Vec::new();
    let mut from = 0;
    let mut at = 0;
    let mut fence: Option<(char, usize)> = None;
    // The line above, and whether nothing is between it and this one.
    let (mut above, mut close) = ("", true);
    for line in t.split_inclusive('\n') {
        let l = line.trim_end();
        // A link's address may stand anywhere, for all of the text.
        if fence.is_none() && l.starts_with('[') && l.contains("]:") {
            ends.clear();
            break;
        }
        if fence.is_none()
            && !close
            && at - from >= LEAST
            && !above.starts_with('#')
            && !above.trim_matches(['-', '*', '_', '=', ' ']).is_empty()
            && opens(l)
        {
            ends.push(at);
            from = at;
        }
        fence = markdown::fence(line, fence);
        close = !l.is_empty();
        if close {
            above = l;
        }
        at += line.len();
    }
    ends.push(t.len());
    let mut from = 0;
    ends.into_iter().map(move |to| {
        let piece = &t[from..to];
        from = to;
        piece
    })
}

/// The line starts a paragraph or a heading, whatever comes after it.
fn opens(l: &str) -> bool {
    let text = l.trim_start_matches('#');
    if text.len() < l.len() {
        return l.len() - text.len() <= 6 && text.starts_with(' ');
    }
    let l = l.strip_prefix("**").unwrap_or(l);
    l.starts_with(char::is_alphabetic)
}

/// One piece on its way to the screen.
struct Drawn {
    main: WeakEntity<MainView>,
    state: Entity<TextViewState>,
    said: SharedString,
    fade: bool,
    width: Pixels,
    /// None while its height changes all the time.
    known: Option<Known>,
}

impl Drawn {
    fn text(&self, cx: &App) -> AnyElement {
        markdown::parsed(&self.state, &self.said, self.fade, self.main.clone(), cx)
    }
}

impl Element for Drawn {
    type RequestLayoutState = Option<AnyElement>;
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Option<AnyElement>) {
        if let Some((width, height)) = self.known.as_ref().and_then(|k| k.get())
            && width == self.width
        {
            let mut style = Style::default();
            style.size.width = relative(1.).into();
            style.size.height = height.into();
            style.flex_shrink = 0.;
            return (window.request_layout(style, None, cx), None);
        }
        let mut text = self.text(cx);
        (text.request_layout(window, cx), Some(text))
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        text: &mut Option<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        if let Some(mut text) = text.take() {
            text.prepaint(window, cx);
            if let Some(known) = &self.known
                && !self.state.read(cx).is_parsing()
            {
                known.set(Some((self.width, bounds.size.height)));
            }
            return Some(text);
        }
        // What is selected can only be copied where it is laid out.
        let seen = window.content_mask().bounds.intersects(&bounds)
            || gpui_base::TextSelection::has_selection(window, cx);
        if !seen {
            return None;
        }
        let mut text = self.text(cx);
        let room = size(
            AvailableSpace::Definite(bounds.size.width),
            AvailableSpace::MinContent,
        );
        let is = text.layout_as_root(room, window, cx);
        if let Some(known) = &self.known
            && (is.height - bounds.size.height).abs() > gpui::px(1.)
        {
            known.set(None);
            window.request_animation_frame();
        }
        text.prepaint_at(bounds.origin, window, cx);
        Some(text)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Option<AnyElement>,
        text: &mut Option<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(text) = text {
            text.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn long(first: &str) -> String {
        format!("{first}{}", "word ".repeat(LEAST / 5))
    }

    #[test]
    fn a_long_message_is_cut_between_paragraphs() {
        let t = format!("{}\n\n{}\n\n**Bold** end", long("One "), long("Two "));
        let all: Vec<&str> = split(&t).collect();
        assert_eq!(all.len(), 3);
        assert_eq!(all.concat(), t);
        assert!(all[1].starts_with("Two ") && all[2].starts_with("**Bold"));
        let t = format!("{}\n\n## Title\n\n{}", long("One "), long("Two "));
        let all: Vec<&str> = split(&t).collect();
        assert!(all.len() == 2 && all[1].starts_with("## Title"));
        assert_eq!(split("short\n\ntext").count(), 1);
        assert_eq!(split("").count(), 1);
    }

    #[test]
    fn it_is_not_cut_where_that_would_change_it() {
        let one = |t: String| assert_eq!(split(&t).count(), 1, "{t}");
        // Inside code, between the parts of a list, after a heading.
        one(format!("```\n{}\n\nlet x\n", long("a")));
        one(format!("1. {}\n\n2. two", long("a")));
        one(format!("- {}\n\n  more of it", long("a")));
        one(format!("{}\n\n#hash and\n\n1. one", long("a")));
        one(format!("{}\n\n---\n\nText", long("a")));
        one(format!("{}\n\n[a]: https://a.dev", long("See [a]. ")));
        one(format!("{}\nnext line", long("a")));
    }

    #[test]
    fn a_text_that_grows_keeps_its_pieces() {
        let t = format!(
            "{}\n\n```rust\n{}\n\nx\n```\n\n{}\n\n- a\n- b\n\n{}",
            long("A "),
            long("b "),
            long("C "),
            long("D ")
        );
        let mut was: Vec<String> = Vec::new();
        for (i, _) in t.char_indices() {
            let now: Vec<String> = split(&t[..i]).map(String::from).collect();
            let kept = was.len().saturating_sub(1);
            assert!(now.len() >= was.len());
            assert_eq!(now[..kept], was[..kept]);
            was = now;
        }
        assert_eq!(was.len(), 3);
    }
}
