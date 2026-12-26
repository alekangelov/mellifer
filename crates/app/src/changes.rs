//! What a session's worktree holds and what changed in it, read with git for
//! the inspector's Files and Changes tabs.
//!
//! An agent can write in its worktree, so git is only started there after
//! `mellifer_worktree::check_linked`, with fsmonitor and hooks switched off
//! (`term::git_hardening_env`) and without external diff or textconv
//! programs. Nothing here writes to a repository.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command as Proc;

use mellifer_protocol::files::{FileRead, FolderLook};

use crate::model::{Change, FilesSrc, Tree};

/// Diff lines shown for one file.
const MAX_LINES: usize = 400;
/// Bytes read from an untracked file.
const MAX_BYTES: u64 = 256 * 1024;

/// (`'c'` context, `'m'` removed, `'p'` added, `'h'` hunk; line number; text).
pub type Line = (char, String, String);

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Proc::new("git");
    cmd.arg("-C").arg(dir).args(args);
    for (k, v) in crate::term::git_hardening_env() {
        cmd.env(k, v);
    }
    // Reading must not take the index lock from an agent that is committing,
    // and a file called ":x" is a file.
    cmd.env("GIT_OPTIONAL_LOCKS", "0");
    cmd.env("GIT_LITERAL_PATHSPECS", "1");
    let out = mellifer_sys::quiet(&mut cmd).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The bytes of a file on a branch.
pub fn branch_file(repo: &Path, branch: &str, path: &str) -> Option<Vec<u8>> {
    let mut cmd = Proc::new("git");
    cmd.arg("-C").arg(repo).args(["cat-file", "blob"]);
    cmd.arg(format!("refs/heads/{branch}:{path}"));
    for (k, v) in crate::term::git_hardening_env() {
        cmd.env(k, v);
    }
    let out = mellifer_sys::quiet(&mut cmd).output().ok()?;
    out.status.success().then_some(out.stdout)
}

/// Read the tree of `src`.
pub fn load(src: &FilesSrc) -> Tree {
    let mut tree = Tree {
        src: src.clone(),
        base: None,
        paths: Vec::new(),
        changed: Vec::new(),
        note: None,
    };
    let repo = match src {
        FilesSrc::Dir { repo, .. } | FilesSrc::Branch { repo, .. } => repo,
        // Read by `box_files::Follow`.
        FilesSrc::Box { .. } => return tree,
    };
    if !repo.is_dir() {
        tree.note = Some(format!("{} is not there.", repo.display()));
        return tree;
    }
    let (dir, listed, untracked) = match src {
        FilesSrc::Dir { repo, dir } => {
            if let Err(e) = mellifer_worktree::check_linked(repo, dir) {
                tree.note = Some(format!("Not reading this folder with git: {e}"));
                return tree;
            }
            let Some(listed) = git(dir, &["ls-files", "-z"]) else {
                tree.note = Some("git could not read this folder.".into());
                return tree;
            };
            tree.base = if dir == repo {
                git(dir, &["rev-parse", "--verify", "--quiet", "HEAD"])
            } else {
                git(repo, &["rev-parse", "--verify", "--quiet", "HEAD"])
                    .and_then(|h| git(dir, &["merge-base", h.trim(), "HEAD"]))
            };
            let untracked =
                git(dir, &["ls-files", "-o", "--exclude-standard", "-z"]).unwrap_or_default();
            (dir, listed, untracked)
        }
        FilesSrc::Branch { repo, branch } => {
            let r = format!("refs/heads/{branch}");
            let Some(listed) = git(repo, &["ls-tree", "-r", "-z", "--name-only", &r]) else {
                tree.note = Some("The files arrive here when the agent finishes this task.".into());
                return tree;
            };
            tree.base = git(repo, &["merge-base", "HEAD", &r]);
            (repo, listed, String::new())
        }
        FilesSrc::Box { .. } => return tree,
    };
    tree.base = tree.base.map(|b| b.trim().to_string());
    let mut changed: BTreeMap<String, Change> = BTreeMap::new();
    if let Some(base) = &tree.base {
        let diff = |what: &str| {
            let mut a = vec!["diff", "--no-ext-diff", "--no-textconv", "--no-renames"];
            a.extend(["-z", what, base.as_str()]);
            let r = branch_ref(src);
            if let Some(r) = &r {
                a.push(r);
            }
            a.push("--");
            git(dir, &a).unwrap_or_default()
        };
        changed = parse_changes(&diff("--name-status"), &diff("--numstat"));
    }
    let names = |list: &str| -> Vec<String> {
        let names = list.split('\0').filter(|p| !p.is_empty());
        names.map(str::to_string).collect()
    };
    fill(&mut tree, names(&listed), changed, names(&untracked));
    tree
}

