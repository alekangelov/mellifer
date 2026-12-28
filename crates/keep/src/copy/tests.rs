use std::fs::{create_dir_all, read_to_string, write};

use super::*;
use crate::snap::tests::{git, repo, shelf};

static GO: AtomicBool = AtomicBool::new(false);

fn ask(chat: &str, changes: bool) -> Ask {
    Ask {
        name: "fix-login".into(),
        mine: "me".into(),
        chat: chat.into(),
        changes,
        ..Ask::default()
    }
}

fn copy(dir: &Path, chat: &str, changes: bool) -> (String, PathBuf) {
    let m = make(dir, &shelf(dir), &ask(chat, changes), &GO).unwrap();
    assert_eq!(m.note, None);
    (m.id, m.path.into())
}

fn store(dir: &Path) -> PathBuf {
    shelf(dir).with_file_name("undo")
}

fn back(dir: &Path, id: &str, key: &str) -> Brought {
    bring(&shelf(dir), id, (&store(dir), key)).unwrap()
}

fn read(p: PathBuf) -> String {
    read_to_string(p).unwrap()
}

fn status(dir: &Path) -> String {
    git(dir, &["status", "--porcelain", "-uall"])
}

fn record_there(dir: &Path, id: &str) -> bool {
    copies(&shelf(dir)).join(id).exists()
}

/// Run `f` with `hook` between its steps.
fn hooked<T>(hook: impl FnMut(&str) -> bool + 'static, f: impl FnOnce() -> T) -> T {
    HOOK.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
    let r = f();
    HOOK.with(|h| *h.borrow_mut() = None);
    r
}

#[test]
fn a_copy_is_ready_to_work_in() {
    let (_t, dir) = repo();
    write(dir.join("a.txt"), "one\n2\nthree\n").unwrap();
    write(dir.join("b.txt"), "staged\n").unwrap();
    git(&dir, &["add", "b.txt"]);
    write(dir.join("new file.txt"), "new\n").unwrap();
    write(dir.join(".git/info/exclude"), ".env\nnode_modules/\n").unwrap();
    write(dir.join(".env"), "KEY=1").unwrap();
    create_dir_all(dir.join("node_modules/x/.bin")).unwrap();
    write(dir.join("node_modules/x/.bin/i.js"), "x\n").unwrap();
    let before = status(&dir);
    assert_eq!(wanted(&dir).unwrap(), [".env"]);
    let mut a = ask("1", true);
    a.files = [".env", "../out", "gone.env", ".git/config"]
        .map(String::from)
        .into();
    let m = make(&dir, &shelf(&dir), &a, &GO).unwrap();
    let at = PathBuf::from(&m.path);
    assert_eq!((m.note, &m.branch[..]), (None, "mellifer/fix-login"));
    assert_eq!(read(at.join("a.txt")), "one\n2\nthree\n");
    assert_eq!(read(at.join("b.txt")), "staged\n");
    assert_eq!(read(at.join("new file.txt")), "new\n");
    assert_eq!(read(at.join(".env")), "KEY=1");
    assert_eq!(read(at.join("node_modules/x/.bin/i.js")), "x\n");
    assert_eq!(git(&at, &["branch", "--show-current"]).trim(), m.branch);
    let s = status(&at);
    assert_eq!(s.lines().count(), 3, "{s}");
    assert_eq!(status(&dir), before, "the folder is as it was");
    // What is written there stays there.
    write(at.join("node_modules/x/.bin/i.js"), "y\n").unwrap();
    assert_eq!(read(dir.join("node_modules/x/.bin/i.js")), "x\n");
    // A stop that nobody saw goes after a day.
    let late = stop_at(&shelf(&dir), "me", "9");
    let f = File::create(&late).unwrap();
    let new = stop_at(&shelf(&dir), "me", "8");
    File::create(&new).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(25 * 3600))
        .unwrap();
    drop(f);
    tidy(&shelf(&dir), "me");
    assert!(!late.exists() && new.exists());
    // Asked again, because the answer got lost.
    assert_eq!(make(&dir, &shelf(&dir), &a, &GO).unwrap().id, m.id);
    // Nothing of ours is in the repository but the branch.
    assert_eq!(git(&dir, &["for-each-ref"]).lines().count(), 2);
    let s = stand(&shelf(&dir), &m.id).unwrap();
    assert_eq!((s.changed, s.commits), (0, 0), "nothing was done yet");
}

#[test]
fn without_the_uncommitted_changes() {
    let (_t, dir) = repo();
    let first = read(dir.join("a.txt"));
    let second = read(dir.join("b.txt"));
    write(dir.join("a.txt"), "mine\n").unwrap();
    fs::remove_file(dir.join("b.txt")).unwrap();
    write(dir.join("new.txt"), "new\n").unwrap();
    write(dir.join("staged.txt"), "new\n").unwrap();
    git(&dir, &["add", "staged.txt"]);
    let (_, at) = copy(&dir, "1", false);
    assert_eq!(status(&at), "");
    assert_eq!(read(at.join("a.txt")), first);
    assert_eq!(read(at.join("b.txt")), second);
    assert!(!at.join("new.txt").exists() && !at.join("staged.txt").exists());
    // An edit that git was told not to look at is one as well.
    git(&dir, &["checkout", "-q", "--", "."]);
    git(&dir, &["update-index", "--assume-unchanged", "a.txt"]);
    write(dir.join("a.txt"), "hidden\n").unwrap();
    let (_, at) = copy(&dir, "2", false);
    assert_eq!(read(at.join("a.txt")), first);
    let (_, at) = copy(&dir, "3", true);
    assert_eq!(read(at.join("a.txt")), "hidden\n");
}

#[test]
fn work_comes_back_and_can_be_taken_back() {
    let (_t, dir) = repo();
    write(dir.join("a.txt"), "1\n2\n3\n4\n5\n6\n7\n").unwrap();
    let (id, at) = copy(&dir, "1", true);
    // Both work on, in different lines and files.
    write(dir.join("a.txt"), "ONE\n2\n3\n4\n5\n6\n7\n").unwrap();
    write(dir.join("mine.txt"), "mine\n").unwrap();
    write(at.join("a.txt"), "1\n2\n3\n4\n5\n6\nSEVEN\n").unwrap();
    git(&at, &["commit", "-qam", "there"]);
    fs::remove_file(at.join("b.txt")).unwrap();
    create_dir_all(at.join("deep/er")).unwrap();
    write(at.join("deep/er/x.txt"), "x\n").unwrap();
    let s = stand(&shelf(&dir), &id).unwrap();
    assert_eq!((s.changed, s.commits), (3, 1));
    let head = git(&dir, &["rev-parse", "HEAD"]);
    assert_eq!(back(&dir, &id, "u1"), Brought::Done(3));
    assert_eq!(read(dir.join("a.txt")), "ONE\n2\n3\n4\n5\n6\nSEVEN\n");
    assert!(!dir.join("b.txt").exists());
    assert_eq!(read(dir.join("deep/er/x.txt")), "x\n");
    assert_eq!(read(dir.join("mine.txt")), "mine\n");
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head, "no commit");
    assert_eq!(back(&dir, &id, "u2"), Brought::Nothing);
    assert_eq!(stand(&shelf(&dir), &id).unwrap().changed, 0);
    // More work, on what was brought.
    write(at.join("deep/er/x.txt"), "x\ny\n").unwrap();
    assert_eq!(back(&dir, &id, "u3"), Brought::Done(1));
    assert_eq!(read(dir.join("deep/er/x.txt")), "x\ny\n");
    let redo = |from, to| undo::redo(&store(&dir), from, to).unwrap();
    assert_eq!(redo("u3", "u4"), Outcome::Done);
    assert_eq!(redo("u1", "u5"), Outcome::Done);
    assert!(dir.join("b.txt").exists() && !dir.join("deep/er/x.txt").exists());
    assert_eq!(read(dir.join("a.txt")), "ONE\n2\n3\n4\n5\n6\n7\n");
}

