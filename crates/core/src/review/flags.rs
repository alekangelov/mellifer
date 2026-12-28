//! What stands out in a change, by plain rules.
//!
//! A flag that is often wrong teaches people to skip all of them, so a rule
//! that isn't sure says nothing. Three things keep them quiet: a line that
//! only moved is no news, a mark that was there before is no news, and words
//! in strings and comments are no code.

use std::collections::{HashMap, HashSet};

use super::lex::{Lang, Lexer, Parts, find_word, has_word, is_test, name};
use super::{File, Flag, FlagKind, Hunk, Kind, Line, State};

/// A line of one side of a hunk.
struct Seen<'a> {
    line: &'a Line,
    parts: Parts,
    /// Added or removed, and not from or to another place.
    news: bool,
    /// In a test.
    test: bool,
}

impl Seen<'_> {
    fn at(&self) -> Option<u32> {
        self.line.new.or(self.line.old)
    }
}

struct Look<'a> {
    old: Vec<Seen<'a>>,
    new: Vec<Seen<'a>>,
}

fn side<'a>(h: &'a Hunk, lang: Lang, all_tests: bool, not: Kind) -> Vec<Seen<'a>> {
    let mut lexer = Lexer::new(lang);
    let mut test = all_tests
        || ["mod tests", "mod test "]
            .iter()
            .any(|m| h.within.contains(m));
    let lines = h.lines.iter().filter(|l| l.kind != not);
    lines
        .map(|line| {
            let parts = lexer.line(&line.text);
            let c = parts.code.trim_start();
            test |= lang == Lang::Rust
                && (c.starts_with("mod tests") || c.starts_with("#[cfg(test)") || rust_test(c));
            Seen {
                line,
                parts,
                news: line.kind != Kind::Same && !line.moved,
                test,
            }
        })
        .collect()
}

pub(super) fn mark(files: &mut [File]) {
    let mut found: Vec<(Vec<Flag>, Vec<Vec<Flag>>)> = Vec::with_capacity(files.len());
    let looks: Vec<Vec<Look>> = files.iter().map(looks).collect();
    // The names of all tests that are there after the change.
    let kept: HashSet<String> = files
        .iter()
        .zip(&looks)
        .flat_map(|(f, looks)| {
            let lang = Lang::of(&f.path);
            looks.iter().flat_map(move |l| tests(&l.new, lang, false))
        })
        .map(|(_, name)| name)
        .collect();
    for (f, looks) in files.iter().zip(&looks) {
        found.push(file(f, looks, &kept));
    }
    for (f, (own, hunks)) in files.iter_mut().zip(found) {
        f.flags = own;
        for (h, flags) in f.hunks.iter_mut().zip(hunks) {
            h.flags = flags;
        }
    }
}

fn looks(f: &File) -> Vec<Look<'_>> {
    let (lang, test) = (Lang::of(&f.path), is_test(&f.path));
    let hunks = f.hunks.iter().map(|h| Look {
        old: side(h, lang, test, Kind::Added),
        new: side(h, lang, test, Kind::Removed),
    });
    hunks.collect()
}

fn flag(kind: FlagKind, text: impl Into<String>, line: Option<u32>) -> Flag {
    let text = text.into();
    Flag { kind, text, line }
}

fn file(f: &File, looks: &[Look], kept: &HashSet<String>) -> (Vec<Flag>, Vec<Vec<Flag>>) {
    let mut out: Vec<Vec<Flag>> = looks.iter().map(|_| Vec::new()).collect();
    let mut own = Vec::new();
    // In what a program wrote, only a secret is news.
    for (l, out) in looks.iter().zip(&mut out) {
        secrets(f, l, out);
    }
    if f.state != State::Deleted {
        let low = name(&f.path).to_lowercase();
        let example = ["example", "sample", "template", "test", "dist"];
        if f.state == State::New
            && (low == ".env" || low.starts_with(".env."))
            && !example.iter().any(|e| low.contains(e))
            && looks
                .iter()
                .flat_map(|l| &l.new)
                .any(|l| has_value(&l.line.text))
        {
            own.push(flag(
                FlagKind::Secret,
                "A file for secrets, and git will keep it.",
                None,
            ));
        }
    }
    if f.generated {
        return (own, out);
    }
    own.extend(pipeline(f));
    own.extend(database(f));
    let lang = Lang::of(&f.path);
    for (l, out) in looks.iter().zip(&mut out) {
        removed_tests(l, lang, kept, out);
        dependencies(f, l, out);
        weaker(l, lang, out);
        hidden_errors(l, lang, out);
    }
    marks(looks, lang, &mut out);
    for flags in &mut out {
        // One of a kind is enough for a hunk.
        let mut seen = HashSet::new();
        flags.retain(|f| seen.insert((f.kind, f.text.clone())));
        flags.sort_by_key(|f| (f.kind, f.line));
    }
    (own, out)
}

// ------------------------------------------------------------------- secrets

/// Words that say that it isn't a real one.
fn made_up(s: &str) -> bool {
    const WORDS: [&str; 22] = [
        "example",
        "sample",
        "test",
        "fake",
        "dummy",
        "xxxx",
        "your",
        "placeholder",
        "redacted",
        "changeme",
        "abcdef",
        "123456",
        "000000",
        "secret",
        "password",
        "token",
        "mock",
        "insert",
        "replace",
        "todo",
        "demo",
        "local",
    ];
    let low = s.to_lowercase();
    let letters: HashSet<char> = low.chars().collect();
    letters.len() < 10 || WORDS.iter().any(|w| low.contains(w))
}