fn fill(
    tree: &mut Tree,
    files: Vec<String>,
    mut changed: BTreeMap<String, Change>,
    untracked: Vec<String>,
) {
    for path in untracked {
        let ch = Change {
            path: path.clone(),
            mark: 'A',
            lines: None,
            untracked: true,
        };
        changed.insert(path, ch);
    }
    let mut all: BTreeSet<String> = files.into_iter().collect();
    all.extend(changed.keys().cloned());
    tree.paths = all.into_iter().collect();
    tree.changed = changed.into_values().collect();
}

/// What a box said about the folder `src`.
pub fn from_box(src: &FilesSrc, l: FolderLook) -> Tree {
    let mut tree = Tree {
        src: src.clone(),
        base: l.base,
        paths: Vec::new(),
        changed: Vec::new(),
        note: l.note,
    };
    let changed = parse_changes(&l.status, &l.counts);
    fill(&mut tree, l.files, changed, l.new);
    tree
}

fn branch_ref(src: &FilesSrc) -> Option<String> {
    match src {
        FilesSrc::Branch { branch, .. } => Some(format!("refs/heads/{branch}")),
        FilesSrc::Dir { .. } | FilesSrc::Box { .. } => None,
    }
}

/// Join `git diff -z --name-status` and `--numstat` (both without renames).
pub fn parse_changes(status: &str, numstat: &str) -> BTreeMap<String, Change> {
    let mut out = BTreeMap::new();
    let mut it = status.split('\0');
    while let (Some(code), Some(path)) = (it.next(), it.next()) {
        let mark = if code.starts_with('A') {
            'A'
        } else if code.starts_with('D') {
            'D'
        } else {
            'M'
        };
        out.insert(
            path.to_string(),
            Change {
                path: path.to_string(),
                mark,
                lines: None,
                untracked: false,
            },
        );
    }
    for row in numstat.split('\0') {
        let mut f = row.splitn(3, '\t');
        if let (Some(a), Some(d), Some(path)) = (f.next(), f.next(), f.next())
            && let (Ok(a), Ok(d)) = (a.parse(), d.parse())
            && let Some(c) = out.get_mut(path)
        {
            c.lines = Some((a, d));
        }
    }
    out
}

/// The diff of one changed file, or the text of a new one.
pub fn file_diff(tree: &Tree, ch: &Change) -> Vec<Line> {
    let one = |t: &str| vec![('c', String::new(), t.to_string())];
    let dir = match &tree.src {
        FilesSrc::Dir { repo, dir } => {
            // The agent may have changed its git pointers since the listing.
            if let Err(e) = mellifer_worktree::check_linked(repo, dir) {
                return one(&e.to_string());
            }
            dir
        }
        FilesSrc::Branch { repo, .. } => repo,
        FilesSrc::Box { project, .. } => return box_diff(*project, tree, ch),
    };
    if ch.untracked {
        return match read_text(&dir.join(&ch.path)) {
            Ok(t) => all_new(&t),
            Err(e) => one(&e),
        };
    }
    let Some(base) = &tree.base else {
        return one("Nothing to compare with yet.");
    };
    let mut a = vec!["diff", "--no-ext-diff", "--no-textconv", "--no-renames"];
    a.extend(["--no-color", base.as_str()]);
    let r = branch_ref(&tree.src);
    if let Some(r) = &r {
        a.push(r);
    }
    a.extend(["--", ch.path.as_str()]);
    or_none(parse_diff(&git(dir, &a).unwrap_or_default()))
}

/// The lines of a new file.
fn all_new(text: &str) -> Vec<Line> {
    let lines = text.lines().take(MAX_LINES).enumerate();
    lines
        .map(|(i, l)| ('p', (i + 1).to_string(), l.to_string()))
        .collect()
}

fn or_none(lines: Vec<Line>) -> Vec<Line> {
    if lines.is_empty() {
        let why = "No text changes to show (a binary file or a mode change).";
        return vec![('c', String::new(), why.into())];
    }
    lines
}

