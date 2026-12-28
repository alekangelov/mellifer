//! What agents write in a chat, drawn as markdown: headings, bold, lists,
//! tables, links and highlighted code. The text can be selected.
//!
//! An agent may repeat text it read somewhere, so nothing in it is fetched
//! (an image is shown as a link) and only https links, `localhost` and files
//! of the session open. A link shows where it really leads.

use std::path::Path;

use gpui::{
    AbsoluteLength, AnyElement, App, ClickEvent, ClipboardItem, Entity, Hsla, ImageSource,
    InteractiveElement, IntoElement, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, StyleRefinement, Styled, WeakEntity, Window, div, rems,
};
use gpui_component::text::{TextView, TextViewState, TextViewStyle};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, highlighter::HighlightTheme};
use mellifer_ui::{c, color::*, cs, hsla, mono, px, rd, sans, text, ts};

use crate::model::FilesSrc;
use crate::view::MainView;

/// Between two paragraphs, in the size of the letters.
const GAP: f32 = 0.7;

/// `t`, already parsed in `state`, as markdown. `fade` lights up words as they
/// arrive.
pub fn parsed(
    state: &Entity<TextViewState>,
    t: &str,
    fade: bool,
    main: WeakEntity<MainView>,
    cx: &App,
) -> AnyElement {
    let mut list = StyleRefinement::default()
        .text_color(c(DIM))
        .font_features(gpui::FontFeatures(std::sync::Arc::new(vec![(
            "tnum".into(),
            1,
        )])));
    if let Some(w) = marker_width(t) {
        list = list.min_w(px(w));
    }
    TextView::new(state)
        .style(style(cx.theme().highlight_theme.clone()))
        .inline_code_style(
            StyleRefinement::default()
                .font_family(mono())
                .text_size(cs(13.))
                .text_color(c(INK))
                .bg(c(RAI))
                .border_1()
                .border_color(c(LINE2))
                .rounded(rd(4.))
                .px(px(4.)),
        )
        .list_style(list)
        .blockquote_style(
            StyleRefinement::default()
                .border_color(c(BORDER_STRONG))
                .text_color(c(MUTE)),
        )
        .stream_fade(fade)
        .selectable(true)
        // Never the address in the text: showing it would fetch it.
        .image_source(|_| ImageSource::from(std::path::PathBuf::new()))
        .code_block_actions(|b, _, _| copy_button(b.code(), b.lang()))
        .on_link_click(move |url, _: &ClickEvent, window, cx| follow(&main, url, window, cx))
        .link_tooltip(|url, window, cx| Tooltip::new(url.clone()).build(window, cx))
        .font_family(sans())
        .text_size(ts(15.))
        .line_height(ts(24.))
        .text_color(c(INK2))
        .into_any_element()
}

/// Room for the widest list number, so the text beside all of them starts on
/// one line. `None` while the usual width does.
fn marker_width(t: &str) -> Option<f32> {
    let digits = |l: &str| {
        let l = l.trim_start();
        let n = l.bytes().take_while(u8::is_ascii_digit).count();
        l[n..].starts_with(['.', ')']).then_some(n)
    };
    match t.lines().filter_map(digits).max()? {
        0 | 1 => None,
        n => Some(12. + 10. * n.min(4) as f32),
    }
}

fn heading(level: u8) -> Pixels {
    px(match level {
        1 => 20.,
        2 => 17.,
        3 => 15.,
        _ => 13.,
    })
}

/// The room above `t` where text stands before it: what the text view leaves
/// between the two if they are one text.
pub fn above(t: &str) -> AbsoluteLength {
    let level = t.bytes().take_while(|b| *b == b'#').count() as u8;
    match level {
        0 => rems(GAP).into(),
        1 => (heading(1) * 1.1).into(),
        2 => (heading(2) * 1.6).into(),
        n => (heading(n) * 1.4).into(),
    }
}

fn style(theme: std::sync::Arc<HighlightTheme>) -> TextViewStyle {
    let mut s = TextViewStyle::default()
        .paragraph_gap(rems(GAP))
        .heading_font_size(|level, _| heading(level))
        .code_block(
            StyleRefinement::default()
                .font_family(mono())
                .text_size(cs(13.))
                .line_height(cs(21.))
                .bg(c(RAI))
                .border_1()
                .border_color(c(LINE2))
                .rounded(rd(10.))
                .px(px(14.))
                .py(px(12.)),
        )
        .table_head(StyleRefinement::default().bg(c(RAI)).text_color(c(INK)));
    s.highlight_theme = theme;
    s.is_dark = !mellifer_ui::theme::is_light();
    s
}

