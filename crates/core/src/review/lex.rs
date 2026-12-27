//! Tells code, comments and strings apart, line by line and without a
//! grammar: a word in a string is no code. A piece of a file can begin inside
//! a string, which nobody can see from the piece; then this is wrong for it.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lang {
    Rust,
    Js,
    Python,
    Go,
    /// And Kotlin.
    Java,
    CSharp,
    Ruby,
    Php,
    Other,
}

pub(super) fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl Lang {
    pub(super) fn of(path: &str) -> Lang {
        let ext = name(path).rsplit_once('.').map_or("", |(_, e)| e);
        match ext.to_ascii_lowercase().as_str() {
            "rs" => Lang::Rust,
            "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" | "vue" | "svelte" => {
                Lang::Js
            }
            "py" | "pyi" => Lang::Python,
            "go" => Lang::Go,
            "java" | "kt" | "kts" => Lang::Java,
            "cs" => Lang::CSharp,
            "rb" | "rake" => Lang::Ruby,
            "php" => Lang::Php,
            _ => Lang::Other,
        }
    }
}

/// Whether a file holds tests, or what they need, by where it is.
pub(super) fn is_test(path: &str) -> bool {
    const FOLDERS: [&str; 11] = [
        "test",
        "tests",
        "__tests__",
        "__mocks__",
        "spec",
        "specs",
        "e2e",
        "testdata",
        "fixtures",
        "mocks",
        "testing",
    ];
    let file = name(path);
    let folders = path[..path.len() - file.len()].split('/');
    if { folders }.any(|f| FOLDERS.contains(&f.to_lowercase().as_str())) {
        return true;
    }
    let stem = file.split_once('.').map_or(file, |(s, _)| s);
    let low = stem.to_lowercase();
    matches!(low.as_str(), "test" | "tests" | "conftest")
        || file.contains(".test.")
        || file.contains(".spec.")
        || low.starts_with("test_")
        || ["_test", "_tests", "_spec"]
            .iter()
            .any(|e| low.ends_with(e))
        || (matches!(Lang::of(path), Lang::Java | Lang::CSharp | Lang::Php)
            && (stem.ends_with("Test") || stem.ends_with("Tests")))
}

#[derive(Debug, Clone, Default, PartialEq)]
enum In {
    #[default]
    Code,
    /// `/* … */`
    Comment,
    /// A string that ends with this and may have line breaks in it.
    /// `true`: a backslash escapes.
    Text(String, bool),
}

/// One line, taken apart.
#[derive(Debug, Clone, Default)]
pub(super) struct Parts {
    /// Without comments; every string is `""`.
    pub code: String,
    pub comment: String,
    pub strings: Vec<String>,
}

