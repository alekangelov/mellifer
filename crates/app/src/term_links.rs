//! Links in a terminal: web addresses, files and folders. With Ctrl (⌘) down
//! the one under the mouse is underlined and a click opens it. Nothing is
//! looked for otherwise.
//!
//! What a program prints is not to be trusted: only web pages, files of the
//! open folder and "show it in Explorer" come out of it, never "run this".

use std::ops::Range;
use std::path::{Path, PathBuf};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point as Cell};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::Match;
use gpui::{Context, Modifiers, Pixels, Point, Window};

use crate::model::FilesSrc;
use crate::tabs::TAB_BROWSER;
use crate::view::MainView;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Web(String),
    /// A page of a dev server on the box: its port here is another one.
    Served,
    /// A file of the session's folder, from there.
    File(String),
    /// Somewhere else on this computer: only shown in its folder.
    Place(PathBuf),
}

/// The link under the mouse.
pub struct Link {
    /// Its terminal.
    pub key: String,
    cells: Match,
    pub target: Target,
    /// What it opens, in words.
    pub says: String,
}

/// Ctrl, or ⌘ on a Mac.
pub fn held(m: &Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        m.platform
    } else {
        m.control && !m.alt
    }
}

/// The mouse moved over the terminal `key`, or Ctrl went down or up.
pub fn hover(
    v: &mut MainView,
    key: &str,
    at: Point<Pixels>,
    m: &Modifiers,
    cx: &mut Context<MainView>,
) {
    if !held(m) {
        return forget(v, cx);
    }
    let Some(p) = v.stabs.terms.get(key) else {
        return;
    };
    let Some((cell, found)) = p.grid(|g| {
        let cell = p.cell(at, &g.term)?;
        let old = v.stabs.link.as_ref().filter(|l| l.key == key);
        if old.is_some_and(|l| l.cells.contains(&cell) && g.marks.link.is_some()) {
            return None;
        }
        Some((cell, candidates(&g.term, cell)))
    }) else {
        return;
    };
    let found = found
        .into_iter()
        .find_map(|(cells, text)| Some((cells, target(v, &text)?)));
    let Some((cells, target)) = found.filter(|(c, _)| c.contains(&cell)) else {
        return forget(v, cx);
    };
    let says = match &target {
        Target::Web(u) => u.clone(),
        Target::Served => "Open it in the Browser tab".into(),
        Target::File(f) => f.clone(),
        Target::Place(d) => format!("Show {} in its folder", d.display()),
    };
    if let Some(p) = v.stabs.terms.get(key) {
        p.grid(|g| g.marks.set_link(Some(cells.clone()), g.fed));
    }
    v.stabs.link = Some(Link {
        key: key.into(),
        cells,
        target,
        says: mellifer_core::remote::printable(&says, 200),
    });
    cx.notify();
}

pub fn forget(v: &mut MainView, cx: &mut Context<MainView>) {
    let Some(l) = v.stabs.link.take() else { return };
    if let Some(p) = v.stabs.terms.get(&l.key) {
        p.grid(|g| g.marks.set_link(None, 0));
    }
    cx.notify();
}

/// A click with Ctrl down. True if there was a link.
pub fn click(
    v: &mut MainView,
    key: &str,
    at: Point<Pixels>,
    m: &Modifiers,
    window: &mut Window,
    cx: &mut Context<MainView>,
) -> bool {
    if !held(m) {
        return false;
    }
    hover(v, key, at, m, cx);
    let Some(target) = v.stabs.link.as_ref().map(|l| l.target.clone()) else {
        return false;
    };
    match target {
        // `is_web` let it through.
        Target::Web(u) => cx.open_url(&u),
        Target::Served => v.set_tab(TAB_BROWSER, cx),
        Target::File(f) => crate::editor::open(v, &f, window, cx),
        Target::Place(p) => cx.reveal_path(&p),
    }
    forget(v, cx);
    true
}

// ------------------------------------------------------------- what is it

