//! Changes that git doesn't tell about by itself: files it was told to
//! ignore, repositories inside this one, and files it no longer tracks but
//! that are still there. A review shows them, or names them.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

use crate::carry::{Git, words};

type Result<T> = std::result::Result<T, String>;
type Name = Vec<u8>;

/// Repositories in repositories in repositories.
const DEEP: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Git was told not to look at its changes. They are in the diff.
    Hidden,
    /// A repository inside this one with changes that aren't in the diff.
    Inside,
    /// The same, and this one doesn't know it.
    New,
    /// Not tracked any more, but on disk as it was.
    Kept,
    /// Not tracked any more, on disk, and changed.
    KeptChanged,
    /// Files that an undo which was cut off left alone. `path` also says where
    /// they are as they were.
    Cut,
    /// A move that was cut off left something. `path` is a sentence.
    Moved,
}

const KINDS: [(Kind, u8); 7] = [
    (Kind::Cut, b'u'),
    (Kind::Moved, b'm'),
    (Kind::Hidden, b'h'),
    (Kind::Inside, b'i'),
    (Kind::New, b'n'),
    (Kind::Kept, b'k'),
    (Kind::KeptChanged, b'c'),
];

/// Something about `path`, which is as it is in the diff.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Aside {
    pub kind: Kind,
    pub path: String,
}

/// For the way from a box.
pub fn pack(all: &[Aside]) -> Vec<u8> {
    let mut out = Vec::new();
    for a in all {
        out.extend(KINDS.iter().find(|k| k.0 == a.kind).map(|k| k.1));
        out.extend(a.path.as_bytes());
        out.push(0);
    }
    out
}

pub fn unpack(raw: &[u8]) -> Vec<Aside> {
    let one = |w: &[u8]| {
        let (letter, path) = w.split_first()?;
        Some(Aside {
            kind: KINDS.iter().find(|k| k.1 == *letter)?.0,
            path: String::from_utf8_lossy(path).into_owned(),
        })
    };
    words(raw).filter_map(one).collect()
}

pub(crate) fn cut_off(shelf: &Path, g: &Git) -> Vec<Aside> {
    let all = crate::undo::told(shelf, &g.top).into_iter();
    let moves = crate::put::told(shelf, &g.top).into_iter();
    let one = |kind| move |path| Aside { kind, path };
    all.map(one(Kind::Cut))
        .chain(moves.map(one(Kind::Moved)))
        .collect()
}

/// What stands out in the index, for the whole repository.
#[derive(Debug, Clone, Default)]
pub(crate) struct Odd {
    /// `assume-unchanged`, and `skip-worktree` where the file is there. A
    /// sparse checkout leaves it out on purpose.
    pub hidden: Vec<Name>,
    pub skipped: Vec<Name>,
    /// Repositories that this one knows.
    pub inside: Vec<Name>,
    /// Those that it doesn't.
    pub new: Vec<Name>,
    /// Files of a merge that is half done.
    pub unmerged: Vec<Name>,
}

/// `<tag> <mode> <id> <stage>\t<name>`; a small tag is `assume-unchanged`.
pub(crate) fn odd(g: &Git) -> Result<Odd> {
    let mut odd = Odd::default();
    for w in words(&g.bytes(&["ls-files", "-v", "-s", "-z"], b"")?) {
        let Some(tab) = w.iter().position(|b| *b == b'\t') else {
            continue;
        };
        let (tag, name) = (w[0], w[tab + 1..].to_vec());
        if w[..tab].last() != Some(&b'0') {
            odd.unmerged.push(name);
            continue;
        }
        if w[1..].starts_with(b" 160000 ") {
            odd.inside.push(name);
            continue;
        }
        if tag.is_ascii_lowercase() {
            odd.hidden.push(name.clone());
        }
        if tag.eq_ignore_ascii_case(&b's') && std::fs::symlink_metadata(g.path(&name)).is_ok() {
            odd.skipped.push(name);
        }
    }
    Ok(odd)
}

/// Unmark the files that git was told to ignore, in the copy of the index
/// that `g` works with. Never in the user's. True if there were any.
pub(crate) fn unhide(g: &Git, odd: &Odd) -> Result<bool> {
    let marks = [
        ("--no-assume-unchanged", &odd.hidden),
        ("--no-skip-worktree", &odd.skipped),
    ];
    for (how, names) in marks {
        if !names.is_empty() && g.index.is_some() {
            let mut input = names.join(&0);
            input.push(0);
            g.bytes(&["update-index", how, "-z", "--stdin"], &input)?;
        }
    }
    Ok(marks.iter().any(|(_, names)| !names.is_empty()))
}

/// Changes in the repository `dir`: a number for them, 0 when there are none.
/// `None` when it isn't one, or can't be read.
fn changes(dir: &Path, outer: &Path, deep: usize) -> Option<u64> {
    std::fs::symlink_metadata(dir.join(".git")).ok()?;
    let (g, prefix) = Git::open(dir).ok()?;
    if g.top == outer || !prefix.is_empty() {
        return None;
    }
    // Git would look into the repositories in there itself, with their
    // settings.
    let ask = [
        "status",
        "--porcelain=v2",
        "-z",
        "--no-renames",
        "--untracked-files=all",
        "--ignore-submodules=all",
    ];
    let said = g.bytes(&ask, b"").ok()?;
    let mut h = DefaultHasher::new();
    let mut any = !said.is_empty();
    said.hash(&mut h);
    if deep > 0 {
        let odd = odd(&g).ok()?;
        for name in &odd.inside {
            let n = changes(&g.path(name), &g.top, deep - 1);
            any |= n.is_some_and(|n| n != 0);
            n.hash(&mut h);
        }
    }
    Some(if any { h.finish().max(1) } else { 0 })
}

