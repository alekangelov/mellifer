//! What changed in a folder since some moment, for a review: git's diff
//! between two trees. The same code runs here and on a box.
//!
//! The new side is a tree too ([`crate::snap::now`]), so it can't change while
//! it is being read, and whoever acts on the review can name what it was.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::aside::{self, Aside};
use crate::carry::Git;
use crate::{commit, snap};

type Result<T> = std::result::Result<T, String>;

/// Bytes of a diff. Past this it is cut, and says so.
pub const MAX_DIFF: usize = 24 << 20;
/// Bytes of one file.
pub const MAX_TEXT: usize = 8 << 20;

/// Where an agent keeps its sign-in. Nobody reads that, git's copy neither.
pub(crate) const LOGINS: [&str; 2] = [
    ":(exclude,glob,icase)**/.claude/.credentials.json",
    ":(exclude,glob,icase)**/.codex/auth.json",
];

/// The two sides of a review.
#[derive(Debug, Clone, Copy)]
pub struct Sides<'a> {
    /// A tree; empty: the last commit.
    pub old: &'a str,
    /// A tree; empty: the folder as it is.
    pub new: &'a str,
    pub ignore_space: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Look {
    pub old: String,
    pub new: String,
    /// When the last commit was made, 0 when there is none.
    pub committed: i64,
    /// What `git diff-tree --raw -p` says.
    pub diff: Vec<u8>,
    /// All of it is there.
    pub whole: bool,
    /// What the diff can't say.
    pub aside: Vec<Aside>,
    /// Another one when anything of this is different. Only the side that made
    /// it can compare it.
    pub key: String,
}

