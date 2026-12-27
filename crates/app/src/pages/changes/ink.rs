//! What a line looks like: its text made fit for the screen, the colours of
//! the language, and the words that changed. Colouring a part takes longer
//! than a frame may, so it is done on another thread, once for each part.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use gpui::{HighlightStyle, Hsla, SharedString};
use gpui_component::Rope;
use gpui_component::highlighter::{HighlightTheme, SyntaxHighlighter};
use mellifer_protocol::review::{DiffLine, Hunk, LineKind, Review};
use mellifer_ui::{ca, color::*};

/// More of a line than this is not drawn: a minified file is one line.
const MOST: usize = 1200;
/// More of a part than this stays without colours.
const TOO_LONG: usize = 2 << 20;

type Runs = Vec<(Range<usize>, HighlightStyle)>;

/// One line, ready to draw.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InkLine {
    pub text: SharedString,
    pub runs: Runs,
    /// How much of it isn't there, in bytes.
    pub cut: usize,
}

/// The lines of one part.
pub type Ink = Arc<Vec<InkLine>>;

/// The colours for this theme.
#[derive(Clone)]
pub struct Colours {
    pub theme: Arc<HighlightTheme>,
    added: Hsla,
    removed: Hsla,
}

impl Colours {
    pub fn new(theme: Arc<HighlightTheme>) -> Colours {
        // More would hide the text on a light background.
        let k = if mellifer_ui::theme::is_light() {
            0.22
        } else {
            0.30
        };
        Colours {
            theme,
            added: ca(GREEN, k).into(),
            removed: ca(RED, k).into(),
        }
    }
}

/// `text` as it can be drawn: tabs as spaces, and what can't be seen or turns
/// text around as a mark, because that is how a change hides. `marks` are
/// moved along.
fn tidy(text: &str, marks: &[(u32, u32)]) -> (String, Vec<Range<usize>>, usize) {
    let mut out = String::with_capacity(text.len());
    let mut marks: Vec<Range<usize>> = marks
        .iter()
        .map(|(a, b)| *a as usize..*b as usize)
        .collect();
    let mut at = Vec::with_capacity(marks.len() * 2);
    let mut col = 0;
    let mut cut = 0;
    let ends: Vec<usize> = marks.iter().flat_map(|r| [r.start, r.end]).collect();
    for (i, ch) in text.char_indices() {
        if ends.contains(&i) {
            at.push((i, out.len()));
        }
        if out.len() >= MOST {
            cut = text.len() - i;
            break;
        }
        match ch {
            '\t' => {
                let n = 4 - col % 4;
                out.extend(std::iter::repeat_n(' ', n));
                col += n;
                continue;
            }
            '\r' => out.push('␍'),
            c if odd(c) => out.push('\u{fffd}'),
            c => out.push(c),
        }
        col += 1;
    }
    let end = out.len();
    let to = |n: usize| {
        let known = at.iter().find(|(i, _)| *i == n);
        known.map_or(end, |(_, o)| *o)
    };
    for r in &mut marks {
        *r = to(r.start)..to(r.end);
    }
    marks.retain(|r| r.start < r.end);
    (out, marks, cut)
}