/// The language and "Copy", in the corner of a code block.
fn copy_button(code: SharedString, lang: Option<SharedString>) -> impl IntoElement {
    let hover: Hsla = hsla(HI);
    div()
        .flex()
        .items_center()
        .pl(px(8.))
        .gap(px(6.))
        .children(lang.filter(|l| !l.is_empty()).map(|l| text(l, 12., DIM)))
        .child(
            div()
                .id("copy")
                .px(px(7.))
                .rounded(rd(6.))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .active(|s| s.opacity(0.6))
                .child(text("Copy", 12., MUTE))
                .on_click(move |_: &ClickEvent, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()));
                }),
        )
}

fn follow(main: &WeakEntity<MainView>, url: &str, window: &mut Window, cx: &mut App) {
    // Before the web: `https://localhost` in a chat on a box is the box.
    if let Ok(true) = main.update(cx, |v, cx| crate::local_links::open(v, url, cx)) {
        return;
    }
    if crate::pages::is_web_url(url) {
        return crate::pages::open_web_url(url, cx);
    }
    let _ = main.update(cx, |v, cx| {
        let file = v.model.tree.as_deref().and_then(|t| {
            let root = match &t.src {
                FilesSrc::Dir { dir, .. } => Some(dir.as_path()),
                FilesSrc::Branch { .. } => None,
                FilesSrc::Box { dir, .. } => return file_in(in_box(url, dir), None, &t.paths),
            };
            file_in(url, root, &t.paths)
        });
        match file {
            Some(p) => crate::editor::open(v, &p, window, cx),
            None => {
                crate::toast::error(
                    v,
                    format!("Not opening {url}: not https, localhost or a file here"),
                );
                cx.notify();
            }
        }
    });
}

/// `url` from the folder `dir` on a box, which can't be looked at here.
fn in_box<'a>(url: &'a str, dir: &str) -> &'a str {
    let dir = dir.trim_end_matches('/');
    let rest = match dir.strip_prefix("~/") {
        // The home folder has another name in the agent's words.
        Some(d) if url.starts_with('/') => url.split_once(&format!("/{d}/")).map(|(_, r)| r),
        _ => url.strip_prefix(dir).and_then(|r| r.strip_prefix('/')),
    };
    rest.unwrap_or(url)
}

/// The file of the session a link names: `src/a.rs`, `src/a.rs:12`,
/// `src/a.rs#L12`, or its full path. Only a file in the listing counts.
fn file_in(url: &str, root: Option<&Path>, paths: &[String]) -> Option<String> {
    let known = |p: &str| {
        let p = p.replace('\\', "/");
        let p = p.strip_prefix("./").unwrap_or(&p);
        paths.iter().find(|x| *x == p).cloned().or_else(|| {
            let rel = crate::changes::relative(root?, Path::new(p))?;
            paths.iter().find(|x| **x == rel).cloned()
        })
    };
    let url = url.replace("%20", " ");
    let mut p = url.split_once("#L").map_or(url.as_str(), |(p, _)| p);
    loop {
        if let Some(f) = known(p) {
            return Some(f);
        }
        // ":12" or ":12:5"
        let (rest, n) = p.rsplit_once(':')?;
        if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            return None;
        }
        p = rest;
    }
}

/// Make an agent's text safe for the markdown parser: a line stays a line,
/// `<T>` is text rather than HTML, and an image becomes a link. Code is left
/// as it is. The last line has no end, so that an answer that is being written
/// only grows: then what is there already isn't parsed again.
pub fn prepare(t: &str) -> String {
    let mut out = String::with_capacity(t.len() + 32);
    let mut fence: Option<(char, usize)> = None;
    let mut end = "";
    for line in t.lines() {
        out.push_str(end);
        end = "\n";
        let was = fence;
        fence = self::fence(line, fence);
        if was.is_some() || fence.is_some() {
            out.push_str(line);
            continue;
        }
        escape(line, &mut out);
        // Two spaces keep the line break.
        if !line.trim().is_empty() {
            end = "  \n";
        }
    }
    out
}