/// What changed in `dir`. `None` when it still is `known`, a [`Look::key`],
/// after `wait`, or when `stop` says so.
pub fn look(
    dir: &Path,
    shelf: &Path,
    s: Sides,
    known: &str,
    wait: Duration,
    stop: &dyn Fn() -> bool,
) -> Result<Option<Look>> {
    let until = Instant::now() + wait;
    let mut seen = None;
    loop {
        let began = Instant::now();
        // What an undo that was cut off left behind is no change.
        crate::undo::mend(dir, shelf);
        let (mut g, prefix) = snap::open(dir, shelf)?;
        // Before the snapshot: what changes during it is seen the next time.
        let now = match wait.is_zero() {
            true => None,
            false => Some(stamp(&g, &prefix)?),
        };
        if now.is_none() || seen != now {
            seen = now;
            // Side by side where it can be: starting a program takes a while
            // on Windows.
            let beside = g.clone();
            let head = ["log", "-1", "--no-show-signature", "--format=%ct %T"];
            let (made, last) = std::thread::scope(|t| {
                // The time and the tree of the last commit; none before the
                // first.
                let last = t.spawn(|| beside.run(&head).unwrap_or_default());
                let made = match s.new {
                    "" => snap::tree_and(&mut g, &prefix).map(|(tree, odd)| (tree, Some(odd))),
                    t => tree(&mut g, t).map(|t| (t, None)),
                };
                (made, last.join().unwrap_or_default())
            });
            let (new, odd) = made?;
            let (at, last) = last.split_once(' ').unwrap_or_default();
            let old = match s.old {
                "" if last.is_empty() => commit::base(&g)?,
                "" => last.to_string(),
                t => tree(&mut g, t)?,
            };
            let whole = || diff(&g, &prefix, &old, &new, s.ignore_space);
            let (aside, early) = std::thread::scope(|t| {
                // Other trees: the diff is needed for sure.
                let news = !known.starts_with(&format!("{old}:{new}:"));
                let early = news.then(|| t.spawn(whole));
                let aside = match &odd {
                    Some(odd) => ask(&g, &prefix, &old, &new, &["--raw", "-z"], MAX_DIFF)
                        .and_then(|raw| aside::find(&g, &prefix, odd, &raw.0)),
                    None => Ok(Vec::new()),
                };
                (aside, early.map(|t| t.join()))
            });
            let mut aside = aside?;
            aside.extend(aside::cut_off(shelf, &g));
            let mut h = DefaultHasher::new();
            aside.hash(&mut h);
            let key = format!("{old}:{new}:{:x}", h.finish());
            if key != known {
                let (diff, whole) = match early {
                    Some(Ok(d)) => d?,
                    _ => whole()?,
                };
                return Ok(Some(Look {
                    committed: at.parse().unwrap_or(0),
                    old,
                    new,
                    diff,
                    whole,
                    aside,
                    key,
                }));
            }
        }
        // A large folder is looked at less often.
        let next = Instant::now() + Duration::from_secs(1).max(began.elapsed() * 10);
        if next >= until {
            return Ok(None);
        }
        while Instant::now() < next {
            if stop() {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// The id of a tree somebody named. Anything else could be an option.
pub(crate) fn tree(g: &mut Git, id: &str) -> Result<String> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("that is no name of a tree".into());
    }
    if !snap::find(g, id) {
        return Err("What this is compared with isn't there any more.".into());
    }
    g.id(&format!("{id}^{{tree}}"))
        .ok_or_else(|| "git could not read this folder".into())
}

/// Another number when a file may have changed. One call of git, where
/// [`snap::now`] needs many.
fn stamp(g: &Git, prefix: &str) -> Result<u64> {
    let mut args = vec![
        "--literal-pathspecs",
        "status",
        "--porcelain=v2",
        "--branch",
        "-z",
        "--no-renames",
        "--untracked-files=all",
        "--ignore-submodules=dirty",
        "--",
    ];
    if !prefix.is_empty() {
        args.push(prefix);
    }
    let out = g.bytes(&args, b"")?;
    let mut h = DefaultHasher::new();
    out.hash(&mut h);
    aside::stamp(g, prefix)?.hash(&mut h);
    for line in out.split(|b| *b == 0) {
        // The name comes after so many words.
        let skip = match line.first() {
            Some(b'1') => 8,
            Some(b'u') => 10,
            Some(b'?') => 1,
            _ => continue,
        };
        let Some(name) = line.splitn(skip + 1, |b| *b == b' ').nth(skip) else {
            continue;
        };
        if let Ok(m) = std::fs::symlink_metadata(g.path(name)) {
            (m.len(), m.modified().ok()).hash(&mut h);
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                (m.ino(), m.ctime(), m.ctime_nsec()).hash(&mut h);
            }
        }
    }
    Ok(h.finish())
}

/// The changes under `prefix`, and whether all of them are there.
fn diff(
    g: &Git,
    prefix: &str,
    old: &str,
    new: &str,
    ignore_space: bool,
) -> Result<(Vec<u8>, bool)> {
    let ask = |how: &[&str], max: usize| ask(g, prefix, old, new, how, max);
    if !ignore_space {
        return ask(&["--raw", "-p", "-U3"], MAX_DIFF);
    }
    // A newer git doesn't name files where only spaces changed with `-w`. They
    // are to be named, so that is asked without it.
    let (mut all, whole) = ask(&["--raw"], MAX_DIFF)?;
    if !whole {
        return Ok((all, false));
    }
    let (diff, whole) = ask(&["-p", "-U3", "-w"], MAX_DIFF - all.len())?;
    all.push(b'\n');
    all.extend(diff);
    Ok((all, whole))
}

fn ask(
    g: &Git,
    prefix: &str,
    old: &str,
    new: &str,
    how: &[&str],
    max: usize,
) -> Result<(Vec<u8>, bool)> {
    let relative = format!("--relative={prefix}");
    let mut args = COMPARE.to_vec();
    args.extend(how);
    if !prefix.is_empty() {
        args.push(&relative);
    }
    args.extend([old, new, "--"]);
    args.extend(LOGINS);
    read(g, &args, max)
}

const COMPARE: [&str; 16] = [
    "-c",
    "core.quotePath=false",
    "-c",
    // Larger files are not read as text.
    "core.bigFileThreshold=8m",
    "diff-tree",
    "-r",
    "-M",
    "-l400",
    "--inter-hunk-context=0",
    "--diff-algorithm=histogram",
    "--submodule=short",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
];

/// What git prints, up to `max` bytes, and whether that is all.
pub(crate) fn read(g: &Git, args: &[&str], max: usize) -> Result<(Vec<u8>, bool)> {
    read_asked(g, args, b"", max)
}

/// The same, with something for git to read.
pub(crate) fn read_asked(
    g: &Git,
    args: &[&str],
    input: &[u8],
    max: usize,
) -> Result<(Vec<u8>, bool)> {
    let mut c = g.cmd(args);
    c.stdin(match input {
        [] => Stdio::null(),
        _ => Stdio::piped(),
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut c = c.spawn().map_err(|e| format!("could not run git: {e}"))?;
    if let Some(mut i) = c.stdin.take() {
        let input = input.to_vec();
        std::thread::spawn(move || {
            let _ = i.write_all(&input);
        });
    }
    let (Some(out), Some(mut err)) = (c.stdout.take(), c.stderr.take()) else {
        return Err("could not run git".into());
    };
    let said = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = err.read_to_end(&mut s);
        s
    });
    let mut all = Vec::new();
    let got = out.take(max as u64 + 1).read_to_end(&mut all);
    let whole = all.len() <= max;
    if !whole {
        all.truncate(max);
        let _ = c.kill();
    }
    let end = c.wait().map_err(|e| e.to_string())?;
    let said = said.join().unwrap_or_default();
    got.map_err(|e| e.to_string())?;
    if whole && !end.success() {
        let why = String::from_utf8_lossy(&said).trim().to_string();
        return Err(format!("git could not compare the changes: {why}"));
    }
    Ok((all, whole))
}

/// The file `path` of `dir` as `new` of a [`Look`] has it. `None` when it has
/// none, or one that is too large.
pub fn text(dir: &Path, shelf: &Path, new: &str, path: &str) -> Result<Option<Vec<u8>>> {
    let (mut g, prefix) = snap::open(dir, shelf)?;
    let new = tree(&mut g, new)?;
    if crate::files::is_login(Path::new(path)) {
        return Ok(None);
    }
    let name = match &prefix[..] {
        "" => format!("{new}:{path}"),
        p => format!("{new}:{p}/{path}"),
    };
    Ok(read(&g, &["cat-file", "blob", &name], MAX_TEXT)
        .ok()
        .filter(|(_, whole)| *whole)
        .map(|(b, _)| b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aside::Kind;
    use crate::snap::tests::{git, repo, shelf};
    use std::fs::write;

    const FOLDER: Sides = Sides {
        old: "",
        new: "",
        ignore_space: false,
    };

    fn now(dir: &Path, s: Sides) -> (Look, String) {
        let l = look(dir, &shelf(dir), s, "", Duration::ZERO, &|| false);
        let l = l.unwrap().unwrap();
        let diff = String::from_utf8_lossy(&l.diff).into_owned();
        (l, diff)
    }

    #[test]
    fn everything_that_changed_new_files_too() {
        let (_t, dir) = repo();
        write(dir.join("a.txt"), "one\nTWO\nthree\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        write(dir.join("new ü.txt"), "new\n").unwrap();
        std::fs::rename(dir.join("b.txt"), dir.join("moved.txt")).unwrap();
        write(dir.join(".env"), "X=1\n").unwrap();
        let (l, diff) = now(&dir, FOLDER);
        assert!(l.whole && l.committed > 0);
        assert!(diff.contains("-two\n+TWO\n"), "{diff}");
        assert!(diff.contains("+++ b/new ü.txt"), "{diff}");
        assert!(diff.contains("\tb.txt\tmoved.txt"), "{diff}");
        assert!(!diff.contains(".env"), "{diff}");
        // The same again is no news.
        let known = l.key;
        let again = look(&dir, &shelf(&dir), FOLDER, &known, Duration::ZERO, &|| {
            false
        });
        assert_eq!(again, Ok(None));
        let text = text(&dir, &shelf(&dir), &l.new, "a.txt").unwrap().unwrap();
        assert_eq!(text, b"one\nTWO\nthree\n");
        assert_eq!(super::text(&dir, &shelf(&dir), &l.new, "nope"), Ok(None));
        // An older tree on the other side.
        let first = l.new;
        write(dir.join("a.txt"), "one\nTWO\nTHREE\n").unwrap();
        let since = Sides {
            old: &first,
            ..FOLDER
        };
        let (_, diff) = now(&dir, since);
        assert!(diff.contains("-three\n+THREE"), "{diff}");
        assert!(!diff.contains("new ü"), "{diff}");
        let bad = Sides {
            old: "--output=x",
            ..FOLDER
        };
        assert!(look(&dir, &shelf(&dir), bad, "", Duration::ZERO, &|| false).is_err());
    }

    #[test]
    fn only_the_folder_of_the_project() {
        let (_t, dir) = repo();
        std::fs::create_dir(dir.join("web")).unwrap();
        write(dir.join("web/w.txt"), "w\n").unwrap();
        write(dir.join("a.txt"), "changed\n").unwrap();
        let (l, diff) = now(&dir.join("web"), FOLDER);
        assert!(
            diff.contains("+++ b/w.txt") && !diff.contains("a.txt"),
            "{diff}"
        );
        let t = text(&dir.join("web"), &shelf(&dir), &l.new, "w.txt").unwrap();
        assert_eq!(t.as_deref(), Some(&b"w\n"[..]));
    }

    #[test]
    fn it_waits_for_a_change_and_can_be_stopped() {
        let (_t, dir) = repo();
        let (l, _) = now(&dir, FOLDER);
        let known = l.key;
        let d = dir.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            write(d.join("a.txt"), "later\n").unwrap();
        });
        let l = look(
            &dir,
            &shelf(&dir),
            FOLDER,
            &known,
            Duration::from_secs(30),
            &|| false,
        );
        assert!(String::from_utf8_lossy(&l.unwrap().unwrap().diff).contains("+later"));
        t.join().unwrap();
        let (l, _) = now(&dir, FOLDER);
        let known = l.key;
        let began = Instant::now();
        let l = look(
            &dir,
            &shelf(&dir),
            FOLDER,
            &known,
            Duration::from_secs(30),
            &|| true,
        );
        assert_eq!(l, Ok(None));
        assert!(began.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn spaces_can_be_ignored() {
        let (_t, dir) = repo();
        write(dir.join("a.txt"), "  one\ntwo\nthree\n").unwrap();
        let s = Sides {
            ignore_space: true,
            ..FOLDER
        };
        let (_, diff) = now(&dir, s);
        assert!(diff.contains("\ta.txt") && !diff.contains("@@"), "{diff}");
    }

    #[test]
    fn no_command_that_the_folder_names_is_run() {
        let (_t, dir) = repo();
        let mark = dir.parent().unwrap().join("ran");
        let cmd = format!("echo x >> '{}'; cat", mark.display()).replace('\\', "/");
        for key in [
            "core.fsmonitor",
            "diff.external",
            "diff.evil.command",
            "diff.evil.textconv",
            "filter.evil.clean",
            "filter.evil.process",
        ] {
            git(&dir, &["config", key, &cmd]);
        }
        write(
            dir.join(".git/hooks/post-index-change"),
            format!("#!/bin/sh\n{cmd}\n"),
        )
        .unwrap();
        write(dir.join(".git/info/attributes"), "*.txt diff=evil\n").unwrap();
        write(dir.join("a.txt"), "changed\n").unwrap();
        write(dir.join("c.txt"), "new\n").unwrap();
        let (l, diff) = now(&dir, FOLDER);
        assert!(diff.contains("+changed") && diff.contains("+new"), "{diff}");
        text(&dir, &shelf(&dir), &l.new, "a.txt").unwrap();
        assert!(!mark.exists());
        // The settings do work without the care.
        let mut c = std::process::Command::new("git");
        let _ = mellifer_sys::quiet(c.args(["diff"]).current_dir(&dir)).output();
        assert!(mark.exists());
    }

    #[test]
    fn a_sign_in_never_shows() {
        let (_t, dir) = repo();
        for p in [".claude/.credentials.json", "sub/.codex/auth.json"] {
            let p = dir.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            write(p, "very secret\n").unwrap();
        }
        let (l, diff) = now(&dir, FOLDER);
        assert!(!diff.contains("very secret"), "{diff}");
        assert_eq!(
            text(&dir, &shelf(&dir), &l.new, ".claude/.credentials.json"),
            Ok(None)
        );
    }

    fn asides(l: &Look) -> Vec<(Kind, &str)> {
        l.aside.iter().map(|a| (a.kind, &a.path[..])).collect()
    }

    #[test]
    fn files_that_git_was_told_to_ignore_are_shown() {
        let (_t, dir) = repo();
        git(&dir, &["update-index", "--assume-unchanged", "a.txt"]);
        git(&dir, &["update-index", "--skip-worktree", "b.txt"]);
        // Not a change yet.
        let (l, _) = now(&dir, FOLDER);
        assert_eq!((l.diff.len(), l.aside.len()), (0, 0));
        let d = dir.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            write(d.join("a.txt"), "one\nhidden\nthree\n").unwrap();
        });
        let l = look(
            &dir,
            &shelf(&dir),
            FOLDER,
            &l.key,
            Duration::from_secs(30),
            &|| false,
        );
        t.join().unwrap();
        assert_eq!(asides(&l.unwrap().unwrap()), [(Kind::Hidden, "a.txt")]);
        write(dir.join("b.txt"), "hidden too\n").unwrap();
        let (l, diff) = now(&dir, FOLDER);
        assert!(
            diff.contains("+hidden\n") && diff.contains("+hidden too"),
            "{diff}"
        );
        let both = [(Kind::Hidden, "a.txt"), (Kind::Hidden, "b.txt")];
        assert_eq!(asides(&l), both);
        // The user's marks stay.
        let marks = git(&dir, &["ls-files", "-v", "a.txt", "b.txt"]);
        assert_eq!(marks, "h a.txt\nS b.txt");
        // A sparse checkout is no deletion.
        std::fs::remove_file(dir.join("b.txt")).unwrap();
        let (_, diff) = now(&dir, FOLDER);
        assert!(!diff.contains("b.txt"), "{diff}");
    }

    #[test]
    fn changes_in_repositories_inside_are_named() {
        let (_t, dir) = repo();
        let (_u, other) = repo();
        let from = other.to_string_lossy().replace('\\', "/");
        let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
        git(&dir, &[&add[..], &[&from, "lib/sub"]].concat());
        git(&dir, &["commit", "-qm", "sub"]);
        let (l, _) = now(&dir, FOLDER);
        assert_eq!(asides(&l), []);
        let sub = dir.join("lib/sub");
        let d = sub.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            write(d.join("a.txt"), "edited\n").unwrap();
        });
        let l = look(
            &dir,
            &shelf(&dir),
            FOLDER,
            &l.key,
            Duration::from_secs(30),
            &|| false,
        );
        t.join().unwrap();
        assert_eq!(asides(&l.unwrap().unwrap()), [(Kind::Inside, "lib/sub")]);
        let (l, _) = now(&dir.join("lib"), FOLDER);
        assert_eq!(asides(&l), [(Kind::Inside, "sub")]);
        assert_eq!(aside::unpack(&aside::pack(&l.aside)), l.aside);

        git(&sub, &["checkout", "-q", "a.txt"]);
        let new = dir.join("vendor/new");
        std::fs::create_dir_all(&new).unwrap();
        git(&new, &["init", "-q"]);
        write(new.join("x"), "x\n").unwrap();
        let (l, _) = now(&dir, FOLDER);
        assert_eq!(asides(&l), [(Kind::New, "vendor/new")]);
    }

    #[test]
    fn no_command_of_a_repository_inside_is_run() {
        let (_t, dir) = repo();
        let sub = dir.join("sub");
        std::fs::create_dir(&sub).unwrap();
        git(&sub, &["init", "-q"]);
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        git(
            &sub,
            &[&who[..], &["commit", "-q", "--allow-empty", "-m", "x"]].concat(),
        );
        git(&dir, &["-c", "advice.addEmbeddedRepo=false", "add", "sub"]);
        git(&dir, &["commit", "-qm", "sub"]);
        let mark = dir.parent().unwrap().join("ran");
        let cmd = format!("echo x >> '{}'; cat", mark.display()).replace('\\', "/");
        write(sub.join("a.txt"), "x\n").unwrap();
        git(&sub, &["add", "a.txt"]);
        write(sub.join("a.txt"), "y\n").unwrap();
        write(sub.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
        for key in ["core.fsmonitor", "filter.evil.clean", "filter.evil.process"] {
            git(&sub, &["config", key, &cmd]);
        }
        let (l, _) = now(&dir, FOLDER);
        assert_eq!(asides(&l), [(Kind::Inside, "sub")]);
        assert!(!mark.exists());
    }

    #[test]
    fn a_file_that_is_only_untracked_is_not_gone() {
        let (_t, dir) = repo();
        std::fs::create_dir(dir.join("web")).unwrap();
        write(dir.join("web/w.txt"), "w\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "web"]);
        write(dir.join(".gitignore"), "*.txt\n").unwrap();
        git(
            &dir,
            &["rm", "-q", "--cached", "a.txt", "b.txt", "web/w.txt"],
        );
        write(dir.join("b.txt"), "and changed\n").unwrap();
        let (l, diff) = now(&dir, FOLDER);
        assert!(diff.contains("deleted file"), "{diff}");
        let all = [
            (Kind::Kept, "a.txt"),
            (Kind::KeptChanged, "b.txt"),
            (Kind::Kept, "web/w.txt"),
        ];
        assert_eq!(asides(&l), all);
        let (l, _) = now(&dir.join("web"), FOLDER);
        assert_eq!(asides(&l), [(Kind::Kept, "w.txt")]);
        // One that is really gone.
        std::fs::remove_file(dir.join("a.txt")).unwrap();
        let (l, _) = now(&dir, FOLDER);
        assert_eq!(asides(&l), all[1..]);
    }
}