fn under<'a>(name: &'a [u8], prefix: &str) -> Option<&'a [u8]> {
    match prefix.as_bytes() {
        b"" => Some(name),
        p => name.strip_prefix(p)?.strip_prefix(b"/"),
    }
}

/// The repositories under `prefix`, with the number of their changes.
fn inside<'a>(g: &Git, prefix: &str, odd: &'a Odd) -> Vec<(&'a Name, Option<u64>)> {
    let all: Vec<&Name> = odd.inside.iter().collect();
    let all: Vec<&Name> = all
        .into_iter()
        .filter(|n| under(n, prefix).is_some())
        .collect();
    let mut out = Vec::with_capacity(all.len());
    // Each needs a few programs, and starting those takes a while on Windows.
    for some in all.chunks(8) {
        std::thread::scope(|s| {
            let look = |n: &'a Name| s.spawn(move || (n, changes(&g.path(n), &g.top, DEEP)));
            let asked: Vec<_> = some.iter().map(|n| look(n)).collect();
            out.extend(asked.into_iter().filter_map(|t| t.join().ok()));
        });
    }
    out
}

/// Another number when something here changed that `git status` doesn't say.
pub(crate) fn stamp(g: &Git, prefix: &str) -> Result<u64> {
    let odd = odd(g)?;
    let mut h = DefaultHasher::new();
    for n in odd.hidden.iter().chain(&odd.skipped) {
        n.hash(&mut h);
        if let Ok(m) = std::fs::symlink_metadata(g.path(n)) {
            (m.len(), m.modified().ok()).hash(&mut h);
        }
    }
    for (n, state) in inside(g, prefix, &odd) {
        (n, state).hash(&mut h);
    }
    Ok(h.finish())
}

/// What is to know besides the diff. `raw` is `git diff-tree --raw -z` with
/// full ids.
pub(crate) fn find(g: &Git, prefix: &str, odd: &Odd, raw: &[u8]) -> Result<Vec<Aside>> {
    let mut out = Vec::new();
    let mut say = |kind, name: &[u8]| {
        out.push(Aside {
            kind,
            path: String::from_utf8_lossy(name).into_owned(),
        });
    };
    for (name, state) in inside(g, prefix, odd) {
        // An empty folder is a submodule that was never fetched.
        let there = std::fs::symlink_metadata(g.path(name).join(".git")).is_ok();
        if state != Some(0) && there {
            say(Kind::Inside, under(name, prefix).unwrap_or(name));
        }
    }
    for name in &odd.new {
        if let Some(name) = under(name, prefix) {
            say(Kind::New, name.strip_suffix(b"/").unwrap_or(name));
        }
    }

    // `:<mode> <mode> <id> <id> <letter>`, a name, and a second one for R.
    let full = |name: &[u8]| match prefix {
        "" => name.to_vec(),
        p => [p.as_bytes(), b"/", name].concat(),
    };
    let hidden: HashSet<&Name> = odd.hidden.iter().chain(&odd.skipped).collect();
    let (mut gone, mut there) = (Vec::new(), HashSet::new());
    let mut all = words(raw);
    while let (Some(info), Some(name)) = (all.next(), all.next()) {
        let mut info = info.split(|b| *b == b' ').skip(2);
        let old = info.next().unwrap_or_default();
        let letter = info.nth(1).and_then(|l| l.first()).copied();
        let now = match letter {
            Some(b'R' | b'C') => all.next().unwrap_or_default(),
            _ => name,
        };
        if matches!(letter, Some(b'D' | b'R')) {
            gone.push((name, old));
        }
        if letter != Some(b'D') {
            there.insert(String::from_utf8_lossy(now).to_lowercase());
            if hidden.contains(&full(now)) {
                say(Kind::Hidden, now);
            }
        }
    }
    let on_disk = |name: &[u8]| std::fs::symlink_metadata(g.path(&full(name))).ok();
    let mut kept: Vec<(&[u8], &[u8], bool)> = Vec::new();
    for (name, old) in gone {
        // `A.txt` is still there on Windows when it is `a.txt` now.
        if there.contains(&String::from_utf8_lossy(name).to_lowercase()) {
            continue;
        }
        if let Some(m) = on_disk(name).filter(|m| !m.is_dir()) {
            kept.push((name, old, m.is_file() && !name.contains(&b'\n')));
        }
    }
    let ask: Vec<&[u8]> = kept.iter().filter(|k| k.2).map(|k| k.0).collect();
    let mut ids: HashMap<&[u8], String> = HashMap::new();
    if !ask.is_empty() {
        let mut input = Vec::new();
        for name in &ask {
            input.extend(full(name));
            input.push(b'\n');
        }
        // Only the numbers: nothing of the files is kept.
        if let Ok(said) = g.bytes(&["hash-object", "--stdin-paths"], &input) {
            let said = String::from_utf8_lossy(&said).into_owned();
            ids = ask
                .into_iter()
                .zip(said.lines().map(String::from))
                .collect();
        }
    }
    for (name, old, _) in kept {
        let same = ids.get(name).is_some_and(|id| id.as_bytes() == old);
        say(if same { Kind::Kept } else { Kind::KeptChanged }, name);
    }
    Ok(out)
}