/// What may be a link at `cell`, the likeliest first.
fn candidates<T>(term: &Term<T>, cell: Cell) -> Vec<(Match, String)> {
    // One the program made itself (OSC 8).
    if let Some(h) = term.grid()[cell].hyperlink() {
        let same = |c: Cell| term.grid()[c].hyperlink().as_ref() == Some(&h);
        let (mut a, mut b) = (cell.column.0, cell.column.0);
        while a > 0 && same(Cell::new(cell.line, Column(a - 1))) {
            a -= 1;
        }
        while b + 1 < term.columns() && same(Cell::new(cell.line, Column(b + 1))) {
            b += 1;
        }
        let on = |c| Cell::new(cell.line, Column(c));
        return vec![(on(a)..=on(b), h.uri().to_string())];
    }
    let (text, cells) = line(term, cell);
    let Some(at) = cells.iter().position(|c| *c == cell) else {
        return Vec::new();
    };
    let found = tokens(&text, at).into_iter().map(|r| {
        let word = text[r.clone()].iter().collect();
        (cells[r.start]..=cells[r.end - 1], word)
    });
    found.collect()
}

/// A line may go on this many rows up and down.
const ROWS: i32 = 12;

/// The whole line `cell` is in, also where it wraps, and the place of each
/// character.
fn line<T>(term: &Term<T>, cell: Cell) -> (Vec<char>, Vec<Cell>) {
    let grid = term.grid();
    let last = Column(term.columns() - 1);
    let wraps = |l: Line| grid[l][last].flags.contains(Flags::WRAPLINE);
    let (mut a, mut b) = (cell.line, cell.line);
    while a > term.topmost_line() && cell.line.0 - a.0 < ROWS && wraps(a - 1) {
        a -= 1;
    }
    while b < term.bottommost_line() && b.0 - cell.line.0 < ROWS && wraps(b) {
        b += 1;
    }
    let (mut text, mut cells) = (Vec::new(), Vec::new());
    for l in a.0..=b.0 {
        for c in 0..=last.0 {
            let x = &grid[Line(l)][Column(c)];
            let spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
            if !x.flags.intersects(spacer) {
                text.push(if x.c.is_control() { ' ' } else { x.c });
                cells.push(Cell::new(Line(l), Column(c)));
            }
        }
    }
    (text, cells)
}

/// The words around `at` that may be a link: an address, else a path with
/// more, then with fewer, of the characters that often stand next to one.
fn tokens(text: &[char], at: usize) -> Vec<Range<usize>> {
    let around = |stop: &dyn Fn(char) -> bool| {
        if stop(text[at]) {
            return at..at;
        }
        let from = text[..at].iter().rposition(|c| stop(*c));
        let to = text[at..].iter().position(|c| stop(*c));
        from.map_or(0, |i| i + 1)..to.map_or(text.len(), |i| at + i)
    };
    let wide = around(&|c| c.is_whitespace() || "\"'`<>|│".contains(c));
    let word = &text[wide.clone()];
    for scheme in ["https://", "http://", "file://"] {
        let s: Vec<char> = scheme.chars().collect();
        let starts = word.windows(s.len()).rposition(|w| w == s);
        if let Some(i) = starts.map(|i| wide.start + i).filter(|i| *i <= at) {
            let url = trimmed(text, i..wide.end);
            return if url.contains(&at) {
                vec![url]
            } else {
                Vec::new()
            };
        }
    }
    let narrow = around(&|c| c.is_whitespace() || "\"'`<>|│()[]{},;=".contains(c));
    let mut out = vec![trimmed(text, wide), trimmed(text, narrow)];
    out.dedup();
    out.retain(|r| r.contains(&at));
    out
}

/// Without the punctuation after it, and a bracket that opens before it.
fn trimmed(text: &[char], mut r: Range<usize>) -> Range<usize> {
    while text[r.clone()].first().is_some_and(|c| "([{".contains(*c)) {
        r.start += 1;
    }
    while let Some(last) = text[r.clone()].last() {
        let count = |c: char| text[r.clone()].iter().filter(|x| **x == c).count();
        let cut = match last {
            '.' | ',' | ':' | ';' | '!' | '?' => true,
            ')' => count(')') > count('('),
            ']' => count(']') > count('['),
            '}' => count('}') > count('{'),
            _ => false,
        };
        if !cut {
            break;
        }
        r.end -= 1;
    }
    r
}