/// What kind of key `word` looks like. All of these have a fixed start.
fn key(word: &str) -> Option<&'static str> {
    const KEYS: [(&str, usize, &str); 20] = [
        ("github_pat_", 40, "a GitHub token"),
        ("ghp_", 30, "a GitHub token"),
        ("gho_", 30, "a GitHub token"),
        ("ghu_", 30, "a GitHub token"),
        ("ghs_", 30, "a GitHub token"),
        ("ghr_", 30, "a GitHub token"),
        ("glpat-", 20, "a GitLab token"),
        ("sk-ant-", 40, "an Anthropic key"),
        ("sk-proj-", 40, "an OpenAI key"),
        ("sk-", 40, "an API key"),
        ("sk_live_", 20, "a Stripe key"),
        ("rk_live_", 20, "a Stripe key"),
        ("xoxb-", 20, "a Slack token"),
        ("xoxp-", 20, "a Slack token"),
        ("npm_", 36, "an npm token"),
        ("hf_", 30, "a Hugging Face token"),
        ("dop_v1_", 60, "a DigitalOcean token"),
        ("AIza", 35, "a Google API key"),
        ("AKIA", 16, "an AWS key"),
        ("ASIA", 16, "an AWS key"),
    ];
    let (start, least, what) = KEYS.iter().find(|(start, ..)| word.starts_with(start))?;
    let rest = &word[start.len()..];
    let shape = match *what {
        "an AWS key" => {
            rest.len() == 16
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        }
        _ => rest.len() >= *least && rest.bytes().any(|b| b.is_ascii_digit()),
    };
    (shape && !made_up(rest)).then_some(what)
}

/// Bits per character.
fn mixed(s: &str) -> f64 {
    let mut count: HashMap<char, f64> = HashMap::new();
    for c in s.chars() {
        *count.entry(c).or_default() += 1.0;
    }
    let n = s.chars().count() as f64;
    count.values().map(|c| -(c / n) * (c / n).log2()).sum()
}

/// `password = "…"` and the like, with a value that looks random.
fn assigned(line: &str, bare: bool) -> bool {
    const NAMES: [&str; 12] = [
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "api-key",
        "access_key",
        "private_key",
        "secret_key",
        "auth_key",
        "credentials",
    ];
    let low = line.to_ascii_lowercase();
    NAMES.iter().any(|n| {
        low.match_indices(n).any(|(i, _)| {
            let rest = line[i + n.len()..].trim_start_matches(['"', '\'', ' ', ']']);
            let value = rest
                .strip_prefix("=>")
                .or(rest.strip_prefix(":="))
                .or(rest.strip_prefix('='))
                .or(rest.strip_prefix(':'))
                .map(str::trim_start);
            let Some(value) = value else { return false };
            // A longer one is none, and a line can be a whole file.
            let end = (0..=value.len().min(MOST + 2)).rev();
            let end = { end }.find(|i| value.is_char_boundary(*i));
            let value = &value[..end.unwrap_or(0)];
            let value = match value.chars().next() {
                Some(q @ ('"' | '\'' | '`')) => value[1..].split(q).next(),
                _ if bare => value.split_whitespace().next(),
                _ => None,
            };
            value.is_some_and(random)
        })
    })
}

/// Bytes of a password or a key that has no form of its own.
const MOST: usize = 300;

fn random(v: &str) -> bool {
    let ok = |b: u8| b.is_ascii_alphanumeric() || b"+/=_-.!@#%^&*~".contains(&b);
    (16..=MOST).contains(&v.len())
        && v.bytes().all(ok)
        && v.bytes().any(|b| b.is_ascii_digit())
        && v.bytes().any(|b| b.is_ascii_lowercase())
        && !v.starts_with(['/', '.', '@', '#', '%'])
        && !v.contains("://")
        // Words with something between them: `my-service-v2-token`.
        && v.split(['-', '_', '.', '/']).any(|p| p.len() >= 12 && mixed(p) > 3.3 && has_mix(p))
        && !made_up(v)
}

/// Digits in the middle of letters, as no word has them.
fn has_mix(p: &str) -> bool {
    let changes = p.as_bytes().windows(2);
    changes
        .filter(|w| w[0].is_ascii_digit() != w[1].is_ascii_digit())
        .count()
        >= 3
}

/// `https://user:password@host`
fn in_address(line: &str) -> bool {
    line.match_indices("://").any(|(i, _)| {
        let rest = &line[i + 3..];
        let end = rest.find(|c: char| c == '/' || c.is_whitespace() || "\"'`<>".contains(c));
        let Some((who, host)) = rest[..end.unwrap_or(rest.len())].rsplit_once('@') else {
            return false;
        };
        let Some((_, pass)) = who.split_once(':') else {
            return false;
        };
        let far = host.contains('.')
            && !["127.", "0.0.", "localhost", "example."]
                .iter()
                .any(|h| host.contains(h));
        far && pass.len() >= 8
            && pass.bytes().any(|b| b.is_ascii_digit())
            && !pass.contains(['$', '{', '%', '<', '*'])
            && !made_up(pass)
    })
}

fn has_value(line: &str) -> bool {
    let line = line.trim();
    !line.starts_with('#')
        && line
            .split_once('=')
            .is_some_and(|(_, v)| !v.trim().trim_matches(['"', '\'']).is_empty())
}

/// Also what isn't shown of a line.
fn all(l: &Line) -> &str {
    l.whole.as_deref().unwrap_or(&l.text)
}

/// A secret that nothing else looks like.
fn by_its_form(line: &str, next: &str) -> Option<&'static str> {
    if private(line, next) {
        return Some("a private key");
    }
    line.split(|c| !name_char(c)).find_map(key)
}

/// Is there one in a text that isn't a file, such as the message of a commit?
pub fn holds_secret(text: &str) -> bool {
    let mut lines = text.lines().peekable();
    while let Some(l) = lines.next() {
        let next = lines.peek().map_or("", |n| n.trim());
        if by_its_form(l, next).is_some() || in_address(l) || assigned(l, true) {
            return true;
        }
    }
    false
}