fn box_diff(project: mellifer_protocol::Id, tree: &Tree, ch: &Change) -> Vec<Line> {
    let one = |t: String| vec![('c', String::new(), t)];
    let r = if ch.untracked {
        crate::box_files::read(project, &ch.path, None, 0).map(|r| match r {
            FileRead::Text { text, .. } => all_new(&text),
            _ => one("It isn’t there any more.".into()),
        })
    } else if tree.base.is_none() {
        Err("Nothing to compare with yet.".into())
    } else {
        crate::box_files::diff(project, &ch.path).map(|d| or_none(parse_diff(&d)))
    };
    r.unwrap_or_else(one)
}

fn read_text(p: &Path) -> Result<String, String> {
    use std::io::Read;
    let meta = std::fs::symlink_metadata(p).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("Not a plain file.".into());
    }
    let mut buf = Vec::new();
    std::fs::File::open(p)
        .and_then(|f| f.take(MAX_BYTES).read_to_end(&mut buf))
        .map_err(|e| e.to_string())?;
    if buf.contains(&0) {
        return Err("A binary file.".into());
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Lines of a unified diff of one file, with their line numbers.
pub fn parse_diff(diff: &str) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    let (mut old, mut new, mut hunk) = (0u32, 0u32, false);
    for l in diff.lines() {
        if out.len() >= MAX_LINES {
            break;
        }
        if let Some(h) = l.strip_prefix("@@ -") {
            let start = |s: &str| s.split([',', ' ']).next().and_then(|n| n.parse().ok());
            old = start(h).unwrap_or(0);
            new = h
                .split_once('+')
                .and_then(|(_, s)| start(s))
                .unwrap_or_default();
            if hunk {
                out.push(('h', String::new(), "⋯".into()));
            }
            hunk = true;
            continue;
        }
        if !hunk {
            continue;
        }
        match l.split_at_checked(1) {
            Some(("+", t)) => {
                out.push(('p', new.to_string(), t.to_string()));
                new += 1;
            }
            Some(("-", t)) => {
                out.push(('m', old.to_string(), t.to_string()));
                old += 1;
            }
            Some((" ", t)) => {
                out.push(('c', new.to_string(), t.to_string()));
                old += 1;
                new += 1;
            }
            _ => {}
        }
    }
    out
}

/// Is `path` on another machine, and not where `base` is too? On Windows only
/// looking at such a name sends the user's sign-in there, so a name from an
/// agent or a program must pass this first.
pub fn elsewhere(path: &Path, base: &Path) -> bool {
    use std::path::{Component, Prefix};
    let prefix = |p: &Path| match p.components().next() {
        Some(Component::Prefix(x)) => Some(x.as_os_str().to_ascii_lowercase()),
        _ => None,
    };
    let away = matches!(path.components().next(), Some(Component::Prefix(x))
        if !matches!(x.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)));
    // Spellings `Prefix` doesn't know: another one of `\\?\`, and a name
    // without a share.
    let text = path.to_string_lossy().replace('\\', "/");
    let raw = cfg!(windows)
        && (text.starts_with("/??/") || (text.starts_with("//") && prefix(path).is_none()));
    raw || (away && prefix(path) != prefix(base))
}