/// A page the browser may open: http or https, and nobody's name before the
/// host, which hides where it goes.
fn is_web(u: &str) -> bool {
    let rest = u.strip_prefix("https://").or(u.strip_prefix("http://"));
    rest.is_some_and(|r| {
        let host = r.split(['/', '?', '#']).next().unwrap_or("");
        !host.is_empty() && !host.contains(['@', '\\']) && u.chars().all(|c| c.is_ascii_graphic())
    })
}

/// This computer, seen from where the program runs.
fn is_loopback(u: &str) -> bool {
    let host = u.split("://").nth(1).unwrap_or(u);
    let host = host.split(['/', '?', '#']).next().unwrap_or("");
    let name = host.rsplit_once(':').map_or(host, |(n, _)| n);
    matches!(name, "localhost" | "127.0.0.1" | "0.0.0.0" | "[::1]")
}

fn target(v: &MainView, text: &str) -> Option<Target> {
    let s = v.model.session.as_ref();
    let away = v.stabs.box_term.is_some() || s.is_some_and(|s| s.remote.is_some());
    if text.starts_with("http") && text.contains("://") {
        return match is_web(text) {
            true if away && is_loopback(text) => Some(Target::Served),
            // No browser goes to 0.0.0.0 on Windows.
            true => Some(Target::Web(text.replacen("://0.0.0.0", "://localhost", 1))),
            false => None,
        };
    }
    if away {
        return None;
    }
    let tree = match v.model.tree.as_deref().map(|t| &t.src) {
        Some(FilesSrc::Dir { dir, .. }) => Some(dir.as_path()),
        _ => None,
    };
    let base = s.and_then(|s| s.cwd.as_deref()).or(tree)?;
    place(text, base, tree)
}

/// The file or folder `text` names, seen from `base`. `tree` is the folder
/// whose files open here.
fn place(text: &str, base: &Path, tree: Option<&Path>) -> Option<Target> {
    let text = match text.strip_prefix("file://") {
        // `/C:/x` on Windows.
        Some(p) => {
            let p = p.strip_prefix("localhost").unwrap_or(p);
            let p = if cfg!(windows) {
                p.strip_prefix('/')?
            } else {
                p
            };
            p.replace("%20", " ")
        }
        None => text.to_string(),
    };
    // Looking at a name on another machine would sign the user in there.
    let slashes = |c: char| c == '/' || c == '\\';
    if text.starts_with(slashes) && text[1..].starts_with(slashes) {
        return None;
    }
    if text.is_empty() || text.contains("://") || text.chars().any(char::is_control) {
        return None;
    }
    let names = [text.as_str(), without_place(&text)];
    // `a/` and `b/` are git's, in a diff.
    let git = names.map(|n| n.strip_prefix("a/").or(n.strip_prefix("b/")).unwrap_or(n));
    let (path, meta) = names.into_iter().chain(git).find_map(|n| {
        let path = match n.strip_prefix("~/").or(n.strip_prefix("~\\")) {
            Some(rest) => mellifer_sys::user_home()?.join(rest),
            None => base.join(n),
        };
        // `a///host/x` gets here without starting with two slashes.
        if crate::changes::elsewhere(&path, base) {
            return None;
        }
        let meta = std::fs::metadata(&path).ok()?;
        Some((path, meta))
    })?;
    let own = tree.filter(|_| meta.is_file()).and_then(|t| {
        let path = path.canonicalize().ok()?;
        let rel = path.strip_prefix(t.canonicalize().ok()?).ok()?;
        let parts: Option<Vec<_>> = rel.iter().map(|p| p.to_str()).collect();
        Some(parts?.join("/"))
    });
    Some(match own {
        Some(rel) => Target::File(rel),
        // Explorer wants `\`, and no `..`.
        None => Target::Place(path.components().collect()),
    })
}