fn secrets(f: &File, l: &Look, out: &mut Vec<Flag>) {
    let test = is_test(&f.path);
    let ext = name(&f.path).rsplit_once('.').map_or("", |(_, e)| e);
    let settings = name(&f.path).starts_with(".env")
        || matches!(
            ext,
            "env" | "ini" | "cfg" | "conf" | "properties" | "yml" | "yaml"
        );
    // A program made it out of the user's code, with what was in that.
    let bundle = matches!(ext, "js" | "map");
    // What it looks like, and whether its form leaves no doubt.
    let find = |side: &[Seen], i: usize| -> Option<(&'static str, bool)> {
        let t = all(side[i].line);
        let next = side.get(i + 1).map_or("", |n| n.line.text.trim());
        if let Some(sure) = by_its_form(t, next) {
            Some((sure, true))
        } else if test || side[i].test || (f.generated && !bundle) {
            None
        } else if in_address(t) {
            Some(("an address with a password in it", false))
        } else if assigned(t, settings) {
            Some(("a password or a key", false))
        } else {
            None
        }
    };
    for (i, s) in l.new.iter().enumerate() {
        let Some((what, sure)) = find(&l.new, i) else {
            continue;
        };
        let text = if s.news {
            format!("Looks like {what}.")
        } else if sure && s.line.kind == Kind::Same {
            format!("Looks like {what}. It was here before.")
        } else {
            continue;
        };
        out.push(flag(FlagKind::Secret, text, s.at()));
    }
    for (i, s) in l.old.iter().enumerate() {
        let gone = s.news && !l.new.iter().any(|n| all(n.line) == all(s.line));
        if let Some((what, _)) = find(&l.old, i).filter(|_| gone) {
            let text = format!(
                "Looks like {what}, removed here. If it was ever committed, it is still in git's \
                 history."
            );
            out.push(flag(FlagKind::Secret, text, s.at()));
        }
    }
}

pub(super) fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// A line of a key's body.
pub(super) fn base64(s: &str) -> bool {
    let s = s.trim_matches(['"', '\'', ',', '+', ' ', '\\']);
    let ok = |b: u8| b.is_ascii_alphanumeric() || b"+/=".contains(&b);
    s.len() >= 40 && s.bytes().all(ok)
}

/// The start of a private key, with some of the key after it.
fn private(t: &str, next: &str) -> bool {
    t.find("-----BEGIN ").is_some_and(|i| {
        let after = t[i..].split_once("PRIVATE KEY-----");
        after.is_some_and(|(_, a)| base64(next) || a.split("\\n").any(base64))
    })
}

// --------------------------------------------------------------------- tests

/// `#[test]`, `#[tokio::test(…)]`, `#[rstest]`
fn rust_test(code: &str) -> bool {
    let Some(a) = code.strip_prefix("#[") else {
        return false;
    };
    let a = a.split([']', '(']).next().unwrap_or("").trim();
    a.rsplit("::").next().is_some_and(|w| w == "test") || a == "rstest" || a == "test_case"
}

/// The name after `word`, as in `fn name(`.
fn named(code: &str, word: &str) -> Option<String> {
    let rest = code[find_word(code, word)? + word.len()..].trim_start();
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_'));
    let name = &rest[..end.unwrap_or(rest.len())];
    (!name.is_empty()).then(|| name.to_string())
}

/// Tests that begin in these lines, with where. Only those in changed lines
/// when `news`.
fn tests(lines: &[Seen], lang: Lang, news: bool) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    // A test mark waits for its function.
    let mut marked: Option<usize> = None;
    for (i, s) in lines.iter().enumerate() {
        let c = s.parts.code.trim();
        let first = s.parts.strings.first();
        let name = match lang {
            Lang::Rust | Lang::Java | Lang::CSharp => {
                let mark = match lang {
                    Lang::Rust => rust_test(c),
                    Lang::Java => ["@Test", "@ParameterizedTest"]
                        .iter()
                        .any(|m| has_word(c, m)),
                    _ => ["[Test]", "[Fact", "[Theory", "[TestMethod", "[TestCase"]
                        .iter()
                        .any(|m| c.contains(m)),
                };
                if mark {
                    marked = Some(i);
                }
                let function = match lang {
                    Lang::Rust => named(c, "fn"),
                    _ if c.starts_with(['@', '[']) => None,
                    _ => c.split_once('(').and_then(|(b, _)| {
                        let name = b.split_whitespace().next_back()?;
                        (b.contains(' ')).then(|| name.to_string())
                    }),
                };
                match (marked, function) {
                    (Some(m), Some(f)) if i - m < 8 => {
                        marked = None;
                        Some(f)
                    }
                    _ => None,
                }
            }
            Lang::Python if s.test => named(c, "def").filter(|n| n.starts_with("test")),
            Lang::Go if s.test => named(c, "func").filter(|n| n.starts_with("Test")),
            Lang::Js if s.test => ["it", "test", "it.each", "test.each", "test.concurrent"]
                .iter()
                .any(|w| c.strip_prefix(w).is_some_and(|r| r.starts_with('(')))
                .then(|| first.cloned())
                .flatten(),
            Lang::Ruby if s.test => {
                let block = ["it \"\"", "test \"\"", "scenario \"\""];
                match block.iter().any(|w| c.starts_with(w)) {
                    true => first.cloned(),
                    false => named(c, "def").filter(|n| n.starts_with("test_")),
                }
            }
            Lang::Php if s.test => match c.starts_with("it(") || c.starts_with("test(") {
                true => first.cloned(),
                false => named(c, "function").filter(|n| n.starts_with("test")),
            },
            _ => None,
        };
        if let Some(n) = name.filter(|_| s.news || !news) {
            out.push((i, n));
        }
    }
    out
}