pub(super) struct Lexer {
    lang: Lang,
    now: In,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Lexer {
    pub(super) fn new(lang: Lang) -> Lexer {
        let now = In::Code;
        Lexer { lang, now }
    }

    pub(super) fn line(&mut self, line: &str) -> Parts {
        let mut out = Parts::default();
        let mut rest = line;
        while !rest.is_empty() {
            rest = match std::mem::take(&mut self.now) {
                In::Comment => match rest.split_once("*/") {
                    Some((c, r)) => {
                        out.comment.push_str(c);
                        r
                    }
                    None => {
                        out.comment.push_str(rest);
                        self.now = In::Comment;
                        ""
                    }
                },
                In::Text(end, escapes) => {
                    let (inside, r) = until(rest, &end, escapes);
                    out.strings.push(inside.into());
                    if r.is_none() {
                        self.now = In::Text(end, escapes);
                    }
                    r.unwrap_or("")
                }
                In::Code => self.code(rest, &mut out),
            };
        }
        out
    }

    /// Code up to where something else begins; the rest of the line.
    fn code<'a>(&mut self, rest: &'a str, out: &mut Parts) -> &'a str {
        use Lang::*;
        let slashes = !matches!(self.lang, Python | Ruby | Other);
        for (i, c) in rest.char_indices() {
            let here = &rest[i..];
            let before = rest[..i].chars().next_back();
            let comment = match c {
                '/' if slashes && here.starts_with("//") => 2,
                '#' if matches!(self.lang, Python | Ruby)
                    || (self.lang == Php && !here.starts_with("#[")) =>
                {
                    1
                }
                _ => 0,
            };
            if comment > 0 {
                out.code.push_str(&rest[..i]);
                out.comment.push_str(&here[comment..]);
                return "";
            }
            if slashes && here.starts_with("/*") {
                out.code.push_str(&rest[..i]);
                self.now = In::Comment;
                return &here[2..];
            }
            let Some((skip, end, escapes, lines)) = self.string(here, before, &rest[..i]) else {
                continue;
            };
            out.code.push_str(&rest[..i]);
            out.code.push_str("\"\"");
            let (inside, after) = until(&here[skip..], &end, escapes);
            out.strings.push(inside.into());
            if after.is_none() && lines {
                self.now = In::Text(end, escapes);
            }
            return after.unwrap_or("");
        }
        out.code.push_str(rest);
        ""
    }

    /// If a string starts `here`: how long its start is, its end, whether a
    /// backslash escapes, and whether it may go on in the next line.
    fn string(
        &self,
        here: &str,
        before: Option<char>,
        all_before: &str,
    ) -> Option<(usize, String, bool, bool)> {
        use Lang::*;
        let c = here.chars().next()?;
        let lang = self.lang;
        if lang == Rust && c == 'r' && !before.is_some_and(|b| is_word(b) && b != 'b') {
            let hashes = here[1..].bytes().take_while(|b| *b == b'#').count();
            let raw = here[1 + hashes..].starts_with('"');
            return raw.then(|| (hashes + 2, format!("\"{}", "#".repeat(hashes)), false, true));
        }
        if matches!(lang, Python | Java | CSharp) {
            for three in ["\"\"\"", "'''"] {
                if here.starts_with(three) && (c == '"' || lang == Python) {
                    return Some((3, three.into(), lang != CSharp, true));
                }
            }
        }
        match c {
            '"' if lang == Other => None,
            '"' if lang == CSharp && before == Some('@') => Some((1, "\"".into(), false, true)),
            '"' => Some((1, "\"".into(), true, matches!(lang, Rust | Php | Ruby))),
            '\'' if matches!(lang, Js | Python | Ruby | Php) => {
                Some((1, "'".into(), true, lang == Php))
            }
            // A character, not a lifetime.
            '\'' if lang != Other => {
                let inside = &here[1..];
                let n = match inside.strip_prefix('\\') {
                    Some(_) => inside.find('\'').filter(|n| *n > 1 && *n < 12),
                    None => {
                        let n = inside.chars().next()?.len_utf8();
                        inside[n..].starts_with('\'').then_some(n)
                    }
                };
                // `'\''`
                let quote = inside.starts_with("\\'");
                (quote || n.is_some()).then(|| (1, "'".into(), true, false))
            }
            '`' if matches!(lang, Js | Go) => Some((1, "`".into(), lang == Js, true)),
            // A pattern, where a division makes no sense.
            '/' if matches!(lang, Js | Ruby) => {
                let last = all_before.trim_end().chars().next_back();
                let starts = last.is_none_or(|c| "(,=:[!&|?{};>~".contains(c));
                let ends = until(&here[1..], "/", true).1.is_some();
                (starts && ends && !here.starts_with("/>")).then(|| (1, "/".into(), true, false))
            }
            _ => None,
        }
    }
}

/// What is before `end`, and after it.
fn until<'a>(text: &'a str, end: &str, escapes: bool) -> (&'a str, Option<&'a str>) {
    let mut skip = false;
    for (i, c) in text.char_indices() {
        if std::mem::take(&mut skip) {
            continue;
        }
        if escapes && c == '\\' {
            skip = true;
        } else if let Some(rest) = text[i..].strip_prefix(end) {
            return (&text[..i], Some(rest));
        }
    }
    (text, None)
}

/// Whether `word` is in `text` and not a part of a longer word.
pub(super) fn has_word(text: &str, word: &str) -> bool {
    find_word(text, word).is_some()
}

pub(super) fn find_word(text: &str, word: &str) -> Option<usize> {
    let (first, last) = (word.chars().next()?, word.chars().next_back()?);
    text.match_indices(word).map(|(i, _)| i).find(|i| {
        let before = text[..*i].chars().next_back();
        let after = text[i + word.len()..].chars().next();
        !(is_word(first) && before.is_some_and(is_word))
            && !(is_word(last) && after.is_some_and(is_word))
    })
}
