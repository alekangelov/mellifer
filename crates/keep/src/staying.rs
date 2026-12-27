//! What a move leaves behind without git saying a word: edits in files that
//! git was told not to look at, and repositories inside this one.

use std::collections::HashSet;
use std::path::Path;

use crate::aside::{self, Odd};
use crate::carry::{Git, Temp, words};

type Result<T> = std::result::Result<T, String>;
type Name = Vec<u8>;

/// Some of `all`, for a sentence.
pub(crate) fn few(all: &[String]) -> String {
    let (some, more) = all.split_at(all.len().min(5));
    let mut t = some.join(", ");
    if !more.is_empty() {
        t.push_str(&format!(" and {} more", more.len()));
    }
    t
}

/// What stays in `dir` when its work moves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stays {
    /// Edited, but git was told to ignore that.
    pub hidden: Vec<String>,
    /// Repositories inside this one.
    pub inside: Vec<String>,
}

impl Stays {
    pub fn text(&self) -> String {
        let one = |s: &String| s.replace(['\n', '\r'], " ");
        let hidden = self.hidden.iter().map(|n| format!("h{}\n", one(n)));
        let inside = self.inside.iter().map(|n| format!("i{}\n", one(n)));
        hidden.chain(inside).collect()
    }

    pub fn parse(text: &str) -> Stays {
        let of = |k: char| {
            let all = text.lines().filter_map(|l| l.strip_prefix(k));
            all.map(String::from).collect()
        };
        Stays {
            hidden: of('h'),
            inside: of('i'),
        }
    }

    /// For the user. `None`: nothing does.
    pub fn sentence(&self) -> Option<String> {
        let mut all = Vec::new();
        if !self.hidden.is_empty() {
            all.push(format!(
                "the edits in {} (git was told to ignore them)",
                few(&self.hidden)
            ));
        }
        if !self.inside.is_empty() {
            let what = match self.inside.len() {
                1 => "the repository",
                _ => "the repositories",
            };
            all.push(format!("{what} inside this one: {}", few(&self.inside)));
        }
        (!all.is_empty()).then(|| all.join("; and "))
    }
}

/// Files with the mark `assume-unchanged` or `skip-worktree` that differ from
/// what git has of them.
pub(crate) fn edited(g: &Git, odd: &Odd) -> Result<HashSet<Name>> {
    let marked: HashSet<&Name> = odd.hidden.iter().chain(&odd.skipped).collect();
    if marked.is_empty() {
        return Ok(HashSet::new());
    }
    let index = Temp::index(&g.dir()?, "marks")?;
    let mut g = g.clone();
    g.index = Some(index.0.clone());
    aside::unhide(&g, odd)?;
    let _ = g.run(&["update-index", "-q", "--refresh"]);
    let all = g.bytes(&["ls-files", "-z", "-m", "-d"], b"")?;
    let all = words(&all).map(<[u8]>::to_vec);
    Ok(all.filter(|n| marked.contains(n)).collect())
}

/// What a move of `dir` would leave behind.
pub fn stays(dir: &Path) -> Result<Stays> {
    let (g, _) = Git::open(dir)?;
    let odd = aside::odd(&g)?;
    let show = |n: &[u8]| {
        let n = n.strip_suffix(b"/").unwrap_or(n);
        String::from_utf8_lossy(n).into_owned()
    };
    let mut hidden: Vec<String> = edited(&g, &odd)?.iter().map(|n| show(n)).collect();
    let new = g.bytes(&["ls-files", "-z", "-o", "--exclude-standard"], b"")?;
    // A submodule that was never fetched is an empty folder.
    let there = |n: &&Name| std::fs::symlink_metadata(g.path(n).join(".git")).is_ok();
    let mut inside: Vec<String> = odd.inside.iter().filter(there).map(|n| show(n)).collect();
    inside.extend(words(&new).filter(|n| n.ends_with(b"/")).map(show));
    hidden.sort();
    inside.sort();
    Ok(Stays { hidden, inside })
}

/// The marks in the index, to put them back after git made a new one.
pub(crate) struct Marks {
    assume: Vec<Name>,
    skip: Vec<Name>,
}

pub(crate) fn marks(g: &Git) -> Result<Marks> {
    let (mut assume, mut skip) = (Vec::new(), Vec::new());
    for w in words(&g.bytes(&["ls-files", "-v", "-z"], b"")?) {
        let (Some(tag), Some(name)) = (w.first(), w.get(2..)) else {
            continue;
        };
        if tag.is_ascii_lowercase() {
            assume.push(name.to_vec());
        }
        if tag.eq_ignore_ascii_case(&b's') {
            skip.push(name.to_vec());
        }
    }
    Ok(Marks { assume, skip })
}

impl Marks {
    pub(crate) fn has(&self, name: &[u8]) -> bool {
        self.assume.iter().chain(&self.skip).any(|n| n == name)
    }

    /// `skip-worktree` means a file that isn't there: one that is by now gets
    /// it back only if it was `edited`.
    pub(crate) fn put_back(&self, g: &Git, edited: &HashSet<Name>) -> Result<()> {
        if self.assume.is_empty() && self.skip.is_empty() {
            return Ok(());
        }
        let known = g.bytes(&["ls-files", "-z"], b"")?;
        let known: HashSet<&[u8]> = words(&known).collect();
        let there = |n: &Name| std::fs::symlink_metadata(g.path(n)).is_ok();
        let skip = |n: &&Name| edited.contains(*n) || !there(n);
        for (how, names) in [
            ("--assume-unchanged", self.assume.iter().collect::<Vec<_>>()),
            ("--skip-worktree", self.skip.iter().filter(skip).collect()),
        ] {
            let mut input = Vec::new();
            for n in names.iter().filter(|n| known.contains(n.as_slice())) {
                input.extend_from_slice(n);
                input.push(0);
            }
            if !input.is_empty() {
                g.bytes(&["update-index", how, "-z", "--stdin"], &input)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snap::tests::git;
    use std::fs::{create_dir_all, write};

    #[test]
    fn what_would_stay_behind_is_named() {
        let t = tempfile::tempdir().unwrap();
        let init = |d: &Path| {
            create_dir_all(d).unwrap();
            git(d, &["init", "-q", "-b", "main"]);
            for f in ["a.txt", "b.txt", "same.txt"] {
                write(d.join(f), "x\n").unwrap();
            }
            git(d, &["add", "."]);
            let who = ["-c", "user.name=A", "-c", "user.email=a@b.c"];
            git(d, &[&who[..], &["commit", "-qm", "one"]].concat());
        };
        let d = t.path().join("p");
        init(&d);
        assert_eq!(stays(&d).unwrap().sentence(), None);
        git(
            &d,
            &["update-index", "--assume-unchanged", "a.txt", "same.txt"],
        );
        git(&d, &["update-index", "--skip-worktree", "b.txt"]);
        assert_eq!(stays(&d).unwrap().sentence(), None, "nothing is edited");
        write(d.join("a.txt"), "mine\n").unwrap();
        write(d.join("b.txt"), "mine too\n").unwrap();
        init(&d.join("lib/inner"));
        let s = stays(&d).unwrap();
        assert_eq!(s.hidden, ["a.txt", "b.txt"]);
        assert_eq!(s.inside, ["lib/inner"]);
        assert_eq!(Stays::parse(&s.text()), s);
        assert_eq!(
            s.sentence().unwrap(),
            "the edits in a.txt, b.txt (git was told to ignore them); and the repository inside \
             this one: lib/inner"
        );
    }
}