fn removed_tests(l: &Look, lang: Lang, kept: &HashSet<String>, out: &mut Vec<Flag>) {
    let mut gone = tests(&l.old, lang, true);
    gone.retain(|(_, n)| !kept.contains(n));
    let new = tests(&l.new, lang, true).len();
    // As many new ones in the same place: they have other names now.
    if gone.is_empty() || new >= gone.len() {
        return;
    }
    let names: Vec<String> = gone.iter().take(3).map(|(_, n)| quoted(n)).collect();
    let more = gone.len() - names.len();
    let text = match (gone.len(), more) {
        (1, _) => format!("The test {} is gone.", names[0]),
        (n, 0) => format!("{n} tests are gone: {}.", names.join(", ")),
        (n, more) => format!("{n} tests are gone: {} and {more} more.", names.join(", ")),
    };
    out.push(flag(FlagKind::TestRemoved, text, l.old[gone[0].0].at()));
}

/// A name out of the code, short and on one line.
fn quoted(name: &str) -> String {
    format!("`{}`", crate::remote::printable(name, 60))
}

/// How many checks a line of a test has.
fn checks(code: &str, lang: Lang) -> usize {
    let words: &[&str] = match lang {
        Lang::Rust => &[
            "assert!",
            "assert_eq!",
            "assert_ne!",
            "assert_matches!",
            "matches!",
        ],
        Lang::Js => &["expect(", "assert(", "assert.", "t.is(", "t.deepEqual("],
        Lang::Python => &["assert ", "self.assert", "pytest.raises(", "assert("],
        Lang::Go => &[
            "t.Error(",
            "t.Errorf(",
            "t.Fatal(",
            "t.Fatalf(",
            "require.",
            "assert.",
        ],
        Lang::Java | Lang::CSharp => &["assert", "Assert.", "verify(", "Verify(", ".Should("],
        Lang::Ruby => &["expect(", "expect {", "assert_", "assert ", "refute"],
        Lang::Php => &["->assert", "::assert", "expect("],
        Lang::Other => &[],
    };
    words
        .iter()
        .map(|w| {
            let whole = !w.starts_with(|c: char| c.is_alphanumeric()) || *w == "assert";
            let at = code.match_indices(w).filter(|(i, _)| {
                let before = code[..*i].chars().next_back();
                whole || !before.is_some_and(|b| b.is_alphanumeric() || b == '_')
            });
            at.count()
        })
        .max()
        .unwrap_or(0)
}

/// Checks that can't fail.
fn empty_check(s: &Seen, lang: Lang) -> bool {
    let c: String = s.parts.code.split_whitespace().collect();
    match lang {
        Lang::Rust => c.contains("assert!(true)"),
        Lang::Js => c.contains("expect(true).toBe(true)") || c.contains("expect(true).toBeTruthy("),
        Lang::Python => c == "assertTrue" || c.contains("assertTrue(True)"),
        Lang::Java | Lang::Php => c.contains("assertTrue(true)"),
        Lang::CSharp => c.contains("Assert.True(true)") || c.contains("Assert.IsTrue(true)"),
        Lang::Ruby => c == "asserttrue" || c.contains("expect(true).to"),
        Lang::Go | Lang::Other => false,
    }
}

fn weaker(l: &Look, lang: Lang, out: &mut Vec<Flag>) {
    for s in l.new.iter().filter(|s| s.test && s.news) {
        let bare = s.parts.code.trim();
        if empty_check(s, lang) || (lang == Lang::Python && bare == "assert True") {
            out.push(flag(FlagKind::TestWeaker, "This check can't fail.", s.at()));
        }
    }
    if let Some((old, new)) = looser(l, lang) {
        let text = format!("A check asks for less: `{new}` where `{old}` was.");
        out.push(flag(FlagKind::TestWeaker, text, None));
    }
    // A test that is gone is another flag.
    if !tests(&l.old, lang, true).is_empty() {
        return;
    }
    let count = |side: &[Seen]| -> (usize, Option<u32>) {
        let has = side.iter().filter(|s| s.test && s.news);
        let has = has.map(|s| (checks(&s.parts.code, lang), s.at()));
        has.filter(|(n, _)| *n > 0)
            .fold((0, None), |(n, at), (m, a)| (n + m, at.or(a)))
    };
    let ((before, at), (after, _)) = (count(&l.old), count(&l.new));
    // Three checks are often written as one; to none they aren't.
    if before > 0 && (after == 0 || before > 3 * after) {
        let text = match (before, after) {
            (1, 0) => "A check in a test is gone.".to_string(),
            (n, 0) => format!("{n} checks in a test are gone."),
            (n, m) => format!("{n} checks in a test became {m}."),
        };
        out.push(flag(FlagKind::TestWeaker, text, at));
    }
}

/// A check for a value that became one for anything.
fn looser(l: &Look, lang: Lang) -> Option<(&'static str, &'static str)> {
    let (exact, loose): (&[&'static str], &[&'static str]) = match lang {
        Lang::Js => (
            &[
                "toEqual",
                "toBe",
                "toStrictEqual",
                "toMatchObject",
                "toHaveBeenCalledWith",
            ],
            &["toBeDefined", "toBeTruthy", "toHaveBeenCalled", "anything"],
        ),
        Lang::Python => (
            &["assertEqual", "assertRaises"],
            &["assertIsNotNone", "assertTrue"],
        ),
        Lang::Rust => (&["assert_eq!"], &["is_ok", "is_some"]),
        _ => return None,
    };
    let news = |side: &'_ [Seen<'_>], words: &[&'static str]| -> Vec<&'static str> {
        let code = side.iter().filter(|s| s.test && s.news);
        code.filter_map(|s| words.iter().find(|w| has_word(&s.parts.code, w)))
            .copied()
            .collect()
    };
    // Only when nothing else happened to the checks here.
    let (before, after) = (news(&l.old, exact), news(&l.new, loose));
    let still = news(&l.new, exact).len();
    let was = news(&l.old, loose).len();
    (before.len() == after.len() && still == 0 && was == 0)
        .then(|| Some((*before.first()?, *after.first()?)))?
}

// --------------------------------------------------------- marks in the code

