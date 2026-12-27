//! What a folder looks like at one moment, as a git tree: every file git
//! knows, as it is on disk, and the new ones it doesn't ignore.
//!
//! The user's index, stash, branches and files stay as they are: the tree is
//! made with a copy of the index, and what it needs goes to a folder of
//! Mellifer's own ([`crate::shelf`]). Two are kept for each chat, the first
//! and the last.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mellifer_sys::spot::Root;

use crate::aside::{self, Odd};
use crate::carry::{Git, Temp, own_filter, words};
use crate::shelf::{Shelf, is_id};

type Result<T> = std::result::Result<T, String>;

/// Where a version that was never released kept them: in the repository.
const REFS: &str = "refs/worktree/mellifer/review/";

/// Changed and new files up to here are read for a snapshot. More would take
/// longer than somebody who just sent a message should wait.
pub const MAX_BYTES: u64 = 200 << 20;
pub const MAX_FILES: usize = 20_000;

/// Git in the folder `dir`, and where in the repository that is. It can read
/// what is on the `shelf` about this folder.
pub(crate) fn open(dir: &Path, shelf: &Path) -> Result<(Git, String)> {
    let (mut g, prefix) = plain(dir)?;
    let shelf = Shelf::new(shelf);
    shelf.lend(&mut g)?;
    g.shelf = Some(shelf);
    Ok((g, prefix))
}

/// Without snapshots.
pub(crate) fn plain(dir: &Path) -> Result<(Git, String)> {
    Git::open(dir).map_err(|e| match e.contains("not a git repository") {
        true => "This folder has no git, so changes can't be told apart.".into(),
        false => format!("git could not read this folder: {e}"),
    })
}

/// Is the tree `id` there? Afterwards `g` can read it.
pub(crate) fn find(g: &mut Git, id: &str) -> bool {
    if let Some(s) = g.shelf.clone() {
        s.find(g, id);
    }
    is_id(id) && g.id(&format!("{id}^{{tree}}")).is_some()
}

/// The folder as it is now, as the id of a tree of the whole repository. What
/// is outside `dir` in it is as it is in the user's index.
pub fn now(dir: &Path, shelf: &Path) -> Result<String> {
    crate::undo::mend(dir, shelf);
    let (mut g, prefix) = open(dir, shelf)?;
    tree(&mut g, &prefix)
}

pub(crate) fn tree(g: &mut Git, prefix: &str) -> Result<String> {
    tree_and(g, prefix).map(|(tree, _)| tree)
}

/// The tree, and what in the folder isn't in it.
pub(crate) fn tree_and(g: &mut Git, prefix: &str) -> Result<(String, Odd)> {
    own_filter(g)?;
    let shelf = g.shelf.clone().ok_or("a snapshot needs a place")?;
    let dir = g.dir()?;
    let index = Temp::index(&dir, "review")?;
    let before = g.index.replace(index.0.clone());
    let made = shelf.write(g, |g| {
        let odd = stage(g, prefix)?;
        Ok((g.run(&["write-tree"])?, odd))
    });
    g.index = before;
    made
}