/// The code block after `line`, by the mark that opened it, if it was `open`
/// before.
pub fn fence(line: &str, open: Option<(char, usize)>) -> Option<(char, usize)> {
    let l = line.trim_start_matches([' ', '\t', '>']);
    let mark = l.chars().next().filter(|c| matches!(c, '`' | '~'));
    let run = mark.map_or(0, |m| l.chars().take_while(|c| *c == m).count());
    match open {
        Some((m, n)) if mark == Some(m) && run >= n && l[run..].trim().is_empty() => None,
        None if run >= 3 && !(mark == Some('`') && l[run..].contains('`')) => {
            mark.map(|m| (m, run))
        }
        _ => open,
    }
}

/// One line outside a code block.
fn escape(line: &str, out: &mut String) {
    let mut rest = line;
    while let Some(ch) = rest.chars().next() {
        if ch == '\\' {
            // Already escaped: both characters as they are.
            let n = 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
            out.push_str(&rest[..n]);
            rest = &rest[n..];
        } else if ch == '`' {
            let n = rest.len() - rest.trim_start_matches('`').len();
            let end = code_end(rest, n).unwrap_or(n);
            out.push_str(&rest[..end]);
            rest = &rest[end..];
        } else if ch == '<' && !rest.starts_with("<https://") {
            out.push_str("\\<");
            rest = &rest[1..];
        } else if let Some(alt) = rest.strip_prefix("![")
            && let Some(e) = alt.find("](")
        {
            out.push('[');
            if e == 0 {
                out.push_str("image");
            }
            rest = alt;
        } else {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
}

/// Where the code span that starts `s` with `n` backticks ends.
fn code_end(s: &str, n: usize) -> Option<usize> {
    let mut i = n;
    while let Some(a) = s[i..].find('`') {
        let at = i + a;
        let run = s[at..].len() - s[at..].trim_start_matches('`').len();
        i = at + run;
        if run == n {
            return Some(i);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_is_left_alone() {
        let code = "```rust\nlet v: Vec<String> = vec![a](b);\n~~~\n```";
        assert_eq!(prepare(code), code);
        assert_eq!(
            prepare("use `Vec<T>` and ``a`<b>`` ok"),
            "use `Vec<T>` and ``a`<b>`` ok"
        );
        // Still open while it streams in.
        assert_eq!(prepare("```\n<b>"), "```\n<b>");
    }

    #[test]
    fn an_answer_only_grows_while_it_is_written() {
        let all = "# Plan\n\nUse `Vec<T>` and:\n- one\n- two <b>\n\n```rust\nlet a = 1;\n```\nDone";
        let mut before = String::new();
        let mut again = 0;
        for (i, _) in all.char_indices() {
            let now = prepare(all[..i].trim());
            again += usize::from(!now.starts_with(&before));
            before = now;
        }
        // Only where a half-written piece turns out to be code.
        assert!(again <= 4, "read from the start {again} times");
        assert_eq!(prepare("a\nb\n\nc"), "a  \nb  \n\nc");
    }

    #[test]
    fn html_and_images_are_defused() {
        assert_eq!(prepare("Vec<T> <img src=x>"), "Vec\\<T> \\<img src=x>");
        assert_eq!(prepare("\\<b>"), "\\<b>");
        assert_eq!(prepare("![](http://x/y.png)"), "[image](http://x/y.png)");
        assert_eq!(prepare("![a cat](http://x)"), "[a cat](http://x)");
        assert_eq!(prepare("`open <b>"), "`open \\<b>");
        assert_eq!(prepare("é\\"), "é\\");
    }

    #[test]
    fn links_name_files_of_the_session() {
        let paths = vec!["src/a.rs".to_string(), "my file.md".to_string()];
        let f = |u: &str| file_in(u, Some(Path::new("/r")), &paths);
        for u in [
            "src/a.rs",
            "./src/a.rs",
            "src/a.rs:12",
            "src/a.rs:12:5",
            "src/a.rs#L3-L9",
            "/r/src/a.rs:7",
        ] {
            assert_eq!(f(u).as_deref(), Some("src/a.rs"), "{u}");
        }
        assert_eq!(f("my%20file.md").as_deref(), Some("my file.md"));
        assert_eq!(f("../src/a.rs"), None);
        assert_eq!(f("/etc/passwd"), None);
        assert_eq!(f("file:///etc/passwd"), None);
        assert_eq!(f("javascript:1"), None);
    }
}