/// `picked` relative to `root` with `/` between folders, or `None` when it is
/// outside it.
pub fn relative(root: &Path, picked: &Path) -> Option<String> {
    let rel = |a: &Path, b: &Path| b.strip_prefix(a).ok().map(PathBuf::from);
    let r = rel(root, picked).or_else(|| {
        if elsewhere(picked, root) {
            return None;
        }
        rel(
            &mellifer_sys::canonicalize(root).ok()?,
            &mellifer_sys::canonicalize(picked).ok()?,
        )
    })?;
    let parts: Vec<String> = r
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_join_status_and_counts() {
        let c = parse_changes(
            "M\0src/a.rs\0A\0img.png\0D\0old name.txt\0",
            "3\t1\tsrc/a.rs\0-\t-\timg.png\x000\t9\told name.txt\0",
        );
        assert_eq!(c.len(), 3);
        assert_eq!(c["src/a.rs"].lines, Some((3, 1)));
        assert_eq!((c["img.png"].mark, c["img.png"].lines), ('A', None));
        assert_eq!(c["old name.txt"].mark, 'D');
        assert!(parse_changes("", "").is_empty());
    }

    #[test]
    fn a_box_says_what_changed() {
        let src = FilesSrc::Box {
            project: 1,
            name: "dev".into(),
            dir: "/home/a/x".into(),
        };
        let l = FolderLook {
            base: Some("abc".into()),
            files: vec!["b.rs".into(), "a.rs".into()],
            status: "M\0a.rs\0D\0gone.rs\0".into(),
            counts: "3\t1\ta.rs\x000\t9\tgone.rs\0".into(),
            new: vec!["new file.md".into()],
            ..Default::default()
        };
        let t = from_box(&src, l);
        assert_eq!(t.paths, ["a.rs", "b.rs", "gone.rs", "new file.md"]);
        let c: Vec<_> = t.changed.iter().map(|c| (c.mark, c.untracked)).collect();
        assert_eq!(c, [('M', false), ('D', false), ('A', true)]);
        assert_eq!(t.changed[0].lines, Some((3, 1)));
    }

    #[test]
    fn diff_lines_get_numbers() {
        let d = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -3,3 +3,3 @@ fn\n one\n-two\n+TWO\n three\n@@ -20 +20 @@\n-a\n+b\n\\ No newline at end of file\n";
        let l = parse_diff(d);
        let s: Vec<_> = l
            .iter()
            .map(|(k, n, t)| (*k, n.as_str(), t.as_str()))
            .collect();
        assert_eq!(
            s,
            vec![
                ('c', "3", "one"),
                ('m', "4", "two"),
                ('p', "4", "TWO"),
                ('c', "5", "three"),
                ('h', "", "⋯"),
                ('m', "20", "a"),
                ('p', "20", "b"),
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn names_on_other_machines_are_not_looked_at() {
        let here = Path::new("C:/work");
        for p in [
            "//evil/share/a",
            "\\\\evil\\share\\a",
            "//evil",
            "//?/UNC/evil/share/a",
            "\\\\.\\pipe\\x",
            "/??/UNC/evil/share",
        ] {
            assert!(elsewhere(Path::new(p), here), "{p}");
        }
        for p in ["C:/work/a", "D:/a", "a/b", "/a", r"\\?\C:\a"] {
            assert!(!elsewhere(Path::new(p), here), "{p}");
        }
        // The project itself is on a share.
        let share = Path::new("//nas/code/app");
        assert!(!elsewhere(Path::new("//NAS/code/app/a.rs"), share));
        assert!(elsewhere(Path::new("//evil/code/a.rs"), share));
    }

    #[test]
    fn paths_relative_to_the_repo() {
        let root = Path::new("/r/app");
        assert_eq!(
            relative(root, Path::new("/r/app/src/a.rs")).as_deref(),
            Some("src/a.rs")
        );
        assert_eq!(relative(root, Path::new("/r/other/a.rs")), None);
        assert_eq!(relative(root, root), None);
    }

    /// A real repository: this one's git reads a throwaway folder.
    #[test]
    fn reads_a_repository() {
        let dir = std::env::temp_dir().join(format!("mellifer-changes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            let mut c = Proc::new("git");
            c.arg("-C").arg(&dir).args(args);
            assert!(
                mellifer_sys::quiet(&mut c)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        run(&["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        run(&["add", "a.txt"]);
        run(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "x",
        ]);
        std::fs::write(dir.join("a.txt"), "one\nTWO\n").unwrap();
        std::fs::write(dir.join("new.txt"), "hello\n").unwrap();
        let t = load(&FilesSrc::Dir {
            repo: dir.clone(),
            dir: dir.clone(),
        });
        assert_eq!(t.note, None);
        assert_eq!(t.paths, vec!["a.txt", "new.txt"]);
        assert_eq!(t.changed.len(), 2);
        assert_eq!(t.changed[0].lines, Some((1, 1)));
        assert!(t.changed[1].untracked);
        let d = file_diff(&t, &t.changed[0]);
        assert!(d.contains(&('p', "2".into(), "TWO".into())));
        assert_eq!(
            file_diff(&t, &t.changed[1]),
            vec![('p', "1".into(), "hello".into())]
        );
        let gone = load(&FilesSrc::Branch {
            repo: dir.clone(),
            branch: "nope".into(),
        });
        assert!(gone.note.is_some() && gone.paths.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