/// `src/a.rs:12:3` and `src\a.rs(12,3)` without the line and column.
fn without_place(t: &str) -> &str {
    if let Some((name, place)) = t.rsplit_once('(')
        && let Some(n) = place.strip_suffix(')')
        && !n.is_empty()
        && n.chars().all(|c| c.is_ascii_digit() || c == ',')
    {
        return name;
    }
    let mut t = t;
    for _ in 0..2 {
        match t.rsplit_once(':') {
            Some((name, n)) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => t = name,
            _ => break,
        }
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::{Grid, GridSize, Listener};

    /// The words found where `^` stands under the text.
    fn at(text: &str, mark: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        let i = mark.find('^').unwrap();
        let all = tokens(&chars, i).into_iter();
        all.map(|r| chars[r].iter().collect()).collect()
    }

    #[test]
    fn an_address_ends_where_people_think_it_does() {
        let t = "see (https://a.dev/x_(y)?q=1), or";
        assert_eq!(at(t, "          ^"), ["https://a.dev/x_(y)?q=1"]);
        assert_eq!(
            at("at http://localhost:3000/.", "     ^"),
            ["http://localhost:3000/"]
        );
        assert_eq!(at("[a](https://b.c/d)", "        ^"), ["https://b.c/d"]);
        // The full stop is not part of it.
        assert!(at("go http://a.b.", "             ^").is_empty());
    }

    #[test]
    fn paths_in_what_tools_print() {
        assert_eq!(
            at("  --> src/main.rs:10:5", "         ^"),
            ["src/main.rs:10:5"]
        );
        assert_eq!(
            at("PS F:\\Development\\shop> ls", "      ^"),
            ["F:\\Development\\shop"]
        );
        assert_eq!(at("(app/[id]/page.tsx)", "      ^")[0], "app/[id]/page.tsx");
        assert!(at("a b", " ^").is_empty());
        for (t, name) in [
            ("src/a.rs:12:3", "src/a.rs"),
            ("src/a.rs:12", "src/a.rs"),
            ("src\\a.cs(12,3)", "src\\a.cs"),
            ("C:\\a.rs", "C:\\a.rs"),
            ("page(old)", "page(old)"),
        ] {
            assert_eq!(without_place(t), name);
        }
    }

    #[test]
    fn only_web_pages_go_to_the_browser() {
        assert!(is_web("https://a.dev/x") && is_web("http://localhost:3000"));
        for u in [
            "https://github.com@evil.dev/x",
            "https://github.com\\@evil.dev",
            "https://",
            "https://ex\u{0430}mple.com",
            "javascript:alert(1)",
        ] {
            assert!(!is_web(u), "{u}");
        }
        assert!(is_loopback("http://localhost:3000/a") && is_loopback("http://127.0.0.1"));
        assert!(!is_loopback("https://localhost.evil.dev"));
    }

    #[test]
    fn a_path_opens_only_what_is_there() {
        let dir = std::env::temp_dir().join(format!("mellifer-links-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "").unwrap();
        let see = |t: &str| place(t, &dir, Some(&dir));
        let file = Some(Target::File("src/a.rs".into()));
        for t in [
            "src/a.rs",
            "./src/a.rs:3:1",
            "b/src/a.rs",
            "src/../src/a.rs",
        ] {
            assert_eq!(see(t), file, "{t}");
        }
        assert!(matches!(see("src"), Some(Target::Place(_))));
        assert_eq!(see("src/b.rs"), None);
        // A file outside the folder is shown, never opened.
        let full = dir.join("src/a.rs").display().to_string();
        assert_eq!(see(&full), file);
        let out = place(&full, &dir, Some(&dir.join("other")));
        assert!(matches!(out, Some(Target::Place(_))));
        for t in [
            "//host/share/x",
            "\\\\host\\share\\x",
            "\\/host/x",
            "",
            "file:////h/x",
        ] {
            assert_eq!(see(t), None, "{t}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_link_goes_on_over_the_edge() {
        let size = GridSize { cols: 12, rows: 4 };
        let mut g = Grid::new(size, Listener::silent());
        g.feed(b"ab https://a.dev/long/way\r\n\x1b]8;;https://b.dev\x1b\\here\x1b]8;;\x1b\\ x");
        let all = candidates(&g.term, Cell::new(Line(1), Column(2)));
        assert_eq!(all[0].1, "https://a.dev/long/way");
        assert_eq!(*all[0].0.start(), Cell::new(Line(0), Column(3)));
        assert_eq!(*all[0].0.end(), Cell::new(Line(2), Column(0)));
        let own = candidates(&g.term, Cell::new(Line(3), Column(1)));
        assert_eq!(own[0].1, "https://b.dev");
        assert_eq!(own[0].0.end().column, Column(3));
    }
}
