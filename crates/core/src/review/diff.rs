//! What git prints, as files and hunks.

use std::collections::HashMap;
use std::fmt::Write;

use sha2::{Digest, Sha256};

use super::{File, Hunk, Kind, Line, MAX_LINE, State};

/// One line of git's list of changed files:
/// `:100644 100755 0a1b… 2c3d… M<tab>path`.
struct Entry {
    old_mode: u32,
    new_mode: u32,
    letter: u8,
    /// The names as git writes them, maybe in quotes.
    old: Vec<u8>,
    new: Vec<u8>,
    file: File,
}

/// A name as git writes it. One with quotes, control characters or a line
/// break is in quotes, with escapes as in C.
fn unquote(name: &[u8]) -> Vec<u8> {
    let inner = name.strip_prefix(b"\"").and_then(|n| n.strip_suffix(b"\""));
    let Some(inner) = inner else {
        return name.to_vec();
    };
    let mut out = Vec::with_capacity(inner.len());
    let mut rest = inner.iter().copied().peekable();
    while let Some(b) = rest.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        out.push(match rest.next().unwrap_or(b'\\') {
            b'a' => 7,
            b'b' => 8,
            b't' => b'\t',
            b'n' => b'\n',
            b'v' => 11,
            b'f' => 12,
            b'r' => b'\r',
            c @ b'0'..=b'7' => {
                let mut n = u32::from(c - b'0');
                for _ in 0..2 {
                    if let Some(d) = rest.next_if(|d| (b'0'..=b'7').contains(d)) {
                        n = n * 8 + u32::from(d - b'0');
                    }
                }
                n as u8
            }
            c => c,
        });
    }
    out
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn entry(line: &[u8]) -> Option<Entry> {
    let mut parts = line.strip_prefix(b":")?.split(|b| *b == b'\t');
    let info = text(parts.next()?);
    let mut info = info.split(' ');
    let mode = |s: Option<&str>| u32::from_str_radix(s?, 8).ok();
    let (old_mode, new_mode) = (mode(info.next())?, mode(info.next())?);
    let letter = info.nth(2)?.bytes().next()?;
    let old = parts.next()?.to_vec();
    let new = parts.next().map_or_else(|| old.clone(), <[u8]>::to_vec);
    let file = File {
        path: text(&unquote(&new)),
        was: (letter == b'R').then(|| text(&unquote(&old))),
        state: match letter {
            b'A' | b'C' => State::New,
            b'D' => State::Deleted,
            b'R' => State::Moved,
            _ => State::Changed,
        },
        ..File::default()
    };
    Some(Entry {
        old_mode,
        new_mode,
        letter,
        old,
        new,
        file,
    })
}

impl Entry {
    /// The first line of its diff.
    fn header(&self) -> Vec<u8> {
        let with = |prefix: &[u8], name: &[u8]| match name.strip_prefix(b"\"") {
            Some(rest) => [b"\"", prefix, rest].concat(),
            None => [prefix, name].concat(),
        };
        let (a, b) = (with(b"a/", &self.old), with(b"b/", &self.new));
        [b"diff --git ", &a[..], b" ", &b[..]].concat()
    }

    /// What is to know about a file besides its lines, or instead of them.
    fn note(&self, whole: bool) -> Option<String> {
        const LINK: u32 = 0o120000;
        const REPO: u32 = 0o160000;
        let f = &self.file;
        let (old, new) = (self.old_mode, self.new_mode);
        let program = |m: u32| m & 0o170000 == 0o100000 && m & 0o111 != 0;
        let say = if old == REPO || new == REPO {
            "A repository of its own. Only which commit it is on is shown."
        } else if self.letter == b'T' {
            match (old, new) {
                (_, LINK) => "It was a file and is a link now.",
                (LINK, _) => "It was a link and is a file now.",
                _ => "It is another kind of file now.",
            }
        } else if new == LINK {
            "A link: what is shown is where it leads."
        } else if f.binary {
            "Not text, or larger than 8 MB, so its lines aren't shown."
        } else if old != 0 && new != 0 && program(old) != program(new) {
            match program(new) {
                true => "It can be run as a program now.",
                false => "It can't be run as a program any more.",
            }
        } else if !whole && f.left_out > 0 {
            "Not all of it is shown: the changes together are too large to read."
        } else if f.hunks.is_empty() {
            match f.state {
                State::New => "It is empty.",
                State::Deleted => "It was empty.",
                State::Moved => return None,
                State::Changed => "Only spaces or line ends changed.",
            }
        } else if only_line_ends(f) {
            "Only its line ends changed."
        } else {
            return None;
        };
        Some(say.into())
    }
}