fn odd(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// `text` for a line that belongs to no part.
pub fn plain(text: &str) -> InkLine {
    let (text, _, cut) = tidy(text, &[]);
    InkLine {
        text: text.into(),
        runs: Vec::new(),
        cut,
    }
}

/// Without the colours of the language, for the frames before they are there.
pub fn line(l: &DiffLine, c: &Colours) -> InkLine {
    let (text, words, cut) = tidy(&l.text, &l.changed);
    let runs = mix(Vec::new(), &words, word_colour(l.kind, c));
    InkLine {
        text: text.into(),
        runs,
        cut: cut + l.cut as usize,
    }
}

fn word_colour(k: LineKind, c: &Colours) -> Hsla {
    match k {
        LineKind::Removed => c.removed,
        _ => c.added,
    }
}

/// `runs` with `back` behind `words`. Both in order, none over another.
fn mix(runs: Runs, words: &[Range<usize>], back: Hsla) -> Runs {
    if words.is_empty() {
        return runs;
    }
    let mut edges: Vec<usize> = words.iter().flat_map(|r| [r.start, r.end]).collect();
    edges.extend(runs.iter().flat_map(|(r, _)| [r.start, r.end]));
    edges.sort_unstable();
    edges.dedup();
    let mut out: Runs = Vec::with_capacity(edges.len());
    let mut own = runs.iter().peekable();
    for w in edges.windows(2) {
        let r = w[0]..w[1];
        while own.next_if(|(o, _)| o.end <= r.start).is_some() {}
        let style = own.peek().filter(|(o, _)| o.start <= r.start);
        let marked = words.iter().any(|m| m.start <= r.start && r.end <= m.end);
        if style.is_none() && !marked {
            continue;
        }
        let mut s = style.map(|(_, s)| *s).unwrap_or_default();
        if marked {
            s.background_color = Some(back);
        }
        out.push((r, s));
    }
    out
}

/// Colour the lines of one side: those that are there before (or after).
fn side(h: &Hunk, skip: LineKind, lang: &str, c: &Colours, out: &mut [InkLine]) {
    let own = |l: &DiffLine| match skip {
        // Lines on both sides are coloured with the new one.
        LineKind::Added => l.kind == LineKind::Removed,
        _ => true,
    };
    if !h.lines.iter().any(|l| l.kind != skip && own(l)) {
        return;
    }
    let mut code = String::new();
    let mut starts = Vec::new();
    for (i, l) in h.lines.iter().enumerate() {
        if l.kind != skip {
            starts.push((i, code.len()));
            code.push_str(&out[i].text);
            code.push('\n');
        }
    }
    if code.len() > TOO_LONG {
        return;
    }
    let mut high = SyntaxHighlighter::new(lang);
    high.update(None, &Rope::from_str(&code), None);
    let styles = high.styles(&(0..code.len()), &*c.theme);
    let mut from = 0;
    for (i, start) in starts {
        if !own(&h.lines[i]) {
            continue;
        }
        let end = start + out[i].text.len();
        while styles.get(from).is_some_and(|(r, _)| r.end <= start) {
            from += 1;
        }
        let here = styles[from..].iter().take_while(|(r, _)| r.start < end);
        out[i].runs = here
            .filter(|(_, s)| *s != HighlightStyle::default())
            .map(|(r, s)| (r.start.max(start) - start..r.end.min(end) - start, *s))
            .filter(|(r, _)| r.start < r.end)
            .collect();
    }
}

/// A whole part with its colours.
pub fn part(h: &Hunk, lang: &str, c: &Colours) -> Ink {
    let mut words = Vec::with_capacity(h.lines.len());
    let mut out = Vec::with_capacity(h.lines.len());
    for l in &h.lines {
        let (text, w, cut) = tidy(&l.text, &l.changed);
        words.push(w);
        out.push(InkLine {
            text: text.into(),
            runs: Vec::new(),
            cut: cut + l.cut as usize,
        });
    }
    if lang != "text" {
        side(h, LineKind::Removed, lang, c, &mut out);
        side(h, LineKind::Added, lang, c, &mut out);
    }
    for ((l, w), o) in h.lines.iter().zip(&words).zip(&mut out) {
        o.runs = mix(std::mem::take(&mut o.runs), w, word_colour(l.kind, c));
    }
    Arc::new(out)
}

/// Colours the parts of `r` that `have` lacks, on a thread of its own. They
/// come a few files at a time; it ends early when nobody listens any more.
pub fn start(
    r: Arc<Review>,
    have: Vec<String>,
    c: Colours,
) -> async_channel::Receiver<HashMap<String, Ink>> {
    let (tx, rx) = async_channel::unbounded();
    let _ = std::thread::Builder::new()
        .name("mellifer-colours".into())
        .spawn(move || {
            let have: std::collections::HashSet<String> = have.into_iter().collect();
            let mut done = HashMap::new();
            let mut lines = 0;
            for f in &r.files {
                let lang = crate::editor::language(&f.path);
                for h in f.hunks.iter().filter(|h| !have.contains(&h.id)) {
                    done.insert(h.id.clone(), part(h, lang, &c));
                    lines += h.lines.len();
                    // The first ones soon: they are on screen.
                    if lines > 300 {
                        lines = 0;
                        if tx.send_blocking(std::mem::take(&mut done)).is_err() {
                            return;
                        }
                    }
                }
            }
            if !done.is_empty() {
                let _ = tx.send_blocking(done);
            }
        });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colours() -> Colours {
        Colours::new(HighlightTheme::default_dark())
    }

    #[test]
    fn a_line_is_made_fit_to_draw() {
        let (t, m, cut) = tidy("\tlet a\u{202e} = 1;", &[(5, 6)]);
        assert_eq!((t.as_str(), cut), ("    let a\u{fffd} = 1;", 0));
        assert_eq!(&t[m[0].clone()], "a");
        let (t, ..) = tidy("ab\tc", &[]);
        assert_eq!(t, "ab  c", "a tab goes to the next column of four");
        let (t, m, _) = tidy("aé b", &[(1, 5)]);
        assert_eq!(&t[m[0].clone()], "é b");
        let long = "x".repeat(MOST * 3);
        let (t, m, cut) = tidy(&long, &[(5, 3000), (3100, 3200)]);
        assert_eq!((t.len(), cut), (MOST, MOST * 2));
        assert_eq!((m.len(), &m[0]), (1, &(5..MOST)));
    }

    #[test]
    fn changed_words_lie_behind_the_colours() {
        let red = HighlightStyle {
            color: Some(gpui::red()),
            ..Default::default()
        };
        let runs = mix(vec![(0..4, red), (6..8, red)], &[2..7, 9..10], gpui::blue());
        let back = |s: &HighlightStyle| s.background_color.is_some();
        let got: Vec<_> = runs
            .iter()
            .map(|(r, s)| (r.clone(), s.color.is_some(), back(s)))
            .collect();
        let want = [
            (0..2, true, false),
            (2..4, true, true),
            (4..6, false, true),
            (6..7, true, true),
            (7..8, true, false),
            (9..10, false, true),
        ];
        assert_eq!(got, want);
    }

    #[test]
    fn both_sides_are_coloured() {
        let l = |kind, text: &str| DiffLine {
            kind,
            text: text.into(),
            ..Default::default()
        };
        let h = Hunk {
            lines: vec![
                l(LineKind::Same, "fn main() {"),
                l(LineKind::Removed, "\tlet a = \"x\";"),
                l(LineKind::Added, "\tlet a = \"é\"; // new"),
                l(LineKind::Same, "}"),
            ],
            ..Default::default()
        };
        let ink = part(&h, "rust", &colours());
        assert_eq!(ink.len(), 4);
        for (i, line) in ink[..3].iter().enumerate() {
            assert!(!line.runs.is_empty(), "line {i}");
            for (r, _) in &line.runs {
                assert!(line.text.is_char_boundary(r.start) && line.text.is_char_boundary(r.end));
            }
        }
        let bare = part(&h, "text", &colours());
        assert!(bare.iter().all(|l| l.runs.is_empty()));
    }

    #[test]
    fn colours_come_for_what_is_new() {
        let h = |id: &str| Hunk {
            id: id.into(),
            lines: vec![DiffLine::default()],
            ..Default::default()
        };
        let f = mellifer_protocol::review::ReviewFile {
            path: "a.rs".into(),
            hunks: vec![h("a"), h("b")],
            ..Default::default()
        };
        let r = Review {
            files: vec![f],
            ..Default::default()
        };
        let rx = start(Arc::new(r), vec!["a".into()], colours());
        let got = rx.recv_blocking().unwrap();
        assert_eq!(got.keys().collect::<Vec<_>>(), ["b"]);
        assert!(rx.recv_blocking().is_err());
    }
}