/// A word that was looked for, with its brackets closed: `#[ignore]`.
fn closed(w: &str) -> String {
    let mut open = Vec::new();
    for c in w.chars() {
        match c {
            '[' => open.push(']'),
            '(' => open.push(')'),
            ']' | ')' => drop(open.pop()),
            _ => {}
        }
    }
    w.chars().chain(open.into_iter().rev()).collect()
}

/// What a line switches off or leaves for later. The word is also what is
/// counted: one that was in the file before is no news.
fn mark_of(s: &Seen, lang: Lang) -> Option<(FlagKind, &'static str, String)> {
    use FlagKind::{CheckOff, TestSkipped, Unfinished};
    let c = s.parts.code.trim();
    let note = s
        .parts
        .comment
        .trim_start_matches(['/', '*', '!', '#', ' ']);
    let has = |words: &[&'static str], t: &str| words.iter().find(|w| t.contains(**w)).copied();
    let word = |words: &[&'static str]| words.iter().find(|w| has_word(c, w)).copied();
    let skip = |w| {
        Some((
            TestSkipped,
            w,
            format!("A test is skipped: `{}`.", closed(w)),
        ))
    };
    let off = |w| {
        Some((
            CheckOff,
            w,
            format!("Switches a check off: `{}`.", closed(w)),
        ))
    };

    // Tests that don't run.
    let skipped = match lang {
        Lang::Rust => has(&["#[ignore"], c),
        Lang::Js if s.test => word(&[
            "it.skip",
            "test.skip",
            "describe.skip",
            "xit(",
            "xtest(",
            "xdescribe(",
            "test.fixme",
        ]),
        Lang::Python if s.test => word(&[
            "mark.skip",
            "mark.xfail",
            "unittest.skip",
            "pytest.skip",
            "self.skipTest",
        ]),
        Lang::Go if s.test => word(&["t.Skip", "t.Skipf", "t.SkipNow"]),
        Lang::Java if s.test => word(&["@Disabled", "@Ignore"]),
        Lang::CSharp if s.test => has(&["[Ignore", "Skip = \"\"", "Skip=\"\""], c),
        Lang::Ruby if s.test => {
            let starts = ["skip", "pending", "xit", "xdescribe"].iter();
            let starts = starts.filter(|w| c.split([' ', '(']).next() == Some(**w));
            starts.copied().next()
        }
        Lang::Php if s.test => has(&["markTestSkipped", "markTestIncomplete", "->skip("], c),
        _ => None,
    };
    if let Some(w) = skipped {
        return skip(w.trim_end_matches('('));
    }
    if lang == Lang::Js
        && s.test
        && let Some(w) = word(&[
            "it.only",
            "test.only",
            "describe.only",
            "fit(",
            "fdescribe(",
        ])
    {
        let w = w.trim_end_matches('(');
        return Some((
            TestSkipped,
            w,
            format!("Only this test runs, no other: `{w}`."),
        ));
    }

    // Checks that are switched off.
    let code = match lang {
        Lang::Rust => has(&["#[allow(", "#![allow(", "#[expect(", "#![expect("], c),
        Lang::Java => word(&["@SuppressWarnings", "@Suppress"]),
        Lang::CSharp => has(&["#pragma warning disable", "SuppressMessage("], c),
        _ => None,
    };
    if let Some(w) = code {
        // `#[allow(clippy::x)]` as it is there.
        let from = c.find(w).unwrap_or(0);
        let whole = c[from..].find(']').map_or(w, |e| &c[from..=from + e]);
        let text = format!("Switches a check off: {}.", quoted(whole));
        return Some((CheckOff, w, text));
    }
    let comment = match lang {
        Lang::Js => {
            let w = has(
                &[
                    "eslint-disable",
                    "@ts-ignore",
                    "@ts-nocheck",
                    "biome-ignore",
                ],
                note,
            );
            w.or_else(|| has(&["@ts-expect-error"], note).filter(|_| !s.test))
        }
        Lang::Python => has(
            &[
                "type: ignore",
                "pylint: disable",
                "pyright: ignore",
                "mypy: ignore",
                "noqa",
            ],
            note,
        ),
        Lang::Go => note.starts_with("nolint").then_some("nolint"),
        Lang::Ruby => has(&["rubocop:disable"], note),
        Lang::Php => has(
            &["@phpstan-ignore", "@psalm-suppress", "phpcs:ignore"],
            note,
        ),
        _ => None,
    };
    if let Some(w) = comment.filter(|w| note.starts_with(w)) {
        return off(w);
    }
    let tight: String = c.split_whitespace().collect();
    let unsafe_tls = [
        "verify=False",
        "rejectUnauthorized:false",
        "InsecureSkipVerify:true",
        "danger_accept_invalid_certs(true)",
        "danger_accept_invalid_hostnames(true)",
        "CURLOPT_SSL_VERIFYPEER,false",
        "VERIFY_NONE",
    ];
    if !s.test
        && let Some(w) = unsafe_tls.into_iter().find(|w| tight.contains(w))
    {
        let text = "Doesn't check who the other computer is (its certificate).".into();
        return Some((CheckOff, w, text));
    }

    // What isn't done.
    if s.test || lang == Lang::Other {
        return None;
    }
    let undone = |t: &str| {
        let t = t.to_lowercase();
        t.contains("not implemented") || t.contains("not yet implemented") || t.trim() == "todo"
    };
    let raises = match lang {
        Lang::Rust => word(&["todo!", "unimplemented!"]).is_some(),
        Lang::Js => has_word(c, "throw") && s.parts.strings.iter().any(|t| undone(t)),
        Lang::CSharp => has_word(c, "NotImplementedException"),
        Lang::Go => c.contains("panic(") && s.parts.strings.iter().any(|t| undone(t)),
        Lang::Java => {
            c.contains("UnsupportedOperationException(")
                && s.parts.strings.iter().any(|t| undone(t))
                || c.contains("TODO(")
        }
        Lang::Ruby | Lang::Php => {
            (has_word(c, "raise") || has_word(c, "throw"))
                && s.parts.strings.iter().any(|t| undone(t))
        }
        // An abstract method in Python does that too.
        Lang::Python | Lang::Other => false,
    };
    if raises {
        return Some((
            Unfinished,
            "raises",
            "Not written yet: it fails when it runs.".into(),
        ));
    }
    let start = note.split([':', '(', ' ']).next().unwrap_or("");
    if let Some(w) = ["TODO", "FIXME", "XXX", "HACK"]
        .into_iter()
        .find(|w| *w == start)
    {
        return Some((Unfinished, w, format!("{w}: something is left to do.")));
    }
    let low = note.to_lowercase();
    let pretends = [
        "in a real implementation",
        "in a real app",
        "in a real application",
        "in a real system",
        "placeholder implementation",
        "stub implementation",
        "mock data",
        "dummy data",
        "fake data",
        "hardcoded for now",
        "simulated for now",
        "for now, just return",
        "for now just return",
        "not implemented yet",
    ];
    pretends.into_iter().find(|w| low.contains(w)).map(|w| {
        (
            Unfinished,
            w,
            format!("Says that it isn't the real thing: \"{w}\"."),
        )
    })
}

fn marks(looks: &[Look], lang: Lang, out: &mut [Vec<Flag>]) {
    if lang == Lang::Other {
        return;
    }
    let mut before: HashMap<(FlagKind, &str), usize> = HashMap::new();
    for s in looks.iter().flat_map(|l| &l.old).filter(|s| s.news) {
        if let Some((kind, word, _)) = mark_of(s, lang) {
            *before.entry((kind, word)).or_default() += 1;
        }
    }
    for (l, out) in looks.iter().zip(out) {
        for (i, s) in l.new.iter().enumerate().filter(|(_, s)| s.news) {
            let Some((kind, word, text)) = mark_of(s, lang) else {
                continue;
            };
            if let Some(n) = before.get_mut(&(kind, word)).filter(|n| **n > 0) {
                *n -= 1;
                continue;
            }
            // `if testing.Short() { t.Skip() }`: the user asks for that.
            let above = l.new[..i].iter().rev().take(2);
            let asked = { above }.any(|a| {
                let c = a.parts.code.trim_start();
                (c.starts_with("if ") || c.starts_with("unless ")) && kind == FlagKind::TestSkipped
            });
            if asked {
                continue;
            }
            out.push(flag(kind, text, s.at()));
        }
    }
}

// ------------------------------------------------------------- hidden errors

/// An error that is caught and dropped, with nothing said about why.
fn hidden_errors(l: &Look, lang: Lang, out: &mut Vec<Flag>) {
    let was: HashSet<String> = l.old.iter().map(|s| tight(&s.parts.code)).collect();
    for (i, s) in l.new.iter().enumerate() {
        if s.test || !s.news {
            continue;
        }
        let c = s.parts.code.trim();
        let t = tight(c);
        let mut below = l.new[i + 1..].iter();
        let next = below.next();
        // A comment says why.
        let silent = s.parts.comment.is_empty() && next.is_none_or(|n| n.parts.comment.is_empty());
        let next = next.map_or("", |n| n.parts.code.trim());
        let hides = match lang {
            Lang::Js | Lang::Java | Lang::CSharp | Lang::Php => {
                let caught = t.rsplit_once("catch").map(|(_, r)| r);
                let opens = |r: &str| match r.split_once('{') {
                    Some((head, body)) => {
                        let head =
                            head.is_empty() || (head.starts_with('(') && head.ends_with(')'));
                        head && (body.starts_with('}')
                            || (body.is_empty() && next.starts_with('}')))
                    }
                    None => false,
                };
                caught.is_some_and(opens)
                    || (lang == Lang::Js
                        && [
                            ".catch(()=>{})",
                            ".catch(()=>null)",
                            ".catch(()=>undefined)",
                        ]
                        .iter()
                        .any(|e| t.contains(e)))
            }
            Lang::Python => {
                let caught = c == "except:" || (c.starts_with("except ") && c.ends_with(':'));
                (caught && matches!(next, "pass" | "..."))
                    || (c.starts_with("except") && (t.ends_with(":pass")))
            }
            Lang::Go => t == "iferr!=nil{" && next == "}",
            Lang::Ruby => {
                c.contains(" rescue nil")
                    || ((c == "rescue" || c.starts_with("rescue ")) && next == "end")
            }
            Lang::Rust => t.starts_with("Err(_)=>{}") || t.starts_with("Err(_)=>(),"),
            Lang::Other => false,
        };
        if hides && silent && !was.contains(&t) {
            let text = "An error is caught here and nobody hears of it.";
            out.push(flag(FlagKind::ErrorHidden, text, s.at()));
        }
    }
}

fn tight(code: &str) -> String {
    code.split_whitespace().collect()
}

// ------------------------------------------------------ files with a meaning

fn pipeline(f: &File) -> Option<Flag> {
    let low = f.path.to_lowercase();
    let file = name(&low);
    let inside = |dir: &str| low.starts_with(dir) || low.contains(&format!("/{dir}"));
    let ci = inside(".github/workflows/")
        || inside(".github/actions/")
        || inside(".circleci/")
        || inside(".buildkite/")
        || matches!(
            file,
            ".gitlab-ci.yml" | "azure-pipelines.yml" | "jenkinsfile" | ".travis.yml"
        );
    let hooks = inside(".husky/")
        || inside(".githooks/")
        || matches!(file, "lefthook.yml" | ".pre-commit-config.yaml");
    let agent = (inside(".claude/") && file.starts_with("settings"))
        || inside(".claude/hooks/")
        || (inside(".codex/") && file == "config.toml")
        || file == ".mcp.json";
    let build = matches!(file, "build.rs" | "makefile" | "justfile" | "codeowners")
        || file == "dockerfile"
        || file.starts_with("dockerfile.")
        || file.ends_with(".dockerfile");
    let text = if ci {
        "Changes what runs in CI."
    } else if hooks {
        "Changes what git runs by itself."
    } else if agent {
        "Changes what coding agents may do or run here."
    } else if file == "codeowners" {
        "Changes who has to approve changes."
    } else if build {
        "Changes how the project is built."
    } else {
        return None;
    };
    Some(flag(FlagKind::Pipeline, text, None))
}

fn in_migrations(path: &str) -> bool {
    let low = path.to_lowercase();
    let folder = &low[..low.len() - name(&low).len()];
    let ext = name(&low).rsplit_once('.').map_or("", |(_, e)| e);
    { folder }
        .split('/')
        .any(|d| matches!(d, "migrations" | "migrate" | "migration" | "versions"))
        && matches!(
            ext,
            "sql" | "rb" | "py" | "ts" | "js" | "php" | "go" | "cs" | "java" | "rs"
        )
        && (!folder.contains("versions/") || folder.contains("alembic/"))
}

/// Words of SQL that change tables, and those that lose data.
fn table_words(text: &str) -> Option<bool> {
    let t = text.trim_start().trim_start_matches(['"', '\'', '`', '(']);
    let up: String = t.chars().take(80).collect::<String>().to_uppercase();
    let words: Vec<&str> = up.split_whitespace().collect();
    match words[..] {
        ["DROP", "TABLE" | "COLUMN" | "DATABASE" | "SCHEMA", ..] | ["TRUNCATE", "TABLE", ..] => {
            Some(true)
        }
        ["ALTER", "TABLE", _, "DROP", w, ..] if w != "CONSTRAINT" => Some(true),
        ["DELETE", "FROM", table] => table.ends_with(';').then_some(true),
        ["ALTER", "TABLE", ..] => Some(false),
        ["CREATE", "TABLE", ..] => Some(false),
        ["CREATE", "UNIQUE", "INDEX", ..] => Some(false),
        _ => None,
    }
}

fn database(f: &File) -> Vec<Flag> {
    let low = f.path.to_lowercase();
    let schema = low.ends_with("db/schema.rb") || low.ends_with(".prisma");
    let migration = in_migrations(&f.path);
    let sql = low.ends_with(".sql");
    if is_test(&f.path) || f.state == State::Moved && f.hunks.is_empty() {
        return Vec::new();
    }
    let news = |l: &&Line| l.kind == Kind::Added && !l.moved;
    let mut lines = f.hunks.iter().flat_map(|h| &h.lines).filter(news);
    let words = |l: &Line| table_words(&l.text);
    let mut out = Vec::new();
    if migration || schema || sql {
        let loses = f.hunks.iter().flat_map(|h| &h.lines).filter(news);
        let loses = { loses }.find(|l| words(l) == Some(true));
        if let Some(l) = loses {
            out.push(flag(FlagKind::Database, "Deletes data for good.", l.new));
        } else if migration && f.state == State::Changed {
            let text = "Changes a step for the database that may have run already.";
            out.push(flag(FlagKind::Database, text, None));
        } else if migration || schema || lines.any(|l| words(l).is_some()) {
            out.push(flag(
                FlagKind::Database,
                "Changes the database's tables.",
                None,
            ));
        }
    } else if Lang::of(&f.path) != Lang::Other {
        // SQL within the code. Upper case, or it could be any sentence.
        let shouts = |l: &&Line| {
            let t = l
                .text
                .trim_start()
                .trim_start_matches(['"', '\'', '`', '(']);
            t.starts_with(|c: char| c.is_uppercase())
                && t.split_whitespace()
                    .take(2)
                    .all(|w| w.chars().all(|c| c.is_uppercase()))
        };
        let hit = lines.find(|l| shouts(l) && words(l).is_some());
        if let Some(l) = hit {
            let text = match words(l) {
                Some(true) => "Deletes data for good.",
                _ => "Changes the database's tables.",
            };
            out.push(flag(FlagKind::Database, text, l.new));
        }
    }
    out
}

// -------------------------------------------------------------- dependencies

fn is_version(v: &str) -> bool {
    let v = v.trim_start_matches(['^', '~', '>', '<', '=', 'v', ' ']);
    v.starts_with(|c: char| c.is_ascii_digit()) || matches!(v, "*" | "latest")
}

/// The dependency this line names, and its version if it has one.
fn dependency(file: &str, path: &str, line: &str, section: &str) -> Option<(String, String)> {
    let t = line.trim().trim_end_matches(',');
    let named = |n: &str, v: &str| {
        let clean = |s: &str| s.trim().trim_matches(['"', '\'']).to_string();
        Some((clean(n), clean(v))).filter(|(n, _)| !n.is_empty())
    };
    let string = |t: &str| {
        let q = t.find(['"', '\''])?;
        let end = t[q + 1..].find(['"', '\''])?;
        Some((t[q + 1..q + 1 + end].to_string(), q + end + 2))
    };
    match file {
        "cargo.toml" | "pyproject.toml" => {
            if t.starts_with(['#', '[']) {
                return None;
            }
            // `dependencies = [ "name>=1", … ]`
            if let Some(inner) = t.strip_prefix(['"', '\'']) {
                let inner = inner.trim_end_matches(['"', '\'']);
                let end = inner.find(['>', '<', '=', '~', '!'])?;
                return (section.contains("dependencies") || section == "?")
                    .then(|| named(&inner[..end], &inner[end..]))?;
            }
            let (n, v) = t.split_once('=')?;
            let (n, v) = (n.trim(), v.trim());
            let table = v.starts_with('{');
            // One of the project's own.
            if table && (v.contains("path =") || v.contains("workspace = true")) {
                return None;
            }
            let own = [
                "version",
                "edition",
                "rust-version",
                "name",
                "resolver",
                "requires-python",
                "python",
                "target-version",
                "line-length",
                "minversion",
                "opt-level",
                "debug",
                "codegen-units",
            ];
            if own.contains(&n) || n.contains(' ') {
                return None;
            }
            let version = match table {
                true => {
                    let after = v.split_once("version").map(|(_, r)| r);
                    let git = v.contains("git =").then(|| "git".to_string());
                    after.and_then(string).map(|(s, _)| s).or(git)?
                }
                false => string(v).filter(|(s, _)| is_version(s))?.0,
            };
            (section.contains("dependencies") || section == "?").then(|| named(n, &version))?
        }
        "package.json" | "composer.json" => {
            let (n, v) = t.split_once(':')?;
            let v = v.trim().trim_matches('"');
            let known = section == "?" || section.to_lowercase().contains("dependencies");
            let known = known || section.starts_with("require");
            let from = ["git", "http", "npm:", "file:", "github:"];
            let good = is_version(v) || from.iter().any(|f| v.starts_with(f));
            let own = [
                "\"version\"",
                "\"node\"",
                "\"npm\"",
                "\"php\"",
                "\"pnpm\"",
                "\"yarn\"",
            ];
            (known && good && !own.contains(&n.trim())).then(|| named(n, v))?
        }
        "go.mod" => {
            let t = t.strip_prefix("require ").unwrap_or(t);
            let (n, v) = t.split_once(' ')?;
            (n.contains('.') && v.starts_with('v') && !v.contains("// indirect"))
                .then(|| named(n, v))?
        }
        "gemfile" => {
            let (n, _) = string(t.strip_prefix("gem ")?)?;
            named(&n, t.split_once(',').map_or("", |(_, v)| v))
        }
        "pom.xml" => {
            let (_, r) = t.split_once("<artifactId>")?;
            named(r.split_once('<')?.0, "")
        }
        _ if file.starts_with("requirements") && file.ends_with(".txt") => {
            if t.is_empty() || t.starts_with(['#', '-']) {
                return None;
            }
            let end = t
                .find(['>', '<', '=', '~', '!', ';', ' ', '['])
                .unwrap_or(t.len());
            named(&t[..end], &t[end..])
        }
        _ if file.starts_with("build.gradle") => {
            let word = t.split([' ', '(']).next()?;
            let (n, _) = string(&t[word.len()..])?;
            let (n, v) = n.rsplit_once(':')?;
            (word.to_lowercase().ends_with("implementation") || word == "api")
                .then(|| named(n, v))?
        }
        _ if path.ends_with(".csproj") => {
            let (_, r) = t.split_once("<PackageReference Include=\"")?;
            let v = r
                .split_once("Version=\"")
                .and_then(|(_, v)| v.split('"').next());
            named(r.split('"').next()?, v.unwrap_or(""))
        }
        _ => None,
    }
}

/// The part of the file a line belongs to, `?` when it isn't in the hunk.
fn section(now: &mut String, file: &str, line: &str) {
    let t = line.trim();
    if file.ends_with(".toml") {
        if let Some(s) = t.strip_prefix('[') {
            *now = s.trim_end_matches(']').to_string();
        } else if t.contains("ependencies = [") || t.contains("requires = [") {
            *now = "dependencies".into();
        }
    } else if file.ends_with(".json") {
        if let Some((n, _)) = t.split_once(':').filter(|(_, v)| v.trim() == "{") {
            *now = n.trim_matches('"').to_string();
        } else if t.starts_with('}') {
            *now = String::new();
        }
    }
}

fn dependencies(f: &File, l: &Look, out: &mut Vec<Flag>) {
    let low = f.path.to_lowercase();
    let file = name(&low);
    let read = |side: &[Seen]| -> Vec<(String, String, Option<u32>)> {
        let mut now = "?".to_string();
        let mut found = Vec::new();
        for s in side {
            section(&mut now, file, &s.line.text);
            if s.news
                && let Some((n, v)) = dependency(file, &low, &s.line.text, &now)
            {
                found.push((n, v, s.at()));
            }
        }
        found
    };
    if file == "package.json" {
        let runs = [
            "\"preinstall\"",
            "\"install\"",
            "\"postinstall\"",
            "\"prepare\"",
        ];
        for s in l.new.iter().filter(|s| s.news) {
            if runs.iter().any(|r| s.line.text.trim_start().starts_with(r)) {
                let text = "Runs a command whenever somebody installs the project.";
                out.push(flag(FlagKind::Pipeline, text, s.at()));
            }
        }
    }
    let (old, new) = (read(&l.old), read(&l.new));
    let known: HashMap<&str, &str> = old.iter().map(|(n, v, _)| (&n[..], &v[..])).collect();
    let fresh: Vec<_> = new
        .iter()
        .filter(|(n, ..)| !known.contains_key(n.as_str()))
        .collect();
    let bumped: Vec<_> = new
        .iter()
        .filter(|(n, v, _)| known.get(n.as_str()).is_some_and(|k| *k != v.as_str()))
        .collect();
    for (what, some) in [("New", fresh), ("Another version of", bumped)] {
        let Some((_, _, at)) = some.first() else {
            continue;
        };
        let mut names: Vec<String> = some.iter().take(4).map(|(n, ..)| quoted(n)).collect();
        if some.len() > 4 {
            names.push(format!("{} more", some.len() - 4));
        }
        let what = if what == "New" && some.len() > 1 {
            "New dependencies:"
        } else if what == "New" {
            "New dependency:"
        } else {
            what
        };
        let text = format!("{what} {}.", names.join(", "));
        out.push(flag(FlagKind::Dependency, text, *at));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn brackets_are_closed() {
        for (w, shown) in [
            ("#[ignore", "#[ignore]"),
            ("xit(", "xit()"),
            ("@Ignore", "@Ignore"),
        ] {
            assert_eq!(super::closed(w), shown);
        }
    }
}