/// Lines without their `\n`.
struct Lines<'a>(&'a [u8]);

impl<'a> Lines<'a> {
    fn peek(&self) -> Option<&'a [u8]> {
        if self.0.is_empty() {
            return None;
        }
        self.0.split(|b| *b == b'\n').next()
    }
}

impl<'a> Iterator for Lines<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        let l = self.peek()?;
        self.0 = self.0.get(l.len() + 1..).unwrap_or_default();
        Some(l)
    }
}

/// `@@ -1,2 +3,4 @@ within`: where and how many before and after.
fn hunk_head(line: &[u8]) -> Option<([u32; 4], String)> {
    let line = text(line);
    let (ranges, within) = line.strip_prefix("@@ -")?.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let range = |r: &str| -> Option<(u32, u32)> {
        let (a, n) = r.split_once(',').unwrap_or((r, "1"));
        Some((a.parse().ok()?, n.parse().ok()?))
    };
    let ((a, an), (b, bn)) = (range(old)?, range(new)?);
    Some(([a, an, b, bn], within.trim().to_string()))
}

/// As much of a line as is shown, and how much isn't.
fn shown(raw: &[u8]) -> (String, u32) {
    if raw.len() <= MAX_LINE {
        return (text(raw), 0);
    }
    let mut end = MAX_LINE;
    // Not in the middle of a character.
    while end > MAX_LINE - 4 && raw[end] & 0xc0 == 0x80 {
        end -= 1;
    }
    (text(&raw[..end]), (raw.len() - end) as u32)
}

/// The name of a hunk, from everything in it.
struct Name(Sha256);

impl Name {
    fn new(path: &str, within: &str) -> Name {
        let h = Sha256::new().chain_update(path).chain_update([0]);
        Name(h.chain_update(within).chain_update([0]))
    }

    fn see(&mut self, sign: u8, line: &[u8]) {
        self.0.update([sign]);
        self.0.update(line);
        self.0.update(b"\n");
    }
}