#[test]
fn a_conflict_goes_on_a_branch() {
    let (_t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    write(dir.join("a.txt"), "mine\n").unwrap();
    fs::remove_file(dir.join("b.txt")).unwrap();
    write(at.join("a.txt"), "its\n").unwrap();
    write(at.join("b.txt"), "more\n").unwrap();
    write(at.join("c.txt"), "c\n").unwrap();
    let before = status(&dir);
    let Brought::Conflict { files, branch } = back(&dir, &id, "u1") else {
        panic!("no conflict");
    };
    assert_eq!(files, ["a.txt", "b.txt"]);
    assert_eq!(status(&dir), before);
    assert_eq!(read(dir.join("a.txt")), "mine\n");
    let there = |f: &str| git(&dir, &["show", &format!("{branch}:{f}")]);
    assert_eq!((there("a.txt").trim(), there("c.txt").trim()), ("its", "c"));
    // The commit is whole without anything of Mellifer's.
    git(&dir, &["fsck", "--connectivity-only", "--no-dangling"]);
    // Once more makes no second branch.
    let again = back(&dir, &id, "u2");
    assert!(matches!(again, Brought::Conflict { branch: b, .. } if b == branch));
    // The user settles it, and then it fits.
    write(dir.join("a.txt"), "its\n").unwrap();
    write(dir.join("b.txt"), "more\n").unwrap();
    assert_eq!(back(&dir, &id, "u3"), Brought::Done(1));
}

#[test]
fn an_ignored_file_in_the_way_is_not_lost() {
    let (_t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    write(at.join("new.txt"), "its\n").unwrap();
    git(&at, &["add", "new.txt"]);
    write(dir.join(".git/info/exclude"), "new.txt\n").unwrap();
    write(dir.join("new.txt"), "mine\n").unwrap();
    let r = bring(&shelf(&dir), &id, (&store(&dir), "u1"));
    assert!(!matches!(r, Ok(Brought::Done(_))), "{r:?}");
    assert_eq!(read(dir.join("new.txt")), "mine\n");
    assert_eq!(read(at.join("new.txt")), "its\n");
}

#[test]
fn kept_as_a_branch() {
    let (_t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    write(at.join("a.txt"), "done\n").unwrap();
    write(at.join("c.txt"), "c\n").unwrap();
    let (b, _) = keep_branch(&shelf(&dir), &id, "Work from the chat").unwrap();
    assert_eq!(b, "mellifer/fix-login");
    assert!(!at.exists() && !record_there(&dir, &id));
    let show = |b: &str| git(&dir, &["show", &format!("{b}:a.txt")]);
    assert_eq!(show(&b).trim(), "done");
    let what = git(&dir, &["log", "-1", "--format=%s", &b]);
    assert_eq!(what.trim(), "Work from the chat");
    git(&dir, &["fsck", "--connectivity-only", "--no-dangling"]);
    assert_eq!(git(&dir, &["worktree", "list"]).lines().count(), 1);
    // Also when an agent left its branch.
    let (id, at) = copy(&dir, "2", true);
    assert!(at.ends_with("fix-login-2"));
    git(&at, &["checkout", "-q", "--detach"]);
    write(at.join("a.txt"), "again\n").unwrap();
    let (b, _) = keep_branch(&shelf(&dir), &id, "x").unwrap();
    assert_eq!(show(&b).trim(), "again");
}

#[test]
fn deleted_and_back() {
    let (_t, dir) = repo();
    write(dir.join(".git/info/exclude"), ".env\n").unwrap();
    write(dir.join(".env"), "KEY").unwrap();
    let mut a = ask("1", true);
    a.files = vec![".env".into()];
    let m = make(&dir, &shelf(&dir), &a, &GO).unwrap();
    let at = PathBuf::from(&m.path);
    write(at.join("a.txt"), "committed\n").unwrap();
    git(&at, &["commit", "-qam", "there"]);
    let tip = git(&at, &["rev-parse", "HEAD"]);
    write(at.join("a.txt"), "not committed\n").unwrap();
    write(at.join("new.txt"), "new\n").unwrap();
    let before = status(&at);
    assert!(delete(&shelf(&dir), &m.id, false).unwrap());
    assert!(!at.exists());
    let refs = git(&dir, &["for-each-ref", "refs/heads"]);
    assert_eq!(refs.lines().count(), 1, "the branch went");
    git(&dir, &["reflog", "expire", "--expire=now", "--all"]);
    git(&dir, &["gc", "-q", "--prune=now"]);
    let all = list(&shelf(&dir), "me", true);
    assert!(all.len() == 1 && all[0].gone.is_some());
    copy(&dir, "2", true); // The name is free.
    let r = restore(&shelf(&dir), &m.id).unwrap();
    let at = PathBuf::from(&r.path);
    assert_eq!((&r.id, status(&at)), (&m.id, before));
    assert_eq!(read(at.join("a.txt")), "not committed\n");
    assert_eq!(read(at.join(".env")), "KEY");
    assert_eq!(git(&at, &["rev-parse", "HEAD"]), tip);
    assert_eq!(back(&dir, &r.id, "u1"), Brought::Done(2));
    assert_eq!(list(&shelf(&dir), "me", false).len(), 2);
    assert_eq!(list(&shelf(&dir), "you", false).len(), 0);
}

#[test]
fn an_edit_while_it_is_deleted_is_seen() {
    let (_t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    let aside = PathBuf::from(format!("{}{LEFT}", at.display()));
    let mut once = false;
    let late = move |s: &str| {
        if s == "aside" && !std::mem::replace(&mut once, true) {
            write(aside.join("late.txt"), "late\n").unwrap();
        }
        true
    };
    hooked(late, || assert!(delete(&shelf(&dir), &id, false).unwrap()));
    let r = restore(&shelf(&dir), &id).unwrap();
    assert_eq!(read(Path::new(&r.path).join("late.txt")), "late\n");
}

#[test]
fn a_crash_while_it_is_made_leaves_nothing() {
    for at in ["folder", "worktree", "files"] {
        let (_t, dir) = repo();
        let e = hooked(
            move |s| s != at,
            || make(&dir, &shelf(&dir), &ask("1", true), &GO),
        );
        assert_eq!(e.unwrap_err(), CRASH);
        tidy(&shelf(&dir), "you");
        assert_eq!(names(&copies(&shelf(&dir))).len(), 1, "it isn't theirs");
        let root = PathBuf::from(&list_raw(&dir)[0].at);
        tidy(&shelf(&dir), "me");
        assert!(names(&copies(&shelf(&dir))).is_empty(), "{at}");
        assert!(!root.exists(), "{at}");
        assert_eq!(git(&dir, &["for-each-ref"]).lines().count(), 1, "{at}");
        assert_eq!(git(&dir, &["worktree", "list"]).lines().count(), 1);
    }
    // Cut off after it was ready: the same chat finds it.
    let (_t, dir) = repo();
    let _ = hooked(
        |s| s != "ready",
        || make(&dir, &shelf(&dir), &ask("1", true), &GO),
    );
    let all = list(&shelf(&dir), "me", true);
    assert_eq!(all.len(), 1);
    assert_eq!(copy(&dir, "1", true).0, all[0].id);
}

fn list_raw(dir: &Path) -> Vec<Record> {
    let at = copies(&shelf(dir));
    let all = names(&at).into_iter();
    all.filter_map(|n| Record::read(&at.join(n))).collect()
}

#[test]
fn a_crash_while_it_is_deleted_loses_nothing() {
    for at in ["saved", "aside", "leaving", "deleted"] {
        let (_t, dir) = repo();
        let (id, path) = copy(&dir, "1", true);
        write(path.join("a.txt"), "work\n").unwrap();
        let r = hooked(move |s| s != at, || delete(&shelf(&dir), &id, false));
        assert!(r.is_err(), "{at}");
        let all = list(&shelf(&dir), "me", true);
        assert_eq!(all.len(), 1, "{at}");
        let path = match all[0].gone {
            Some(_) => PathBuf::from(restore(&shelf(&dir), &id).unwrap().path),
            None => path,
        };
        assert_eq!(read(path.join("a.txt")), "work\n", "{at}");
        let all = git(&dir, &["worktree", "list"]);
        assert_eq!(all.lines().count(), 2, "{at}");
    }
    for at in ["aside", "dropping", "deleted"] {
        let (_t, dir) = repo();
        let (id, path) = copy(&dir, "1", true);
        write(path.join("a.txt"), "work\n").unwrap();
        let r = hooked(move |s| s != at, || keep_branch(&shelf(&dir), &id, "x"));
        assert!(r.is_err(), "{at}");
        tidy(&shelf(&dir), "me");
        let t = git(&dir, &["show", "mellifer/fix-login:a.txt"]);
        assert_eq!(t.trim(), "work");
        assert_eq!(path.exists(), at == "aside", "{at}");
    }
}

#[test]
fn what_a_copy_can_not_have_is_said() {
    let (_t, dir) = repo();
    // A submodule that is there, by hand: adding one needs a server.
    let sub = dir.join("sub");
    create_dir_all(&sub).unwrap();
    git(&sub, &["init", "-q"]);
    let who = ["-c", "user.name=A", "-c", "user.email=a@b.c"];
    let commit = ["commit", "-q", "--allow-empty", "-m", "x"];
    git(&sub, &[&who[..], &commit].concat());
    // One that git doesn't know is only named.
    let m = make(&dir, &shelf(&dir), &ask("1", true), &GO).unwrap();
    assert!(m.note.unwrap().contains("sub"));
    git(&dir, &["-c", "advice.addEmbeddedRepo=false", "add", "sub"]);
    git(&dir, &["commit", "-qm", "sub"]);
    let e = make(&dir, &shelf(&dir), &ask("2", true), &GO).unwrap_err();
    assert!(e.contains("submodules: sub"), "{e}");
    assert_eq!(names(&copies(&shelf(&dir))).len(), 1);
    // Without git, and without a commit.
    let t = tempfile::tempdir().unwrap();
    let new = t.path().join("shop");
    create_dir_all(&new).unwrap();
    make(&new, &shelf(&new), &ask("1", true), &GO).unwrap_err();
    git(&new, &["init", "-q"]);
    let e = make(&new, &shelf(&new), &ask("1", true), &GO).unwrap_err();
    assert!(e.contains("no commit yet"), "{e}");
}

#[test]
fn a_repository_that_an_agent_made_inside() {
    let (_t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    create_dir_all(at.join("lib")).unwrap();
    git(&at.join("lib"), &["init", "-q"]);
    write(at.join("lib/x"), "x").unwrap();
    assert_eq!(stand(&shelf(&dir), &id).unwrap().inside, ["lib"]);
    assert!(keep_branch(&shelf(&dir), &id, "x").is_err());
    let e = delete(&shelf(&dir), &id, false).unwrap_err();
    assert!(e.contains("lib") && at.join("lib/x").exists(), "{e}");
    delete(&shelf(&dir), &id, true).unwrap();
    assert!(!at.exists());
}

#[test]
fn a_copy_that_leads_somewhere_else_is_left_alone() {
    let (t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    let evil = t.path().join("evil");
    create_dir_all(&evil).unwrap();
    git(&evil, &["init", "-q"]);
    let to = format!("gitdir: {}\n", evil.join(".git").display());
    write(at.join(".git"), to).unwrap();
    write(at.join("a.txt"), "x").unwrap();
    assert!(stand(&shelf(&dir), &id).unwrap().trouble.is_some());
    assert!(bring(&shelf(&dir), &id, (&store(&dir), "u1")).is_err());
    assert!(delete(&shelf(&dir), &id, false).is_err());
    assert!(at.join("a.txt").exists());
    // Only if the user says so.
    assert!(!delete(&shelf(&dir), &id, true).unwrap());
    assert!(!at.exists() && evil.join(".git").exists());
}

#[test]
fn many_at_once_and_odd_names() {
    let (_t, dir) = repo();
    let odd = ["-x", "ä ö.txt", "a#b&c;$(x).txt", "\u{202e}gpj", "a dir/y"];
    create_dir_all(dir.join("a dir")).unwrap();
    for n in odd {
        write(dir.join(n), n).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        write(dir.join("new\nline"), "x").unwrap();
        // A Mac's disk takes no such name.
        #[cfg(target_os = "linux")]
        write(dir.join(std::ffi::OsStr::from_bytes(b"\xff\xfe")), "x").unwrap();
        let _ = std::ffi::OsStr::from_bytes(b"x");
        std::os::unix::fs::symlink("a.txt", dir.join("link")).unwrap();
    }
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-qm", "odd"]);
    let all: Vec<PathBuf> = std::thread::scope(|s| {
        let one = |n: u32| {
            let dir = &dir;
            s.spawn(move || copy(dir, &n.to_string(), true).1)
        };
        let all: Vec<_> = (0..5).map(one).collect();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    });
    for at in &all {
        assert_eq!(status(at), "", "{}", at.display());
        for n in odd {
            assert_eq!(read(at.join(n)), n);
        }
    }
    let one: HashSet<_> = all.iter().collect();
    assert_eq!(one.len(), 5);
}

#[test]
fn a_sparse_checkout_stays_one() {
    let (_t, dir) = repo();
    for d in ["in", "out"] {
        create_dir_all(dir.join(d)).unwrap();
        write(dir.join(d).join("x"), "x\n").unwrap();
    }
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "two"]);
    git(&dir, &["sparse-checkout", "set", "in"]);
    assert!(!dir.join("out/x").exists());
    let (id, at) = copy(&dir, "1", true);
    let (_, plain) = copy(&dir, "2", false);
    for at in [&at, &plain] {
        assert!(at.join("in/x").exists() && !at.join("out/x").exists());
        assert_eq!(status(at), "");
    }
    write(at.join("in/x"), "y\n").unwrap();
    assert_eq!(back(&dir, &id, "u1"), Brought::Done(1));
    assert_eq!(status(&dir).trim(), "M in/x");
}

#[test]
fn a_project_in_a_folder_of_the_repository() {
    let (_t, dir) = repo();
    create_dir_all(dir.join("web/src")).unwrap();
    write(dir.join("web/src/i.ts"), "i\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "web"]);
    let web = dir.join("web");
    let m = make(&web, &shelf(&dir), &ask("1", true), &GO).unwrap();
    let at = PathBuf::from(&m.path);
    assert!(at.ends_with("fix-login/web"), "{}", at.display());
    write(at.join("src/i.ts"), "j\n").unwrap();
    // It may also have changed what the project uses beside it.
    write(at.join("../a.txt"), "changed\n").unwrap();
    assert_eq!(back(&dir, &m.id, "u1"), Brought::Done(2));
    assert_eq!(read(web.join("src/i.ts")), "j\n");
    assert_eq!(read(dir.join("a.txt")), "changed\n");
}

#[test]
fn the_setup_command() {
    let (_t, dir) = repo();
    let mut a = ask("1", true);
    a.setup = "echo hello> made.txt".into();
    let m = make(&dir, &shelf(&dir), &a, &GO).unwrap();
    assert_eq!(m.note, None);
    let made = read(Path::new(&m.path).join("made.txt"));
    assert_eq!(made.trim(), "hello");
    assert!(!dir.join("made.txt").exists());
    let mut a = ask("2", true);
    a.setup = "echo no such thing&& exit 3".into();
    let m = make(&dir, &shelf(&dir), &a, &GO).unwrap();
    let note = m.note.unwrap();
    assert!(note.contains("no such thing"), "{note}");
    let r = Record::read(&copies(&shelf(&dir)).join(&m.id)).unwrap();
    assert_eq!(r.setup, "", "it isn't run again");
}

#[test]
fn sign_ins_stay() {
    let (_t, dir) = repo();
    write(dir.join(".git/info/exclude"), ".claude/\n").unwrap();
    create_dir_all(dir.join(".claude")).unwrap();
    write(dir.join(".claude/.credentials.json"), "secret").unwrap();
    let mut a = ask("1", true);
    a.files = vec![".claude/.credentials.json".into(), ".claude".into()];
    let m = make(&dir, &shelf(&dir), &a, &GO).unwrap();
    let there = Path::new(&m.path).join(".claude/.credentials.json");
    assert!(!there.exists());
}

#[test]
fn stopped_in_the_middle() {
    let (_t, dir) = repo();
    let stop = AtomicBool::new(true);
    let e = make(&dir, &shelf(&dir), &ask("1", true), &stop).unwrap_err();
    assert_eq!(e, spread::STOPPED);
    assert!(names(&copies(&shelf(&dir))).is_empty());
    assert_eq!(git(&dir, &["for-each-ref"]).lines().count(), 1);
}

#[test]
fn files_that_a_project_needs() {
    for n in [
        ".env",
        "apps/web/.env.production",
        "prod.env",
        "config/master.key",
        "local.settings.json",
        ".claude/settings.local.json",
    ] {
        assert!(is_wanted(n), "{n}");
    }
    for n in ["debug.log", ".DS_Store", "environment.md", "a.pyc", "keys"] {
        assert!(!is_wanted(n), "{n}");
    }
}

#[test]
fn folders_in_a_cloud() {
    for p in [
        "C:/Users/a/OneDrive/x",
        "C:/Users/a/OneDrive - Contoso/x",
        "/Users/a/Library/Mobile Documents/x",
        "/home/a/Dropbox (Work)/x",
    ] {
        assert!(in_cloud(Path::new(p)), "{p}");
        let all = places(Path::new(p), Path::new("/m/snapshots"));
        assert_eq!(all.len(), 1);
        assert!(all[0].ends_with("copies/x"));
    }
    for p in ["/src/dropboxer/x", "/src/onedrives"] {
        assert!(!in_cloud(Path::new(p)), "{p}");
    }
}

#[test]
fn answers_travel() {
    let mut a = ask("1", true);
    a.setup = "npm ci".into();
    a.files = vec![".env".into(), "a b".into()];
    a.ports = vec![20100, 20110];
    let (dir, b) = Ask::parse(&a.text("/x y")).unwrap();
    assert_eq!(dir, "/x y");
    assert_eq!((b.files, b.setup, b.changes), (a.files, a.setup, true));
    assert_eq!(b.ports, a.ports);
    let m = Made {
        id: "ab1".into(),
        path: "/x".into(),
        branch: "mellifer/x".into(),
        note: Some("two\nlines".into()),
        port: Some(20100),
    };
    assert_eq!(Made::parse(&m.text()), Some(m));
    assert_eq!(Made::parse("../x\0/a\0b\0\0"), None);
    let f = Found {
        id: "ab1".into(),
        made: 7,
        bytes: 9,
        stand: Stand {
            changed: 3,
            inside: vec!["a".into(), "b".into()],
            ..Stand::default()
        },
        ..Found::default()
    };
    let g = Found {
        gone: Some(8),
        ..f.clone()
    };
    let all = vec![f, g];
    let t: Vec<String> = all.iter().flat_map(Found::words).collect();
    let t = pack(&t.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(Found::parse_all(&t), all);
    for b in [
        Brought::Done(3),
        Brought::Nothing,
        Brought::Changed,
        Brought::Conflict {
            files: vec!["a".into(), "b c".into()],
            branch: "x".into(),
        },
    ] {
        assert_eq!(Brought::parse(&b.text()), Some(b));
    }
}

/// Five copies one after another and five at once of the repository
/// `MELLIFER_BIG`: `cargo test --release … -- --ignored --nocapture`.
#[test]
#[ignore = "needs a big repository"]
fn how_long_it_takes() {
    let Some(dir) = std::env::var_os("MELLIFER_BIG") else {
        return;
    };
    let dir = mellifer_sys::canonicalize(Path::new(&dir)).unwrap();
    let shelf = dir.with_file_name("snapshots");
    let one = |n: u32| {
        let t = Instant::now();
        let m = make(&dir, &shelf, &ask(&n.to_string(), true), &GO).unwrap();
        (m.id, t.elapsed())
    };
    let mut all: Vec<_> = (0..5).map(one).collect();
    println!(
        "one by one {:?}",
        all.iter().map(|a| a.1).collect::<Vec<_>>()
    );
    let t = Instant::now();
    let five: Vec<_> = std::thread::scope(|s| {
        let all: Vec<_> = (5..10).map(|n| s.spawn(move || one(n))).collect();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    });
    println!("five at once {:?}", t.elapsed());
    all.extend(five);
    std::thread::sleep(Duration::from_secs(5));
    for (n, (id, _)) in all.iter().enumerate() {
        let t = Instant::now();
        assert_eq!(stand(&shelf, id).unwrap().changed, 0);
        let looked = t.elapsed();
        let t = Instant::now();
        delete(&shelf, id, false).unwrap();
        println!("{n}: looked at in {looked:?}, deleted in {:?}", t.elapsed());
    }
}

// ------------------------------------------------------- what an attacker found

fn sh(windows: &str, unix: &str) -> String {
    if cfg!(windows) { windows } else { unix }.into()
}

#[test]
fn the_setup_gets_the_first_free_port() {
    let (_t, dir) = repo();
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = |l: &std::net::TcpListener| l.local_addr().unwrap().port();
    // Several: another program may take one as soon as it is free.
    let other = [(); 4].map(|()| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    let free = other.each_ref().map(port);
    drop(other);
    let mut a = ask("1", true);
    a.ports = [&[port(&taken)], &free[..]].concat();
    a.setup = sh("echo %PORT%> port.txt", "echo $PORT > port.txt");
    let m = make(&dir, &shelf(&dir), &a, &GO).unwrap();
    let its = m.port.unwrap();
    assert!(free.contains(&its), "{its}");
    let said = |m: &Made| read(Path::new(&m.path).join("port.txt")).trim().to_string();
    assert_eq!(said(&m), its.to_string());
    // One in the user's own command wins.
    a.chat = "2".into();
    a.setup = sh(
        "set PORT=4000&& set PORT> port.txt",
        "export PORT=4000; echo PORT=$PORT > port.txt",
    );
    let m = make(&dir, &shelf(&dir), &a, &GO).unwrap();
    assert_eq!(said(&m), "PORT=4000");
}

#[test]
fn a_file_that_git_ignores_now_stays_in_the_folder() {
    let (_t, dir) = repo();
    write(dir.join("conf.json"), "{}\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "c"]);
    write(dir.join("secrets.txt"), "mine\n").unwrap();
    let (id, at) = copy(&dir, "1", true);
    write(at.join(".gitignore"), "secrets.txt\nconf.json\n").unwrap();
    git(&at, &["rm", "-q", "--cached", "conf.json"]);
    git(&at, &["commit", "-qam", "untrack"]);
    fs::remove_file(at.join("b.txt")).unwrap();
    assert_eq!(stand(&shelf(&dir), &id).unwrap().changed, 2);
    assert_eq!(back(&dir, &id, "u1"), Brought::Done(2));
    assert_eq!(read(dir.join("secrets.txt")), "mine\n");
    assert_eq!(read(dir.join("conf.json")), "{}\n");
    assert!(!dir.join("b.txt").exists(), "this one was deleted");
    assert_eq!(back(&dir, &id, "u2"), Brought::Nothing);
    write(at.join("a.txt"), "more\n").unwrap();
    assert_eq!(back(&dir, &id, "u3"), Brought::Done(1));
    assert_eq!(read(dir.join("secrets.txt")), "mine\n");
    // Its work there isn't brought, and that is said.
    write(at.join("secrets.txt"), "agent\n").unwrap();
    let s = stand(&shelf(&dir), &id).unwrap();
    assert_eq!((s.changed, s.ignored), (0, vec!["secrets.txt".into()]));
}

#[test]
fn stop_ends_the_setup_and_it_runs_again() {
    let (_t, dir) = repo();
    let mut a = ask("1", true);
    a.setup = sh(
        "echo x>>log.txt & ping -n 60 127.0.0.1 >nul",
        "echo x >> log.txt; sleep 60",
    );
    let stop = AtomicBool::new(false);
    let root = dir.with_file_name(".mellifer-worktrees").join("shop");
    let at = root.join("fix-login");
    let t = Instant::now();
    let r = std::thread::scope(|s| {
        let made = s.spawn(|| make(&dir, &shelf(&dir), &a, &stop));
        while !at.join("log.txt").exists() {
            assert!(t.elapsed() < Duration::from_secs(50));
            std::thread::sleep(Duration::from_millis(20));
        }
        stop.store(true, Ordering::Relaxed);
        made.join().unwrap()
    });
    assert!(r.is_err() && t.elapsed() < Duration::from_secs(50), "{r:?}");
    assert!(at.join("a.txt").exists(), "the copy stays");
    // The user has put the command right meanwhile.
    a.setup = "echo y>> log.txt".into();
    let t = Instant::now();
    let m = make(&dir, &shelf(&dir), &a, &GO).unwrap();
    assert!(t.elapsed() < Duration::from_secs(50));
    assert_eq!((m.note, PathBuf::from(m.path)), (None, at.clone()));
    assert!(read(at.join("log.txt")).contains('y'));
}

#[test]
fn undone_and_brought_again() {
    let (_t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    let changed = || stand(&shelf(&dir), &id).unwrap().changed;
    let redo = |from, to| undo::redo(&store(&dir), from, to).unwrap();
    write(at.join("a.txt"), "work\n").unwrap();
    assert_eq!(back(&dir, &id, "u1"), Brought::Done(1));
    assert_eq!(redo("u1", "u2"), Outcome::Done);
    assert_eq!(changed(), 1);
    assert_eq!(back(&dir, &id, "u3"), Brought::Done(1));
    assert_eq!((read(dir.join("a.txt")), changed()), ("work\n".into(), 0));
    // Two, and the older one is taken back first.
    write(at.join("c.txt"), "c\n").unwrap();
    assert_eq!(back(&dir, &id, "u4"), Brought::Done(1));
    assert_eq!(redo("u3", "u5"), Outcome::Done);
    assert_eq!(redo("u4", "u6"), Outcome::Done);
    assert_eq!(changed(), 2);
    assert_eq!(back(&dir, &id, "u7"), Brought::Done(2));
    // One that can't be taken back changes nothing here.
    write(dir.join("c.txt"), "user\n").unwrap();
    assert_eq!(redo("u7", "u8"), Outcome::Changed);
    assert_eq!(changed(), 0);
}

/// Windows lets only some users make links.
fn symlink(to: &Path, at: &Path) -> bool {
    #[cfg(windows)]
    let r = std::os::windows::fs::symlink_file(to, at);
    #[cfg(unix)]
    let r = std::os::unix::fs::symlink(to, at);
    r.is_ok()
}

#[test]
fn a_link_into_the_project_leads_into_the_copy() {
    let (_t, dir) = repo();
    git(&dir, &["config", "core.symlinks", "true"]);
    create_dir_all(dir.join("src")).unwrap();
    write(dir.join("src/m.txt"), "orig\n").unwrap();
    if !symlink(&dir.join("src/m.txt"), &dir.join("cur.txt")) {
        return;
    }
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "l"]);
    symlink(&dir.join("a.txt"), &dir.join("new.txt"));
    let before = status(&dir);
    let there = |b: &str| git(&dir, &["show", &format!("{b}:cur.txt")]);
    let was = there("HEAD");
    for (chat, changes) in [("1", true), ("2", false)] {
        let (id, at) = copy(&dir, chat, changes);
        write(at.join("cur.txt"), "agent\n").unwrap();
        assert_eq!(read(dir.join("src/m.txt")), "orig\n");
        assert_eq!(read(at.join("src/m.txt")), "agent\n");
        if changes {
            write(at.join("new.txt"), "agent\n").unwrap();
            assert_ne!(read(dir.join("a.txt")), "agent\n");
        }
        // A link is no work of the chat.
        assert!(!status(&at).contains("cur.txt"), "{}", status(&at));
        let n = 1 + usize::from(changes);
        assert_eq!(stand(&shelf(&dir), &id).unwrap().changed, n);
        let key = format!("u{chat}");
        assert_eq!(back(&dir, &id, &key), Brought::Done(n));
        let real = fs::read_link(dir.join("cur.txt")).unwrap();
        let real = mellifer_sys::canonicalize(&real).unwrap();
        assert_eq!(real, dir.join("src/m.txt"));
        let undone = undo::redo(&store(&dir), &key, &format!("{key}r"));
        assert_eq!(undone.unwrap(), Outcome::Done);
        assert_eq!(status(&dir), before);
        // Also after it was away.
        delete(&shelf(&dir), &id, false).unwrap();
        restore(&shelf(&dir), &id).unwrap();
        write(at.join("cur.txt"), "again\n").unwrap();
        assert_eq!(read(dir.join("src/m.txt")), "orig\n");
        assert_eq!(stand(&shelf(&dir), &id).unwrap().changed, n);
        let (b, _) = keep_branch(&shelf(&dir), &id, "x").unwrap();
        assert_eq!(there(&b), was);
    }
}

#[test]
fn an_edited_file_that_git_ignores_is_not_lost() {
    let (_t, dir) = repo();
    write(dir.join(".gitignore"), ".env\n.env.local\n").unwrap();
    git(&dir, &["commit", "-qam", "i"]);
    write(dir.join(".env"), "K=1\n").unwrap();
    let mut a = ask("1", true);
    a.files = vec![".env".into()];
    let m = make(&dir, &shelf(&dir), &a, &GO).unwrap();
    let at = PathBuf::from(&m.path);
    let ignored = || stand(&shelf(&dir), &m.id).unwrap().ignored;
    assert_eq!(ignored(), [""; 0]);
    write(at.join(".env"), "K=1\nNEW=2\n").unwrap();
    write(at.join(".env.local"), "L=1\n").unwrap();
    assert_eq!(ignored(), [".env", ".env.local"]);
    assert!(delete(&shelf(&dir), &m.id, false).unwrap());
    let m = restore(&shelf(&dir), &m.id).unwrap();
    assert_eq!(read(at.join(".env")), "K=1\nNEW=2\n");
    assert_eq!(read(at.join(".env.local")), "L=1\n");
    let s = stand(&shelf(&dir), &m.id).unwrap();
    assert_eq!(s.ignored, [".env", ".env.local"], "it still says so");
    // The branch can't have them, so the copy can come back.
    let (b, left) = keep_branch(&shelf(&dir), &m.id, "x").unwrap();
    assert_eq!(left, [".env", ".env.local"]);
    let names = git(&dir, &["ls-tree", "-r", "--name-only", &b]);
    assert!(!names.contains(".env"), "{names}");
    assert!(list(&shelf(&dir), "me", false)[0].gone.is_some());
    let m = restore(&shelf(&dir), &m.id).unwrap();
    assert_eq!(read(Path::new(&m.path).join(".env")), "K=1\nNEW=2\n");
    assert_ne!(m.branch, b, "that one is the user's now");
}

#[test]
fn line_ends_come_as_they_are_in_the_copy() {
    let (_t, dir) = repo();
    write(dir.join("both.txt"), "1\n2\n3\n4\n5\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "b"]);
    git(&dir, &["config", "core.autocrlf", "true"]);
    let (id, at) = copy(&dir, "1", true);
    write(at.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    write(at.join("run.bat"), "echo hi\r\n").unwrap();
    write(at.join("a.txt"), "one\ntwo\nthree\nfour\n").unwrap();
    write(at.join("both.txt"), "1\n2\n3\n4\nfive\n").unwrap();
    write(dir.join("both.txt"), "one\n2\n3\n4\n5\n").unwrap();
    let all = |d: &Path| {
        let names = ["run.sh", "run.bat", "a.txt"];
        names.map(|f| read(d.join(f)))
    };
    let its = all(&at);
    assert_eq!(back(&dir, &id, "u1"), Brought::Done(4));
    assert_eq!(all(&dir), its);
    assert_eq!(read(dir.join("both.txt")), "one\n2\n3\n4\nfive\n");
    // The same for a copy that comes back.
    delete(&shelf(&dir), &id, false).unwrap();
    restore(&shelf(&dir), &id).unwrap();
    assert_eq!(all(&at), its);
}

#[cfg(windows)]
#[test]
fn a_junction_in_the_project_is_in_nobodys_way() {
    let (t, dir) = repo();
    let out = t.path().join("outside");
    create_dir_all(&out).unwrap();
    write(out.join("p.txt"), "P\n").unwrap();
    create_dir_all(dir.join("lib")).unwrap();
    write(dir.join("lib/p.txt"), "P\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "l"]);
    fs::remove_dir_all(dir.join("lib")).unwrap();
    for n in ["lib", "shared"] {
        let mut c = Command::new("cmd");
        c.args(["/c", "mklink", "/J"]).arg(dir.join(n)).arg(&out);
        assert!(c.output().unwrap().status.success());
    }
    for (chat, changes) in [("1", true), ("2", false)] {
        let m = make(&dir, &shelf(&dir), &ask(chat, changes), &GO).unwrap();
        let at = PathBuf::from(&m.path);
        if changes {
            let note = m.note.unwrap();
            assert!(note.contains("shared"), "{note}");
        }
        assert_eq!(stand(&shelf(&dir), &m.id).unwrap().changed, 0);
        write(at.join("a.txt"), format!("{chat}\n")).unwrap();
        assert_eq!(back(&dir, &m.id, &format!("u{chat}")), Brought::Done(1));
        assert_eq!(read(out.join("p.txt")), "P\n");
        assert!(dir.join("lib/p.txt").exists() && dir.join("shared/p.txt").exists());
        git(&dir, &["checkout", "-q", "--", "a.txt"]);
    }
}

#[test]
fn git_with_relative_paths_leaves_nothing() {
    let (_t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    // As `worktree.useRelativePaths` or `git worktree repair` writes it.
    let admin = dir.join(".git/worktrees/fix-login");
    let up = "../../../../.mellifer-worktrees/shop/fix-login/.git\n";
    write(admin.join("gitdir"), up).unwrap();
    let back = "gitdir: ../../../shop/.git/worktrees/fix-login\n";
    write(at.join(".git"), back).unwrap();
    assert_eq!(status(&at), "");
    delete(&shelf(&dir), &id, false).unwrap();
    assert!(!admin.exists());
    let left = git(&dir, &["for-each-ref", "refs/heads"]);
    assert_eq!(left.lines().count(), 1, "{left}");
    // A git that knows the setting.
    git(&dir, &["config", "worktree.useRelativePaths", "true"]);
    let (id, _) = copy(&dir, "2", true);
    assert!(admin.exists());
    delete(&shelf(&dir), &id, false).unwrap();
    assert!(!admin.exists());
}

#[test]
fn names_that_windows_keeps_for_itself() {
    for n in ["aux", "con", "nul", "prn", "com1", "lpt9"] {
        assert_eq!(slug(n), format!("chat-{n}"));
    }
    assert_eq!([slug("conin"), slug("chat")], ["conin", "chat"]);
}

#[test]
fn a_half_done_merge_is_not_brought() {
    let (_t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    git(&dir, &["checkout", "-q", "-b", "other"]);
    write(dir.join("a.txt"), "other\n").unwrap();
    git(&dir, &["commit", "-qam", "o"]);
    git(&dir, &["checkout", "-q", "main"]);
    write(at.join("a.txt"), "its\n").unwrap();
    git(&at, &["commit", "-qam", "i"]);
    let mut c = Command::new("git");
    let merged = c.args(["merge", "-q", "other"]).current_dir(&at).output();
    assert!(!merged.unwrap().status.success());
    for r in [
        bring(&shelf(&dir), &id, (&store(&dir), "u1")).map(|_| ()),
        keep_branch(&shelf(&dir), &id, "x").map(|_| ()),
    ] {
        let e = r.expect_err("it has conflict marks");
        assert!(e.contains("half done") && e.contains("a.txt"), "{e}");
    }
    assert_eq!(read(dir.join("a.txt")), "one\ntwo\nthree\n");
    write(at.join("a.txt"), "both\n").unwrap();
    git(&at, &["commit", "-qam", "merged"]);
    assert_eq!(back(&dir, &id, "u1"), Brought::Done(1));
}

#[test]
fn a_project_that_was_moved_away() {
    let (_t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    write(at.join("a.txt"), "work\n").unwrap();
    fs::rename(&dir, dir.with_file_name("shop2")).unwrap();
    let s = stand(&shelf(&dir), &id).unwrap();
    let t = s.trouble.unwrap();
    assert!(t.contains("moved or deleted"), "{t}");
    assert!(delete(&shelf(&dir), &id, false).is_err());
    let left = let_be(&shelf(&dir), &id).unwrap();
    assert_eq!(Path::new(&left), at);
    assert_eq!(read(at.join("a.txt")), "work\n");
    assert!(!record_there(&dir, &id));
}

#[test]
fn what_it_began_with_stays_after_an_amend() {
    let (_t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    write(at.join("a.txt"), "w\n").unwrap();
    delete(&shelf(&dir), &id, false).unwrap();
    git(&dir, &["commit", "-q", "--amend", "-m", "amended"]);
    let how = [
        "reflog",
        "expire",
        "--expire=now",
        "--expire-unreachable=now",
    ];
    git(&dir, &[&how[..], &["--all"]].concat());
    git(&dir, &["gc", "-q", "--prune=now"]);
    let m = restore(&shelf(&dir), &id).unwrap();
    assert_eq!(read(at.join("a.txt")), "w\n");
    assert_eq!(back(&dir, &m.id, "u1"), Brought::Done(1));
    // Nothing of ours is left in the repository when it is forgotten.
    delete(&shelf(&dir), &m.id, false).unwrap();
    let h = Held::open(&shelf(&dir), &m.id, MOMENT).unwrap();
    h.forget();
    let refs = git(&dir, &["for-each-ref"]);
    assert_eq!(refs.lines().count(), 1, "{refs}");
}

fn link_at(at: &Path) -> String {
    let to = fs::read_link(at).unwrap();
    to.to_string_lossy().replace('\\', "/")
}

#[test]
fn a_link_that_the_agent_made_leads_home() {
    let (_t, dir) = repo();
    git(&dir, &["config", "core.symlinks", "true"]);
    create_dir_all(dir.join("src")).unwrap();
    write(dir.join("src/m.txt"), "orig\n").unwrap();
    if !symlink(&dir.join("src/m.txt"), &dir.join("cur.txt")) {
        return;
    }
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "l"]);
    let (id, at) = copy(&dir, "1", true);
    fs::remove_file(at.join("cur.txt")).unwrap();
    symlink(&at.join("a.txt"), &at.join("cur.txt"));
    symlink(&at.join("src/m.txt"), &at.join("made.txt"));
    symlink(Path::new("src/m.txt"), &at.join("near.txt"));
    write(at.join("b.txt"), "work\n").unwrap();
    // A copy that was away has the agent's links, into the copy.
    delete(&shelf(&dir), &id, false).unwrap();
    restore(&shelf(&dir), &id).unwrap();
    assert_eq!(read(at.join("cur.txt")), read(at.join("a.txt")));
    write(at.join("made.txt"), "through\n").unwrap();
    assert_eq!(read(at.join("src/m.txt")), "through\n");
    assert_eq!(read(dir.join("src/m.txt")), "orig\n");
    // made, near, cur, b and src/m
    assert_eq!(stand(&shelf(&dir), &id).unwrap().changed, 5);
    let r = format!("{:?}", bring(&shelf(&dir), &id, (&store(&dir), "u1")));
    assert_eq!(read(dir.join("b.txt")), "work\n", "{r}");
    assert_eq!(read(dir.join("src/m.txt")), "through\n");
    let home = dir.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        // Named, and still there to be brought.
        assert!(r.contains("cur.txt") && r.contains("made.txt"), "{r}");
        assert_eq!(link_at(&dir.join("cur.txt")), format!("{home}/src/m.txt"));
        assert!(!there(&dir.join("made.txt")));
        assert_eq!(stand(&shelf(&dir), &id).unwrap().changed, 3);
    } else {
        assert_eq!(r, "Ok(Done(5))");
        assert_eq!(link_at(&dir.join("cur.txt")), format!("{home}/a.txt"));
        assert_eq!(link_at(&dir.join("made.txt")), format!("{home}/src/m.txt"));
        assert_eq!(link_at(&dir.join("near.txt")), "src/m.txt");
        assert_eq!(stand(&shelf(&dir), &id).unwrap().changed, 0);
    }
    let (b, _) = keep_branch(&shelf(&dir), &id, "x").unwrap();
    let there = |f: &str| git(&dir, &["show", &format!("{b}:{f}")]);
    assert_eq!(there("cur.txt"), format!("{home}/a.txt"));
    assert_eq!(there("made.txt"), format!("{home}/src/m.txt"));
}

#[test]
fn a_file_that_git_no_longer_ignores_in_the_copy() {
    for (its, users) in [("K=1\n", "K=1\n"), ("K=2\n", "K=1\n"), ("K=2\n", "K=3\n")] {
        let (_t, dir) = repo();
        write(dir.join(".gitignore"), ".env\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "i"]);
        write(dir.join(".env"), "K=1\n").unwrap();
        let mut a = ask("1", true);
        a.files = vec![".env".into()];
        let m = make(&dir, &shelf(&dir), &a, &GO).unwrap();
        let at = PathBuf::from(&m.path);
        write(at.join(".gitignore"), "nothing\n").unwrap();
        write(at.join(".env"), its).unwrap();
        write(at.join("a.txt"), "w\n").unwrap();
        write(dir.join(".env"), users).unwrap();
        let r = back(&dir, &m.id, "u1");
        if users == "K=3\n" {
            let files = vec![".env".to_string()];
            assert!(matches!(r, Brought::Conflict { files: f, .. } if f == files));
            assert_eq!(read(dir.join(".env")), users);
            continue;
        }
        let n = 2 + usize::from(its != users);
        assert_eq!(r, Brought::Done(n));
        assert_eq!(read(dir.join("a.txt")), "w\n");
        assert_eq!(read(dir.join(".env")), its);
        assert_eq!(back(&dir, &m.id, "u2"), Brought::Nothing);
        let s = stand(&shelf(&dir), &m.id).unwrap();
        assert_eq!((s.changed, s.ignored), (0, Vec::new()));
        let undone = undo::redo(&store(&dir), "u1", "u3").unwrap();
        assert_eq!(undone, Outcome::Done);
        assert_eq!(read(dir.join(".env")), users);
    }
}

#[test]
fn a_file_that_went_where_git_ignores_it_is_named() {
    let (_t, dir) = repo();
    write(dir.join(".gitignore"), "out/\n*.bak\n").unwrap();
    write(dir.join("notes.txt"), "notes\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "n"]);
    let (id, at) = copy(&dir, "1", true);
    create_dir_all(at.join("out/deep")).unwrap();
    write(at.join("out/other.o"), "built\n").unwrap();
    fs::rename(at.join("notes.txt"), at.join("out/deep/notes.txt")).unwrap();
    write(at.join("out/deep/notes.txt"), "notes\nmore\n").unwrap();
    fs::rename(at.join("b.txt"), at.join("b.bak")).unwrap();
    let ignored = || stand(&shelf(&dir), &id).unwrap().ignored;
    let both = ["b.bak", "out/deep/notes.txt"];
    assert_eq!(ignored(), both);
    assert_eq!(back(&dir, &id, "u1"), Brought::Done(2));
    assert_eq!(ignored(), both, "nobody else has them now");
    assert!(delete(&shelf(&dir), &id, false).unwrap());
    restore(&shelf(&dir), &id).unwrap();
    assert_eq!(read(at.join("out/deep/notes.txt")), "notes\nmore\n");
    assert!(at.join("b.bak").exists());
    assert_eq!(ignored(), both);
}

#[test]
fn one_taken_back_and_brought_again_leaves_the_rest_alone() {
    let (_t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    write(at.join("a.txt"), "ONE\n").unwrap();
    assert_eq!(back(&dir, &id, "u1"), Brought::Done(1));
    write(at.join("b.txt"), "B\n").unwrap();
    assert_eq!(back(&dir, &id, "u2"), Brought::Done(1));
    let undone = undo::redo(&store(&dir), "u1", "u3").unwrap();
    assert_eq!(undone, Outcome::Done);
    write(dir.join("b.txt"), "B user\n").unwrap();
    assert_eq!(stand(&shelf(&dir), &id).unwrap().changed, 1);
    assert_eq!(back(&dir, &id, "u4"), Brought::Done(1));
    assert_eq!(read(dir.join("a.txt")), "ONE\n");
    assert_eq!(read(dir.join("b.txt")), "B user\n");
}

#[test]
fn a_file_that_became_a_folder_is_no_conflict() {
    let (_t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    fs::remove_file(at.join("b.txt")).unwrap();
    create_dir_all(at.join("b.txt")).unwrap();
    write(at.join("b.txt/in.txt"), "in\n").unwrap();
    write(dir.join("a.txt"), "user\n").unwrap();
    assert_eq!(back(&dir, &id, "u1"), Brought::Done(2));
    assert_eq!(read(dir.join("b.txt/in.txt")), "in\n");
    // Where the user made a file of that name it is one.
    write(at.join("new"), "file\n").unwrap();
    create_dir_all(dir.join("new")).unwrap();
    write(dir.join("new/x.txt"), "x\n").unwrap();
    let r = back(&dir, &id, "u2");
    assert!(matches!(r, Brought::Conflict { .. }), "{r:?}");
    assert_eq!(read(dir.join("new/x.txt")), "x\n");
}

#[test]
fn each_line_keeps_its_end_when_both_changed_the_file() {
    for auto in ["true", "false", "input"] {
        for tracked in [true, false] {
            let (_t, dir) = repo();
            let all = "1\r\n2\n3\r\n4\n5\r\n6\n";
            write(dir.join("f.txt"), all).unwrap();
            git(&dir, &["config", "core.autocrlf", "false"]);
            if tracked {
                git(&dir, &["add", "."]);
                git(&dir, &["commit", "-qm", "f"]);
            }
            git(&dir, &["config", "core.autocrlf", auto]);
            let (id, at) = copy(&dir, "1", true);
            write(at.join("f.txt"), all.replace('1', "A\r\nB")).unwrap();
            write(dir.join("f.txt"), all.replace('6', "Z")).unwrap();
            assert_eq!(back(&dir, &id, "u1"), Brought::Done(1));
            let want = "A\r\nB\r\n2\n3\r\n4\n5\r\nZ\n";
            assert_eq!(read(dir.join("f.txt")), want, "{auto} {tracked}");
        }
    }
}

#[test]
fn a_disk_that_takes_nothing_leaves_the_folder_as_it_was() {
    let (_t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    for n in 0..20 {
        write(at.join(format!("n{n}.txt")), format!("{n}\n")).unwrap();
    }
    let (now, before) = (shelf(&dir).join("now"), status(&dir));
    let _ = fs::remove_dir_all(&now);
    write(&now, "in the way").unwrap();
    let r = bring(&shelf(&dir), &id, (&store(&dir), "u1"));
    assert!(r.is_err(), "{r:?}");
    assert_eq!(status(&dir), before);
    fs::remove_file(&now).unwrap();
    assert_eq!(back(&dir, &id, "u2"), Brought::Done(20));
}

#[test]
fn a_large_folder_that_came_along_is_looked_at() {
    let (_t, dir) = repo();
    write(dir.join(".gitignore"), "data/\n.env\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "i"]);
    write(dir.join(".env"), "K=1\n").unwrap();
    create_dir_all(dir.join("data/in")).unwrap();
    for n in 0..MOST_OWN + 100 {
        write(dir.join(format!("data/in/{n}")), format!("{n}\n")).unwrap();
    }
    let mut a = ask("1", true);
    a.files = ["data/", ".env"].map(String::from).into();
    let m = make(&dir, &shelf(&dir), &a, &GO).unwrap();
    let at = PathBuf::from(&m.path);
    let ignored = || stand(&shelf(&dir), &m.id).unwrap().ignored;
    // The content of the largest isn't noted: nobody can say.
    let rest = "data/ (not compared: 101 files)";
    assert_eq!(ignored(), [rest]);
    write(at.join("data/in/5"), "x\n").unwrap();
    write(at.join("data/new"), "new\n").unwrap();
    fs::remove_file(at.join("data/in/7")).unwrap();
    same_time(&at.join("data/in/2099"), "ABCD\n");
    let mine = [rest, "data/in/5", "data/new"];
    assert_eq!(ignored(), mine);
    assert_eq!(back(&dir, &m.id, "u1"), Brought::Nothing);
    assert_eq!(ignored(), mine, "it still isn't in the folder");
    assert!(delete(&shelf(&dir), &m.id, false).unwrap());
    restore(&shelf(&dir), &m.id).unwrap();
    assert_eq!(read(at.join("data/in/2099")), "ABCD\n");
    assert!(!at.join("data/in/7").exists(), "deleted stays deleted");
    assert_eq!(read(at.join("data/in/5")), "x\n");
    assert_eq!(read(at.join("data/new")), "new\n");
    assert_eq!(read(at.join("data/in/6")), "6\n", "and the rest of it");
    assert_eq!(ignored(), mine);
}

#[test]
fn what_is_too_much_to_compare_is_work() {
    let (_t, dir) = repo();
    write(dir.join(".gitignore"), "data/\n.env\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "i"]);
    write(dir.join(".env"), "K=1\n").unwrap();
    create_dir_all(dir.join("data")).unwrap();
    for n in 0..30 {
        write(dir.join(format!("data/{n}")), format!("{n}\n")).unwrap();
    }
    let mut a = ask("1", true);
    a.files = ["data", ".env"].map(String::from).into();
    LOOKED.with(|l| l.set(20));
    let m = make(&dir, &shelf(&dir), &a, &GO).unwrap();
    let at = PathBuf::from(&m.path);
    let ignored = || stand(&shelf(&dir), &m.id).unwrap().ignored;
    assert_eq!(ignored(), ["data/ (not compared: 30 files)"]);
    write(at.join("data/5"), "x\n").unwrap();
    write(at.join("data/new"), "new\n").unwrap();
    fs::remove_file(at.join("data/7")).unwrap();
    write(at.join(".env"), "K=2\n").unwrap();
    let both = [".env", "data/ (not compared: 30 files)"];
    assert_eq!(ignored(), both);
    assert!(delete(&shelf(&dir), &m.id, false).unwrap());
    restore(&shelf(&dir), &m.id).unwrap();
    assert_eq!(read(at.join("data/5")), "x\n");
    assert_eq!(read(at.join("data/6")), "6\n");
    assert_eq!(read(at.join(".env")), "K=2\n");
    assert!(!at.join("data/7").exists(), "deleted stays deleted");
    assert_eq!(ignored(), both);
    fs::remove_dir_all(at.join("data")).unwrap();
    assert_eq!(ignored(), [".env"]);
    delete(&shelf(&dir), &m.id, false).unwrap();
    restore(&shelf(&dir), &m.id).unwrap();
    assert!(!at.join("data/6").exists(), "the whole folder too");
    // One that grew in the copy.
    LOOKED.with(|l| l.set(40));
    let mut a = ask("2", true);
    a.files = [".env", "data"].map(String::from).into();
    let m = make(&dir, &shelf(&dir), &a, &GO).unwrap();
    let ignored = || stand(&shelf(&dir), &m.id).unwrap().ignored;
    assert_eq!(ignored(), [""; 0]);
    for n in 0..1100 {
        write(Path::new(&m.path).join(format!("data/n{n}")), "n\n").unwrap();
    }
    assert_eq!(ignored(), ["data/ (not compared: 1,130 files)"]);
}

#[test]
fn a_refusal_after_the_folder_was_changed_is_none() {
    // Git can't write into the copy's store any more, or nothing can be noted.
    for what in ["objects", "state.new"] {
        let (_t, dir) = repo();
        let (id, at) = copy(&dir, "1", true);
        write(at.join("a.txt"), "ONE\n").unwrap();
        let bad = copies(&shelf(&dir)).join(&id).join(what);
        let away = bad.with_file_name("away");
        let (b, a) = (bad.clone(), away.clone());
        let lie = move |s: &str| {
            if s == "brought" {
                let _ = fs::rename(&b, &a);
                match what {
                    "objects" => write(&b, "in the way").unwrap(),
                    _ => create_dir_all(b.join("x")).unwrap(),
                }
            }
            true
        };
        let r = hooked(lie, || bring(&shelf(&dir), &id, (&store(&dir), "u1")));
        assert_eq!(r, Ok(Brought::Done(1)), "{what}");
        assert_eq!(read(dir.join("a.txt")), "ONE\n");
        let gone = fs::remove_file(&bad).or_else(|_| fs::remove_dir_all(&bad));
        gone.unwrap();
        let _ = fs::rename(&away, &bad);
        assert_eq!(stand(&shelf(&dir), &id).unwrap().changed, 0, "{what}");
        write(dir.join("a.txt"), "user\n").unwrap();
        assert_eq!(back(&dir, &id, "u2"), Brought::Nothing, "{what}");
        write(dir.join("a.txt"), "ONE\n").unwrap();
        let undone = undo::redo(&store(&dir), "u1", "u3").unwrap();
        assert_eq!(undone, Outcome::Done);
        assert_eq!(stand(&shelf(&dir), &id).unwrap().changed, 1);
    }
}

#[test]
fn cut_off_while_the_folder_was_changed() {
    let (_t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    write(at.join("a.txt"), "ONE\n").unwrap();
    let changed = || stand(&shelf(&dir), &id).unwrap().changed;
    let cut = |at: &'static str, key: &str| {
        let r = hooked(
            move |s| s != at,
            || bring(&shelf(&dir), &id, (&store(&dir), key)),
        );
        assert_eq!(r, Err(CRASH.to_string()));
    };
    cut("brought", "u1");
    assert!(undo::is_done(&store(&dir), "u1").unwrap());
    // Taken back at once: it is the copy's work again.
    let undone = undo::redo(&store(&dir), "u1", "u2").unwrap();
    assert_eq!(undone, Outcome::Done);
    assert_eq!(changed(), 1);
    cut("brought", "u3");
    assert_eq!(changed(), 0, "seen by who looks next");
    // Nothing was done yet: nothing is taken for brought.
    write(at.join("b.txt"), "B\n").unwrap();
    cut("bringing", "u4");
    assert_eq!(changed(), 1);
    assert_eq!(back(&dir, &id, "u5"), Brought::Done(1));
}

/// Other content, and the time as it was: what a program leaves that puts it
/// back, or that writes through a map of the file on Windows.
fn same_time(at: &Path, new: &str) {
    let was = fs::metadata(at).unwrap();
    assert_eq!(was.len(), new.len() as u64);
    write(at, new).unwrap();
    let f = File::options().write(true).open(at).unwrap();
    f.set_modified(was.modified().unwrap()).unwrap();
}

#[test]
fn the_time_of_a_file_is_not_believed() {
    let (_t, dir) = repo();
    write(dir.join(".gitignore"), "data/\n.env\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "i"]);
    write(dir.join(".env"), "K=OLD\n").unwrap();
    create_dir_all(dir.join("data/in")).unwrap();
    write(dir.join("data/in/a"), "OLD!").unwrap();
    write(dir.join("data/b"), "OLD!").unwrap();
    let big = vec![b'o'; LARGE as usize + 1];
    write(dir.join("data/big"), &big).unwrap();
    let mut a = ask("1", true);
    a.files = ["data", ".env"].map(String::from).into();
    let m = make(&dir, &shelf(&dir), &a, &GO).unwrap();
    let at = PathBuf::from(&m.path);
    let ignored = || stand(&shelf(&dir), &m.id).unwrap().ignored;
    assert_eq!(ignored(), ["data/big (not compared)"]);
    same_time(&at.join(".env"), "K=NEW\n");
    same_time(&at.join("data/in/a"), "NEW!");
    let new = String::from_utf8(big).unwrap().replacen('o', "N", 1);
    same_time(&at.join("data/big"), &new);
    let all = [".env", "data/big (not compared)", "data/in/a"];
    assert_eq!(ignored(), all);
    assert!(delete(&shelf(&dir), &m.id, false).unwrap());
    restore(&shelf(&dir), &m.id).unwrap();
    assert_eq!(read(at.join(".env")), "K=NEW\n");
    assert_eq!(read(at.join("data/in/a")), "NEW!");
    assert!(read(at.join("data/big")) == new);
    assert_eq!(ignored(), all, "it still says so");
}

#[test]
fn work_is_brought_while_the_hours_change() {
    use crate::shelf::LATER;
    let (_t, dir) = repo();
    let (id, at) = copy(&dir, "1", true);
    write(at.join("a.txt"), "ONE\n").unwrap();
    // The copy is looked at in a thread of its own, a turn earlier.
    LATER.with(|l| l.set(1));
    let r = bring(&shelf(&dir), &id, (&store(&dir), "u1"));
    LATER.with(|l| l.set(0));
    assert_eq!(r, Ok(Brought::Done(1)));
    assert_eq!(read(dir.join("a.txt")), "ONE\n");
}