/// Put the files under `prefix` as they are into the index.
fn stage(g: &Git, prefix: &str) -> Result<Odd> {
    let list = |how: &[&str]| {
        let mut args = vec!["--literal-pathspecs", "ls-files", "-z"];
        args.extend(how);
        args.push("--");
        if !prefix.is_empty() {
            args.push(prefix);
        }
        g.bytes(&args, b"")
    };
    let changed = || list(&["-m", "-o", "-d", "--exclude-standard"]);
    let (odd, names) = std::thread::scope(|s| {
        let names = s.spawn(changed);
        let odd = aside::odd(g);
        let broke = |_| Err("looking for changes broke off".to_string());
        (odd, names.join().unwrap_or_else(broke))
    });
    let (mut odd, mut names) = (odd?, names?);
    if aside::unhide(g, &odd)? {
        names = changed()?;
    }
    // Not `add -A`: that looks into repositories inside this one, with their
    // settings.
    odd.new = words(&names)
        .filter(|n| n.ends_with(b"/"))
        .map(<[u8]>::to_vec)
        .collect();
    for n in &odd.unmerged {
        names.extend_from_slice(n);
        names.push(0);
    }
    let mine = |n: &&[u8]| {
        !n.ends_with(b"/") && !crate::files::is_login(&g.path(n)) && !crate::undo::is_work(n)
    };
    let mut all: Vec<&[u8]> = words(&names).filter(mine).collect();
    all.sort_unstable();
    all.dedup();
    if all.is_empty() {
        respell(g)?;
        return Ok(odd);
    }
    let size: u64 = all
        .iter()
        .filter_map(|n| std::fs::symlink_metadata(g.path(n)).ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum();
    if all.len() > MAX_FILES || size > MAX_BYTES {
        return Err(format!(
            "There are too many changed and new files here to keep track of: {} with {} MB. Put \
             what git shouldn't have in .gitignore.",
            all.len(),
            size >> 20
        ));
    }
    let mut input = all.join(&0);
    input.push(0);
    let up = [
        "update-index",
        "--add",
        "--remove",
        "--replace",
        "-z",
        "--stdin",
    ];
    g.bytes(&up, &input)?;
    respell(g)?;
    Ok(odd)
}

/// Where `a` and `A` are one file, git doesn't see that a file has got back
/// the name it had: the index still says the other one.
fn respell(g: &Git) -> Result<()> {
    if !mellifer_sys::ONE_CASE {
        return Ok(());
    }
    let base = crate::commit::base(g)?;
    let args = [
        "diff-index",
        "--cached",
        "--name-status",
        "-z",
        "--no-renames",
        &base,
    ];
    let out = g.bytes(&args, b"")?;
    let mut w = words(&out);
    let (mut gone, mut new) = (HashMap::new(), Vec::new());
    while let (Some(kind), Some(name)) = (w.next(), w.next()) {
        let same = String::from_utf8_lossy(name).to_lowercase();
        match kind {
            b"D" => drop(gone.insert(same, name)),
            b"A" => new.push((same, name)),
            _ => {}
        }
    }
    new.retain(|(same, _)| gone.contains_key(same));
    if new.is_empty() {
        return Ok(());
    }
    let root = Root::open(&g.top).map_err(|e| e.to_string())?;
    let there = |n: &[u8]| {
        let spot = root.spot(n, false).ok().flatten();
        spot.is_some_and(|s| s.is_there().unwrap_or(false))
    };
    let (mut out, mut back) = (Vec::new(), Vec::new());
    for (same, name) in &new {
        let old = gone[same];
        if there(old) && !there(name) {
            let none = "0".repeat(base.len());
            out.extend([format!("0 {none}\t").as_bytes(), *name, b"\0"].concat());
            back.extend([old, b"\0"].concat());
        }
    }
    if !back.is_empty() {
        g.bytes(&["update-index", "-z", "--index-info"], &out)?;
        g.bytes(
            &["update-index", "--add", "--replace", "-z", "--stdin"],
            &back,
        )?;
    }
    Ok(())
}

pub const TOO_LONG: &str = "It took too long to note how the folder was then.";

/// A snapshot before a message.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Taken {
    pub tree: String,
    /// What would run at a commit (see [`crate::commit::runs`]).
    pub runs: String,
    pub whose: Whose,
}

/// Which repository a folder is in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Whose {
    /// Git's folder, which all worktrees share. Subfolders have the same one.
    pub repo: String,
    /// Where its files begin.
    pub top: String,
}

pub fn whose(dir: &Path) -> Result<Whose> {
    of(&plain(dir)?.0)
}

fn of(g: &Git) -> Result<Whose> {
    let real = |p: PathBuf| {
        let p = mellifer_sys::canonicalize(&p).map_err(|e| e.to_string())?;
        Ok::<_, String>(p.to_string_lossy().into_owned())
    };
    Ok(Whose {
        repo: real(g.common()?)?,
        top: real(g.top.clone())?,
    })
}

/// What a version that was never released left in the repository. The files
/// themselves go when git cleans up next.
pub fn clear(dir: &Path) -> Result<()> {
    clear_refs(&plain(dir)?.0)
}

fn clear_refs(g: &Git) -> Result<()> {
    let old = g.run(&["for-each-ref", "--format=delete %(refname)", REFS])?;
    if !old.is_empty() {
        g.feed(&["update-ref", "--stdin"], &format!("{old}\n"))?;
    }
    Ok(())
}