fn hex(h: Sha256) -> String {
    let mut out = String::new();
    for b in &h.finalize()[..10] {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// The hunk that starts at `head`. `None` when its end is missing.
fn hunk(head: &[u8], lines: &mut Lines, path: &str) -> Option<Hunk> {
    let ([old_start, mut old_left, new_start, mut new_left], within) = hunk_head(head)?;
    let mut name = Name::new(path, &within);
    let mut h = Hunk {
        old_start,
        new_start,
        within,
        ..Hunk::default()
    };
    let (mut old, mut new) = (old_start, new_start);
    loop {
        if let Some(l) = lines.peek().filter(|l| l.starts_with(b"\\"))
            && let Some(last) = h.lines.last_mut()
        {
            last.no_end = true;
            name.see(b'\\', l);
            lines.next();
        }
        if old_left == 0 && new_left == 0 {
            h.id = format!("{}@{old_start}", hex(name.0));
            return Some(h);
        }
        // An empty line without its space comes from a setting.
        let (sign, raw) = match lines.next()?.split_first() {
            Some((sign, raw)) => (*sign, raw),
            None => (b' ', &[][..]),
        };
        let mut line = Line {
            kind: match sign {
                b'+' => Kind::Added,
                b'-' => Kind::Removed,
                b' ' => Kind::Same,
                _ => return None,
            },
            ..Line::default()
        };
        if sign != b'+' {
            old_left = old_left.checked_sub(1)?;
            line.old = Some(old);
            old += 1;
        }
        if sign != b'-' {
            new_left = new_left.checked_sub(1)?;
            line.new = Some(new);
            new += 1;
        }
        name.see(sign, raw);
        let body = raw.strip_suffix(b"\r");
        line.cr = body.is_some();
        let body = body.unwrap_or(raw);
        (line.text, line.cut) = shown(body);
        line.whole = (line.cut > 0).then(|| text(body));
        h.lines.push(line);
    }
}

/// Files that a program writes, by name.
fn made_by_a_program(path: &str) -> bool {
    const NAMES: [&str; 21] = [
        "cargo.lock",
        "package-lock.json",
        "npm-shrinkwrap.json",
        "yarn.lock",
        "pnpm-lock.yaml",
        "bun.lock",
        "bun.lockb",
        "deno.lock",
        "poetry.lock",
        "uv.lock",
        "pdm.lock",
        "pipfile.lock",
        "composer.lock",
        "gemfile.lock",
        "podfile.lock",
        "pubspec.lock",
        "mix.lock",
        "flake.lock",
        "go.sum",
        "packages.lock.json",
        "gradle.lockfile",
    ];
    const ENDS: [&str; 11] = [
        ".min.js",
        ".min.css",
        ".js.map",
        ".css.map",
        ".pb.go",
        "_pb2.py",
        "_pb2_grpc.py",
        ".pb.cc",
        ".pb.h",
        ".g.dart",
        ".designer.cs",
    ];
    let path = path.to_lowercase();
    let name = path.rsplit('/').next().unwrap_or(&path);
    NAMES.contains(&name)
        || ENDS.iter().any(|e| name.ends_with(e))
        || path.split('/').any(|p| p == "node_modules")
}

/// Its first lines say that a program wrote it.
fn says_generated(f: &File) -> bool {
    let first = f.hunks.first().into_iter().flat_map(|h| &h.lines);
    let mut first = first.take_while(|l| l.new.or(l.old).is_some_and(|n| n <= 8));
    first.any(|l| {
        let t = l.text.trim_start();
        let comment = ["//", "#", "/*", "*", "<!--", "--", ";"];
        comment.iter().any(|c| t.starts_with(c))
            && (t.contains("@generated")
                || t.contains("<auto-generated")
                || (t.contains("enerated") && t.contains("DO NOT EDIT")))
    })
}

fn only_line_ends(f: &File) -> bool {
    let side = |kind: Kind| {
        let lines = f.hunks.iter().flat_map(|h| &h.lines);
        lines.filter(move |l| l.kind == kind)
    };
    f.added > 0
        && f.added == f.removed
        && side(Kind::Added).zip(side(Kind::Removed)).all(|(a, r)| {
            a.text == r.text && a.cut == r.cut && (a.cr, a.no_end) != (r.cr, r.no_end)
        })
}

/// Read what `git diff-tree --raw -p` printed, in its order.
pub fn parse(raw: &[u8], whole: bool) -> Vec<File> {
    let mut lines = Lines(raw);
    let mut all: Vec<Entry> = Vec::new();
    while let Some(l) = lines.peek().filter(|l| l.starts_with(b":")) {
        all.extend(entry(l));
        lines.next();
    }
    let headers = all.iter().enumerate().map(|(i, e)| (e.header(), i));
    let by_header: HashMap<Vec<u8>, usize> = headers.collect();
    // Files with a diff, whole or not. One whose changes are ignored has none.
    let mut met = vec![false; all.len()];
    let mut at = None;
    while let Some(l) = lines.next() {
        if l.starts_with(b"diff --git ") {
            at = by_header.get(l).copied();
            continue;
        }
        let Some(i) = at else { continue };
        met[i] = true;
        let f = &mut all[i].file;
        if l.starts_with(b"@@ ") {
            match hunk(l, &mut lines, &f.path) {
                Some(h) => f.hunks.push(h),
                None => f.left_out += 1,
            }
        } else if l.starts_with(b"Binary files ") {
            f.binary = true;
        }
    }
    let last = met.iter().rposition(|m| *m);
    let mut files = Vec::with_capacity(all.len());
    for (i, mut e) in all.into_iter().enumerate() {
        let f = &mut e.file;
        for l in f.hunks.iter().flat_map(|h| &h.lines) {
            f.added += u32::from(l.kind == Kind::Added);
            f.removed += u32::from(l.kind == Kind::Removed);
        }
        f.generated = made_by_a_program(&f.path) || says_generated(f);
        // Where the text was cut, and after it.
        if !whole && last.is_none_or(|l| i >= l) {
            f.left_out = f.left_out.max(1);
        }
        e.file.note = e.note(whole);
        files.push(e.file);
    }
    files
}