/// Take a snapshot for `chat` of the service `mine` and keep it: as its last,
/// and as its first too with `first`. Those of `mine` that aren't in `live`
/// are let go. After `within` nobody waits for it any more and nothing is
/// kept: a late one must not take the place of the next.
pub fn take(
    dir: &Path,
    shelf: &Path,
    mine: &str,
    chat: &str,
    first: bool,
    live: &[&str],
    within: Duration,
) -> Result<Taken> {
    let until = Instant::now() + within;
    crate::undo::mend(dir, shelf);
    crate::undo::tidy(shelf);
    let (mut g, prefix) = open(dir, shelf)?;
    let whose = of(&g)?;
    // Side by side: starting a program takes a while on Windows, and somebody
    // is waiting.
    let beside = g.clone();
    let (tree, runs) = std::thread::scope(|s| {
        let runs = s.spawn(|| crate::commit::runs(&beside));
        let old = s.spawn(|| clear_refs(&beside));
        let broke = |_| Err("a snapshot broke off".to_string());
        let tree = tree(&mut g, &prefix);
        let _ = old.join();
        (tree, runs.join().unwrap_or_else(broke))
    });
    let (tree, runs) = (tree?, runs?);
    let shelf = Shelf::new(shelf);
    shelf.keep(&mut g, &tree, (mine, chat), first, live, until)?;
    Ok(Taken { tree, runs, whose })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs::write;

    /// git as the user would run it.
    pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
        let mut c = std::process::Command::new("git");
        let o = mellifer_sys::quiet(c.args(args).current_dir(dir))
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim_end().to_string()
    }

    pub(crate) fn repo() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("shop");
        std::fs::create_dir(&dir).unwrap();
        for a in [
            &["init", "-q", "-b", "main"][..],
            &["config", "core.autocrlf", "false"],
            &["config", "maintenance.auto", "false"],
            &["config", "user.name", "Ann"],
            &["config", "user.email", "ann@example.com"],
        ] {
            git(&dir, a);
        }
        write(dir.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        write(dir.join("b.txt"), "x\n").unwrap();
        write(dir.join(".gitignore"), ".env\nnode_modules/\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "init"]);
        let dir = mellifer_sys::canonicalize(&dir).unwrap();
        (tmp, dir)
    }

    /// Where snapshots of a test's repository `shop` go.
    pub(crate) fn shelf(dir: &Path) -> PathBuf {
        let shop = dir.ancestors().find(|d| d.ends_with("shop"));
        shop.unwrap_or(dir).with_file_name("snapshots")
    }

    /// git that can read snapshots, which the user's can't.
    pub(crate) fn see(dir: &Path, args: &[&str]) -> String {
        let shelf = shelf(dir);
        let mut g = plain(dir).unwrap().0;
        for d in ["now", "trees"] {
            let all = std::fs::read_dir(shelf.join(d)).into_iter().flatten();
            g.also.extend(all.flatten().map(|e| e.path()));
        }
        g.run(args).unwrap()
    }

    fn show(dir: &Path, what: &str) -> String {
        see(dir, &["show", what])
    }

    const LONG: Duration = Duration::from_secs(600);

    #[test]
    fn a_late_one_keeps_nothing() {
        let (_t, dir) = repo();
        let one = take(&dir, &shelf(&dir), "me", "1", true, &[], LONG).unwrap();
        write(dir.join("a.txt"), "the agent's\n").unwrap();
        let late = take(&dir, &shelf(&dir), "me", "1", true, &["1"], Duration::ZERO);
        assert_eq!(late, Err(TOO_LONG.to_string()));
        assert_eq!(kept(&dir), [format!("me.1 {0} {0}", one.tree)]);
    }

    #[test]
    fn a_sign_in_is_never_read() {
        let (_t, dir) = repo();
        for d in [".claude", ".codex"] {
            std::fs::create_dir(dir.join(d)).unwrap();
        }
        write(dir.join(".claude/.credentials.json"), "SECRET\n").unwrap();
        write(dir.join(".codex/auth.json"), "SECRET\n").unwrap();
        write(dir.join(".claude/settings.json"), "{}\n").unwrap();
        let t = now(&dir, &shelf(&dir)).unwrap();
        let all = see(&dir, &["ls-tree", "-r", "--name-only", &t]);
        assert_eq!(all, ".claude/settings.json\n.gitignore\na.txt\nb.txt");
        let web = dir.join(".claude");
        assert_eq!(now(&web, &shelf(&dir)).unwrap(), t);
    }

    #[test]
    fn an_edit_right_after_a_commit_is_seen() {
        // Of the same size, in the same second: git can't tell by the numbers.
        let (_t, dir) = repo();
        for n in 0..5 {
            write(dir.join("b.txt"), format!("{n}\n")).unwrap();
            git(&dir, &["commit", "-qam", "n"]);
            write(dir.join("b.txt"), "?\n").unwrap();
            assert_eq!(
                show(&dir, &format!("{}:b.txt", now(&dir, &shelf(&dir)).unwrap())),
                "?"
            );
        }
    }

    #[test]
    fn a_snapshot_has_what_is_there_and_touches_nothing() {
        let (_t, dir) = repo();
        write(dir.join("a.txt"), "one\nTWO\nthree\n").unwrap();
        git(&dir, &["add", "a.txt"]);
        write(dir.join("a.txt"), "one\nTWO\nTHREE\n").unwrap();
        write(dir.join("new.txt"), "new\n").unwrap();
        write(dir.join(".env"), "SECRET\n").unwrap();
        std::fs::remove_file(dir.join("b.txt")).unwrap();
        let status = git(&dir, &["status", "--porcelain"]);
        let index = std::fs::read(dir.join(".git/index")).unwrap();
        let t = now(&dir, &shelf(&dir)).unwrap();
        assert_eq!(show(&dir, &format!("{t}:a.txt")), "one\nTWO\nTHREE");
        let names = see(&dir, &["ls-tree", "-r", "--name-only", &t]);
        assert_eq!(names, ".gitignore\na.txt\nnew.txt");
        let after = std::fs::read(dir.join(".git/index")).unwrap();
        assert!(after == index, "the index changed");
        assert_eq!(git(&dir, &["status", "--porcelain"]), status);
        assert_eq!(git(&dir, &["stash", "list"]), "");
        assert_eq!(
            now(&dir, &shelf(&dir)).unwrap(),
            t,
            "the same folder is the same tree"
        );
        let mut left = std::fs::read_dir(dir.join(".git")).unwrap().flatten();
        assert!(left.all(|e| !e.file_name().to_string_lossy().starts_with("mellifer")));
    }

    #[test]
    fn it_works_before_the_first_commit_and_in_a_folder_of_the_repository() {
        let (_t, dir) = repo();
        let new = dir.join("node_modules/new");
        std::fs::create_dir_all(&new).unwrap();
        git(&new, &["init", "-q"]);
        write(new.join("x"), "x\n").unwrap();
        let t = now(&new, &shelf(&dir)).unwrap();
        assert_eq!(see(&new, &["ls-tree", "--name-only", &t]), "x");

        // Only what is in the folder is looked at.
        std::fs::create_dir(dir.join("web")).unwrap();
        write(dir.join("web/w.txt"), "w\n").unwrap();
        write(dir.join("a.txt"), "changed\n").unwrap();
        let t = now(&dir.join("web"), &shelf(&dir)).unwrap();
        assert_eq!(show(&dir, &format!("{t}:web/w.txt")), "w");
        assert_eq!(show(&dir, &format!("{t}:a.txt")), "one\ntwo\nthree");
        // No repository at all.
        let none = tempfile::tempdir().unwrap();
        assert!(
            now(none.path(), &shelf(&dir))
                .unwrap_err()
                .contains("no git")
        );
    }

    #[test]
    fn a_half_done_merge_is_as_it_is_on_disk() {
        let (_t, dir) = repo();
        git(&dir, &["checkout", "-qb", "side"]);
        write(dir.join("a.txt"), "side\n").unwrap();
        git(&dir, &["commit", "-qam", "side"]);
        git(&dir, &["checkout", "-q", "main"]);
        write(dir.join("a.txt"), "main\n").unwrap();
        git(&dir, &["commit", "-qam", "main"]);
        let mut c = std::process::Command::new("git");
        c.args(["merge", "side"]).current_dir(&dir);
        assert!(
            !mellifer_sys::quiet(&mut c)
                .output()
                .unwrap()
                .status
                .success()
        );
        let t = now(&dir, &shelf(&dir)).unwrap();
        assert!(show(&dir, &format!("{t}:a.txt")).contains("<<<<<<<"));
        assert!(!git(&dir, &["ls-files", "-u"]).is_empty());
    }

    /// What the chats keep: `<chat> <first> <last>`.
    fn kept(dir: &Path) -> Vec<String> {
        let at = shelf(dir).join("chats");
        let mut all = crate::shelf::names(&at);
        all.sort();
        let one = |n: &String| {
            let t = std::fs::read_to_string(at.join(n)).unwrap();
            let l: Vec<&str> = t.lines().collect();
            format!("{n} {} {}", l[0], l[1])
        };
        all.iter().map(one).collect()
    }

    fn trees(dir: &Path) -> Vec<String> {
        let mut all = crate::shelf::names(&shelf(dir).join("trees"));
        all.sort();
        all
    }

    #[test]
    fn nothing_of_a_snapshot_is_in_the_repository() {
        let (t, dir) = repo();
        let secret = "never committed\n";
        write(dir.join("notes.txt"), secret).unwrap();
        // One from before: a ref in the repository.
        let id = git(&dir, &["hash-object", "-w", "notes.txt"]);
        let old = format!("{REFS}me/1/first");
        git(&dir, &["update-ref", &old, &id]);
        git(&dir, &["prune", "--expire=now"]);
        let objects = || {
            let at = dir.join(".git/objects");
            let mut all: Vec<_> = crate::shelf::names(&at);
            all.sort();
            all.iter()
                .map(|d| (d.clone(), crate::shelf::names(&at.join(d)).len()))
                .collect::<Vec<_>>()
        };
        let one = take(&dir, &shelf(&dir), "me", "1", true, &[], LONG).unwrap();
        let before = objects();
        write(dir.join("more.txt"), secret.repeat(2)).unwrap();
        let two = take(&dir, &shelf(&dir), "me", "1", false, &["1"], LONG).unwrap();
        now(&dir, &shelf(&dir)).unwrap();
        assert_eq!(objects(), before);
        assert_eq!(
            show(&dir, &format!("{}:notes.txt", one.tree)),
            secret.trim()
        );
        assert_eq!(
            show(&dir, &format!("{}:more.txt", two.tree))
                .lines()
                .count(),
            2
        );
        assert_eq!(git(&dir, &["for-each-ref"]).lines().count(), 1);

        // What git takes along to others.
        git(&dir, &["gc", "-q", "--prune=now"]);
        let there = |at: &Path| {
            let mut c = std::process::Command::new("git");
            c.args(["cat-file", "-e", &id]).current_dir(at);
            mellifer_sys::quiet(&mut c)
                .output()
                .unwrap()
                .status
                .success()
        };
        assert!(!there(&dir));
        let far = t.path().join("far.git");
        git(
            &dir,
            &["clone", "-q", "--mirror", ".", far.to_str().unwrap()],
        );
        assert!(!there(&far));
        git(&dir, &["bundle", "create", "-q", "../all", "--all"]);
        let all = git(&dir, &["bundle", "list-heads", "../all"]);
        assert_eq!(all.lines().count(), 2, "{all}");
        // Nor does it need anything from there.
        assert!(!dir.join(".git/objects/info/alternates").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(shelf(&dir)).unwrap();
            assert_eq!(m.permissions().mode() & 0o777, 0o700);
        }
    }

    #[test]
    fn a_kept_one_needs_nothing_else_of_ours() {
        let (_t, dir) = repo();
        std::fs::create_dir_all(dir.join("sub/deep")).unwrap();
        write(dir.join("sub/deep/x"), "deep\n").unwrap();
        let one = take(&dir, &shelf(&dir), "me", "1", true, &[], LONG).unwrap();
        std::fs::remove_dir_all(shelf(&dir).join("now")).unwrap();
        assert_eq!(show(&dir, &format!("{}:sub/deep/x", one.tree)), "deep");
        assert_eq!(
            show(&dir, &format!("{}:a.txt", one.tree)),
            "one\ntwo\nthree"
        );
        // Another chat with the same one still has it when the first goes.
        take(&dir, &shelf(&dir), "me", "2", true, &["1"], LONG).unwrap();
        let s = Shelf::new(&shelf(&dir));
        s.forget("me", "1").unwrap();
        assert_eq!(trees(&dir), [&one.tree[..]]);
        s.forget("me", "2").unwrap();
        assert!(trees(&dir).is_empty() && kept(&dir).is_empty());
        assert!(crate::shelf::names(&shelf(&dir).join("now")).is_empty());
        // The next one works again.
        let again = take(&dir, &shelf(&dir), "me", "3", true, &[], LONG).unwrap();
        assert_eq!(again.tree, one.tree);
        s.tidy("me", |_| false).unwrap();
        assert!(trees(&dir).is_empty());
    }

    #[test]
    fn a_folder_with_an_odd_name() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("a;b c'ü");
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        write(dir.join("x"), "x\n").unwrap();
        let shelf = t.path().join("s;ü d");
        let one = take(&dir, &shelf, "me", "1", true, &[], LONG).unwrap();
        let (mut g, _) = open(&dir, &shelf).unwrap();
        assert!(find(&mut g, &one.tree));
        assert_eq!(g.run(&["show", &format!("{}:x", one.tree)]).unwrap(), "x");
        assert!(!find(&mut g, "../../x") && !find(&mut g, "--all"));
    }

    #[test]
    fn a_folder_of_a_repository_has_the_same_one() {
        let (t, dir) = repo();
        std::fs::create_dir(dir.join("web")).unwrap();
        let all = whose(&dir).unwrap();
        assert_eq!(whose(&dir.join("web")).unwrap(), all);
        let two = t.path().join("two");
        git(&dir, &["worktree", "add", "-q", two.to_str().unwrap()]);
        let other = whose(&two).unwrap();
        assert_eq!(other.repo, all.repo);
        assert_ne!(other.top, all.top);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn a_name_that_got_its_letters_back_is_no_change() {
        let (_t, dir) = repo();
        let before = git(&dir, &["rev-parse", "HEAD^{tree}"]);
        git(&dir, &["mv", "a.txt", "A.txt"]);
        let t = now(&dir, &shelf(&dir)).unwrap();
        assert_ne!(t, before);
        std::fs::rename(dir.join("A.txt"), dir.join("a.txt")).unwrap();
        assert_eq!(now(&dir, &shelf(&dir)).unwrap(), before);
    }

    #[test]
    fn a_chat_keeps_two_and_those_of_deleted_chats_go() {
        let (_t, dir) = repo();
        let one = take(&dir, &shelf(&dir), "me", "1", true, &[], LONG).unwrap();
        write(dir.join("a.txt"), "changed\n").unwrap();
        let two = take(&dir, &shelf(&dir), "me", "1", false, &["1"], LONG).unwrap();
        assert_ne!(one.tree, two.tree);
        take(&dir, &shelf(&dir), "other", "1", false, &[], LONG).unwrap();
        let both = format!("me.1 {} {}", one.tree, two.tree);
        assert_eq!(kept(&dir), [both, format!("other.1  {}", two.tree)]);
        // git's cleaning has no say in it.
        git(&dir, &["gc", "-q", "--prune=now"]);
        assert_eq!(
            show(&dir, &format!("{}:a.txt", one.tree)),
            "one\ntwo\nthree"
        );
        // One that was noted only now may be new to whoever asks.
        take(&dir, &shelf(&dir), "me", "2", true, &["2"], LONG).unwrap();
        assert_eq!(kept(&dir).len(), 3);
        let old = std::time::SystemTime::now() - Duration::from_secs(3600);
        let f = shelf(&dir).join("chats/me.1");
        let f = std::fs::File::options().write(true).open(f);
        f.unwrap().set_modified(old).unwrap();
        take(&dir, &shelf(&dir), "me", "2", true, &["2"], LONG).unwrap();
        assert_eq!(
            kept(&dir),
            [
                format!("me.2 {0} {0}", two.tree),
                format!("other.1  {}", two.tree)
            ]
        );
        assert_eq!(trees(&dir), [&two.tree[..]]);
        assert!(take(&dir, &shelf(&dir), "me", "../x", true, &[], LONG).is_err());
        assert_eq!(git(&dir, &["log", "--all", "--oneline"]).lines().count(), 1);
    }
}
