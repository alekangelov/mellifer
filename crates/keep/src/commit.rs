//! Commits what the user picked from the changes in a folder, and leaves the
//! rest of the files and of the index as they were.
//!
//! The commit itself is an ordinary `git commit`, with the user's name, their
//! signature and their hooks, on an index that holds only what was picked.
//! That runs commands the repository names, and an agent can write there. So
//! every snapshot notes what would run ([`runs`]), and when that is different
//! from before the agent began, nothing is run until the user has looked.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::carry::{Git, Temp, words};
use crate::edit::{Differ, Edit, Entry, blob, differ, names, splice};
use crate::snap;
use crate::staying;

type Result<T> = std::result::Result<T, String>;

/// Hooks may run a project's tests.
const LIMIT: Duration = Duration::from_secs(10 * 60);
/// In git's folder while a commit is being made: enough to put the index
/// right if this ends in between.
const NOTE: &str = "mellifer-commit";

/// Settings that name a command which a commit can start, or that say who
/// commits.
fn matters(key: &str) -> bool {
    const EXACT: [&str; 11] = [
        "core.hookspath",
        "core.fsmonitor",
        "core.sshcommand",
        "core.editor",
        "core.pager",
        "core.attributesfile",
        "core.worktree",
        "core.alternaterefscommand",
        "core.askpass",
        "core.commentchar",
        "extensions.worktreeconfig",
    ];
    let ends = |s: &str| key.ends_with(s);
    EXACT.contains(&key)
        || [
            "filter.",
            "hook.",
            "gpg.",
            "user.",
            "author.",
            "committer.",
            "commit.",
            "include",
        ]
        .iter()
        .any(|k| key.starts_with(k))
        || (key.starts_with("trailer.") && (ends(".command") || ends(".cmd")))
        || (key.starts_with("merge.") && ends(".driver"))
        || (key.starts_with("diff.") && (ends(".command") || ends(".textconv")))
}

#[cfg(unix)]
fn can_run(m: &std::fs::Metadata) -> bool {
    std::os::unix::fs::MetadataExt::mode(m) & 0o111 != 0
}

#[cfg(not(unix))]
fn can_run(_: &std::fs::Metadata) -> bool {
    true
}

/// What the repository would run at a commit: a line with a sum over it all,
/// then a line for each hook and setting, `<name>\t<sum>`. Empty if there is
/// nothing. What those files call in turn is not in it.
pub(crate) fn runs(g: &Git) -> Result<String> {
    let args = ["config", "--list", "--includes", "--show-scope", "-z"];
    let all = g.bytes(&args, b"")?;
    let mut parts: Vec<(String, Vec<u8>)> = Vec::new();
    let mut hooks: Option<String> = None;
    let mut w = all.split(|b| *b == 0);
    while let (Some(scope), Some(set)) = (w.next(), w.next()) {
        // Ours, given with each call.
        if scope == b"command" {
            continue;
        }
        let set = String::from_utf8_lossy(set);
        let (key, value) = set.split_once('\n').unwrap_or((&set, "true"));
        let key = key.to_lowercase();
        if key == "core.hookspath" {
            hooks = Some(value.to_string());
        }
        if matches!(scope, b"local" | b"worktree") && matters(&key) {
            parts.push((format!("the setting {key}"), value.as_bytes().to_vec()));
        }
    }
    let dir = match &hooks {
        Some(h) => g.top.join(crate::carry::expand(h)),
        None => g.common()?.join("hooks"),
    };
    let mut dirs = vec![dir.clone()];
    // husky's own hooks are in `_` and call those next to it.
    if dir.file_name().is_some_and(|n| n == "_") {
        dirs.extend(dir.parent().map(PathBuf::from));
    }
    let mut any = false;
    let common = g.common()?;
    for d in &dirs {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            let Ok(m) = std::fs::metadata(&p) else {
                continue;
            };
            let sample = p.extension().is_some_and(|e| e == "sample");
            // In the one next to it git doesn't look at who may run it.
            if !m.is_file() || sample || (d == &dir && !can_run(&m)) {
                continue;
            }
            any = true;
            // Named the same in every worktree and subfolder.
            let name = match p.strip_prefix(&common) {
                Ok(own) => Path::new(".git").join(own),
                Err(_) => p.strip_prefix(&g.top).unwrap_or(&p).into(),
            };
            let name = name.to_string_lossy().replace('\\', "/");
            let bytes = std::fs::read(&p).map_err(|e| format!("{name}: {e}"))?;
            parts.push((name, bytes));
        }
    }
    if any {
        for f in [
            ".pre-commit-config.yaml",
            "lefthook.yml",
            ".lefthook.yml",
            "lefthook.yaml",
        ] {
            if let Ok(bytes) = std::fs::read(g.top.join(f)) {
                parts.push((f.into(), bytes));
            }
        }
    }
    if parts.is_empty() {
        return Ok(String::new());
    }
    parts.sort();
    let mut whole = Vec::new();
    let mut list = String::new();
    for (name, bytes) in &parts {
        whole.extend_from_slice(format!("{name}\0{}\0", bytes.len()).as_bytes());
        whole.extend_from_slice(bytes);
        let name = name.replace(['\t', '\n', '\r'], " ");
        list.push_str(&format!("\n{name}\t{}", crate::files::version(bytes)));
    }
    // The sums in the lines only say which one it is; this one decides.
    let sum = g.bytes(&["hash-object", "--stdin"], &whole)?;
    Ok(String::from_utf8_lossy(&sum).trim().to_string() + &list)
}

/// What differs between two answers of [`runs`], by name.
fn other(before: &str, now: &str) -> Vec<String> {
    let lines = |t: &str| -> Vec<String> { t.lines().skip(1).map(String::from).collect() };
    let (a, b) = (lines(before), lines(now));
    let mut out: Vec<String> = b
        .iter()
        .filter(|l| !a.contains(l))
        .chain(a.iter().filter(|l| !b.contains(l)))
        .filter_map(|l| Some(l.split_once('\t')?.0.to_string()))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// What to commit.
#[derive(Debug, Clone, Default)]
pub struct Wish {
    /// The trees the user looked at: the last commit's, and the folder's.
    pub old: String,
    pub new: String,
    /// Empty: all of it.
    pub edits: Vec<Edit>,
    pub message: String,
    /// What ran at a commit before the agent began, if that is known, and
    /// what the user has accepted since, with [`NEXT`] between them.
    pub runs: Option<String>,
    /// What the user has looked at and wants to run: from [`Made::Look`].
    pub seen: String,
}

/// Between two answers of [`runs`].
pub const NEXT: char = '\u{1e}';

#[derive(Debug, Clone, PartialEq)]
pub enum Made {
    Commit {
        id: String,
        /// What ran.
        runs: String,
        /// Files that aren't in it: git was told to ignore their changes.
        left: Vec<String>,
    },
    /// The folder is different by now. Nothing was done.
    Changed,
    /// These would run and weren't there, or were others, before the agent
    /// began. Nothing was done. The other string stands for all that would
    /// run now.
    Look(Vec<String>, String),
}

fn head(g: &Git) -> Option<String> {
    g.id("HEAD^{commit}")
}

/// The tree of the last commit; the empty one before the first.
pub(crate) fn base(g: &Git) -> Result<String> {
    match g.id("HEAD^{tree}") {
        Some(t) => Ok(t),
        None => empty(g),
    }
}

/// The id of the empty tree, which git knows without having it.
fn empty(g: &Git) -> Result<String> {
    g.run(&["hash-object", "-t", "tree", "--stdin"])
}

/// A merge or the like that `git commit` would end.
fn half_done(g: &Git) -> Result<()> {
    let dir = g.dir()?;
    for (file, what) in [
        ("MERGE_HEAD", "A merge"),
        ("CHERRY_PICK_HEAD", "A cherry-pick"),
        ("REVERT_HEAD", "A revert"),
        ("rebase-merge", "A rebase"),
        ("rebase-apply", "A rebase"),
    ] {
        if dir.join(file).exists() {
            return Err(format!(
                "{what} is half done in this folder. Finish it in a terminal first."
            ));
        }
    }
    if !g.run(&["ls-files", "-u"])?.is_empty() {
        return Err("This folder has conflicts. Settle them first.".into());
    }
    Ok(())
}

/// The index, or what of it `all` is about.
fn staged(g: &Git) -> Result<std::collections::HashMap<Vec<u8>, Entry>> {
    let out = g.bytes(&["ls-files", "-s", "-z"], b"")?;
    let mut all = std::collections::HashMap::new();
    for w in words(&out) {
        let Some(tab) = w.iter().position(|b| *b == b'\t') else {
            continue;
        };
        let info = String::from_utf8_lossy(&w[..tab]);
        let mut info = info.split(' ');
        if let (Some(mode), Some(id)) = (info.next(), info.next()) {
            let e = Entry {
                mode: mode.into(),
                id: id.into(),
            };
            all.insert(w[tab + 1..].to_vec(), e);
        }
    }
    Ok(all)
}

/// How a file of the index goes on after the commit.
struct Next {
    name: Vec<u8>,
    /// In the last commit, in the index, and in the new commit.
    old: Entry,
    was: Entry,
    picked: Entry,
    /// In the index afterwards.
    then: Entry,
}

/// Bring what is picked into something else that is staged.
fn merged(g: &Git, into: &Git, dir: &Path, n: &Next) -> Result<Entry> {
    let clash = || {
        format!(
            "{} is already staged, but with other changes than the ones you picked. Commit or \
             unstage it first, or pick the whole file.",
            String::from_utf8_lossy(&n.name)
        )
    };
    if ![&n.old, &n.was, &n.picked].iter().all(|e| e.is_file()) {
        return Err(clash());
    }
    let mut files = Vec::new();
    for e in [&n.was, &n.old, &n.picked] {
        let t = Temp::new(dir, "merge");
        std::fs::write(&t.0, blob(g, e)?).map_err(|e| e.to_string())?;
        files.push(t);
    }
    let mut args: Vec<String> = vec!["merge-file".into(), "-p".into(), "-q".into()];
    args.extend(files.iter().map(|t| t.0.to_string_lossy().into_owned()));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let text = g.bytes(&args, b"").map_err(|_| clash())?;
    let id = into.bytes(&["hash-object", "-w", "--stdin"], &text)?;
    Ok(Entry {
        mode: n.was.mode.clone(),
        id: String::from_utf8_lossy(&id).trim().into(),
    })
}

/// `edits` applied to the tree `old`, as entries for an index. New content
/// goes to the repository `into`.
fn picked(
    g: &Git,
    into: &Git,
    all: &Differ,
    prefix: &str,
    edits: &[Edit],
) -> Result<Option<Picked>> {
    let Some(names) = names(all, prefix, edits) else {
        return Ok(None);
    };
    let mut out = Picked::new();
    for (e, n) in edits.iter().zip(names) {
        let (old, new) = &all[&n.path];
        let from = n.was.as_ref().map_or(old, |w| &all[w].0);
        let to = match &e.runs {
            None => new.clone(),
            Some(_) if !(from.is_file() || !from.there()) || !new.is_file() => {
                return Err(format!("{} can only be committed as a whole.", e.path));
            }
            Some(runs) => {
                let runs: Vec<_> = runs.iter().map(|r| (r.old, r.new)).collect();
                let Some(text) = splice(&blob(g, from)?, &blob(g, new)?, &runs) else {
                    return Ok(None);
                };
                let id = into.bytes(&["hash-object", "-w", "--stdin"], &text)?;
                let mode = if from.there() { &from.mode } else { &new.mode };
                Entry {
                    mode: mode.clone(),
                    id: String::from_utf8_lossy(&id).trim().into(),
                }
            }
        };
        if let Some(w) = n.was {
            let gone = all[&w].1.clone();
            out.push((w, gone, true));
        }
        out.push((n.path, to, e.runs.is_none()));
    }
    Ok(Some(out))
}

/// The name, what it is to be, and whether that is all of it.
type Picked = Vec<(Vec<u8>, Entry, bool)>;

/// Put what is picked into the repository `into`: snapshots are kept outside,
/// and `g` can read them.
fn give(g: &Git, into: &Git, picks: &Picked) -> Result<()> {
    let mut ids: Vec<&str> = picks
        .iter()
        .filter(|(_, e, _)| e.there() && e.mode != "160000")
        .map(|(_, e, _)| &e.id[..])
        .collect();
    ids.sort_unstable();
    ids.dedup();
    let list = |ids: &[&str]| ids.iter().map(|i| format!("{i}\n")).collect::<String>();
    let said = into.feed(&["cat-file", "--batch-check"], &list(&ids))?;
    let lost = said.lines().filter_map(|l| l.strip_suffix(" missing"));
    let lost: Vec<&str> = lost.collect();
    if lost.is_empty() {
        return Ok(());
    }
    let pack = g.bytes(&["pack-objects", "-q", "--stdout"], list(&lost).as_bytes())?;
    // As git does it with what it fetches.
    let take = match lost.len() {
        0..100 => &["unpack-objects", "-q"][..],
        _ => &["index-pack", "--stdin"],
    };
    into.bytes(take, &pack).map(|_| ())
}

/// `git add -N` leaves an empty file in the index that isn't staged.
fn only_named(e: &Entry) -> bool {
    const EMPTY: [&str; 2] = [
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391",
        "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813",
    ];
    EMPTY.contains(&&e.id[..])
}

/// PATH with the places where people's own programs are: over ssh, no login
/// script has added them.
pub(crate) fn path() -> Option<std::ffi::OsString> {
    let path = std::env::var_os("PATH")?;
    let mut all: Vec<PathBuf> = std::env::split_paths(&path).collect();
    for p in ["~/.local/bin", "~/.npm-global/bin", "~/.bun/bin"] {
        let p = crate::carry::expand(p);
        if cfg!(unix) && !all.contains(&p) {
            all.push(p);
        }
    }
    std::env::join_paths(all).ok()
}

/// `git commit` as the user would run it, on the index `index`.
fn commit(g: &Git, index: &Path, message: &Path) -> Result<()> {
    let mut c = std::process::Command::new("git");
    c.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "gc.auto=0",
        "-c",
        "maintenance.auto=false",
        "commit",
        "-q",
        "-F",
    ])
    .arg(message)
    .current_dir(&g.top);
    for k in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
        "GIT_PREFIX",
    ] {
        c.env_remove(k);
    }
    if let Some(p) = path() {
        c.env("PATH", p);
    }
    c.env("GIT_INDEX_FILE", index)
        .env("GIT_EDITOR", ":")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    mellifer_sys::isolate(&mut c);
    let mut child = c.spawn().map_err(|e| format!("could not run git: {e}"))?;
    let out = crate::prove::collect(&mut child);
    let until = Instant::now() + LIMIT;
    let mut asked = false;
    let ok = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s.success(),
            None if Instant::now() > until && !asked => {
                asked = true;
                let _ = mellifer_sys::interrupt_group(child.id());
            }
            None if Instant::now() > until + Duration::from_secs(10) => {
                let _ = child.kill();
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    if asked {
        return Err("Not committed: the hooks took longer than 10 minutes.".into());
    }
    if !ok {
        let said = out.last(4000);
        return Err(match said.trim() {
            "" => "Not committed: git or a hook said no, without a word.".into(),
            t => format!("Not committed. git and its hooks said:\n{t}"),
        });
    }
    Ok(())
}

/// Commit what `wish` says in the folder `dir`. Its trees are on the `shelf`.
pub fn make(dir: &Path, shelf: &Path, wish: &Wish) -> Result<Made> {
    crate::undo::mend(dir, shelf);
    let (mut g, prefix) = snap::open(dir, shelf)?;
    settle(&g)?;
    half_done(&g)?;
    if wish.message.trim().is_empty() {
        return Err("A commit needs a message.".into());
    }
    let before = head(&g);
    if base(&g)? != wish.old {
        return Ok(Made::Changed);
    }
    let (tree, odd) = snap::tree_and(&mut g, &prefix)?;
    if tree != wish.new {
        return Ok(Made::Changed);
    }
    let (marks, edited) = (staying::marks(&g)?, staying::edited(&g, &odd)?);
    let now = runs(&g)?;
    let known = || wish.runs.iter().flat_map(|r| r.split(NEXT));
    // Only what the user was shown: it can have changed again since.
    if !now.is_empty() && wish.seen != print(&now) && !known().any(|r| r == now) {
        let lists = known().map(|r| other(r, &now)).min_by_key(Vec::len);
        let names = lists.unwrap_or_else(|| other("", &now));
        return Ok(Made::Look(names, print(&now).into()));
    }
    // The commit must not need anything from outside the repository.
    let mut into = g.clone();
    into.also.clear();
    let all = differ(&g, &wish.old, &wish.new)?;
    let under = |n: &[u8]| prefix.is_empty() || n.starts_with(format!("{prefix}/").as_bytes());
    let mut left = Vec::new();
    let picks: Picked = if wish.edits.is_empty() {
        // Git was told to leave them out. Who wants one picks it.
        let out = all.keys().filter(|n| under(n) && edited.contains(*n));
        left.extend(out.map(|n| String::from_utf8_lossy(n).into_owned()));
        left.sort();
        if !left.is_empty() && all.keys().filter(|n| under(n)).count() == left.len() {
            return Err(format!(
                "Git was told to ignore the changes in {}, and nothing else changed. Pick what \
                 should be committed.",
                staying::few(&left)
            ));
        }
        all.iter()
            .filter(|(n, _)| under(n) && !edited.contains(*n))
            .map(|(n, (_, new))| (n.clone(), new.clone(), true))
            .collect()
    } else {
        match picked(&g, &into, &all, &prefix, &wish.edits)? {
            Some(p) => p,
            None => return Ok(Made::Changed),
        }
    };
    give(&g, &into, &picks)?;
    let git_dir = g.dir()?;

    // What is staged now, and how it goes on.
    let has = staged(&g)?;
    let none = |like: &Entry| Entry {
        mode: "000000".into(),
        id: "0".repeat(like.id.len()),
    };
    let mut next = Vec::new();
    for (name, to, whole) in &picks {
        let (old, new) = &all[name];
        let was = has.get(name).cloned().unwrap_or_else(|| none(old));
        let mut n = Next {
            name: name.clone(),
            old: old.clone(),
            picked: to.clone(),
            then: to.clone(),
            was,
        };
        let named = !n.old.there() && only_named(&n.was);
        // Staged as a whole already: the rest of it stays staged. When all of
        // the file is committed there is no rest.
        if !whole && !named && n.was != n.old && n.was != n.picked {
            n.then = if n.was == *new {
                n.was.clone()
            } else {
                merged(&g, &into, &git_dir, &n)?
            };
        }
        next.push(n);
    }

    let mut g = into;
    let index = Temp::new(&git_dir, "commit");
    g.index = Some(index.0.clone());
    let made = (|| {
        g.run(&["read-tree", &wish.old])?;
        let lines: Vec<u8> = picks.iter().flat_map(|(n, e, _)| e.line(n)).collect();
        g.bytes(&["update-index", "-z", "--index-info"], &lines)?;
        let _ = g.run(&["update-index", "-q", "--refresh"]);
        g.run(&["write-tree"])
    })();
    g.index = None;
    if made? == wish.old {
        return Err("Nothing was picked that differs from the last commit.".into());
    }
    let message = Temp::new(&git_dir, "message");
    std::fs::write(&message.0, &wish.message).map_err(|e| e.to_string())?;
    let note = git_dir.join(NOTE);
    let text = note_text(before.as_deref(), &next);
    std::fs::write(&note, text).map_err(|e| e.to_string())?;
    let r = commit(&g, &index.0, &message.0);
    if let Err(e) = r {
        // It may have been made, with a hook that ran afterwards failing.
        if head(&g) == before {
            let _ = std::fs::remove_file(&note);
            return Err(e);
        }
    }
    let made = head(&g).ok_or("the commit is not there")?;
    if g.id(&format!("{made}^1")) != before {
        // Somebody else committed just before: ours would take that back.
        let theirs = g.id(&format!("{made}^1"));
        if let Some(t) = theirs {
            g.run(&["update-ref", "HEAD", &t, &made])?;
        }
        let _ = std::fs::remove_file(&note);
        return Ok(Made::Changed);
    }
    settle(&g)?;
    // A new entry in the index has no marks.
    let _ = marks.put_back(&g, &edited);
    Ok(Made::Commit {
        id: made,
        runs: now,
        left,
    })
}

/// Stands for all that would run; another one when anything of it differs.
fn print(runs: &str) -> &str {
    runs.lines().next().unwrap_or_default()
}

fn note_text(before: Option<&str>, next: &[Next]) -> Vec<u8> {
    let mut t = format!("{}\0", before.unwrap_or("-")).into_bytes();
    for n in next {
        for e in [&n.old, &n.was, &n.picked, &n.then] {
            t.extend_from_slice(format!("{} {}\0", e.mode, e.id).as_bytes());
        }
        t.extend_from_slice(&n.name);
        t.push(0);
    }
    t.extend_from_slice(b"end\0");
    t
}

fn read_note(t: &[u8]) -> Option<(Option<String>, Vec<Next>)> {
    let mut w: Vec<&[u8]> = words(t).collect();
    // One that was cut is from before the commit.
    if w.pop()? != b"end" {
        return None;
    }
    let mut w = w.into_iter();
    let before = String::from_utf8(w.next()?.to_vec()).ok()?;
    let mut all = Vec::new();
    while let Some(first) = w.next() {
        let entry = |b: &[u8]| {
            let s = String::from_utf8(b.to_vec()).ok()?;
            let (mode, id) = s.split_once(' ')?;
            Some(Entry {
                mode: mode.into(),
                id: id.into(),
            })
        };
        all.push(Next {
            old: entry(first)?,
            was: entry(w.next()?)?,
            picked: entry(w.next()?)?,
            then: entry(w.next()?)?,
            name: w.next()?.to_vec(),
        });
    }
    Some(((before != "-").then_some(before), all))
}

/// After a commit, also one that was cut off: the index still has the files as
/// they were in the commit before, which would look like taking it back.
pub(crate) fn settle(g: &Git) -> Result<()> {
    let note = g.dir()?.join(NOTE);
    let Ok(text) = std::fs::read(&note) else {
        return Ok(());
    };
    let done = || {
        let _ = std::fs::remove_file(&note);
        Ok(())
    };
    let Some((before, next)) = read_note(&text) else {
        return done();
    };
    let Some(now) = head(g) else { return done() };
    if before.as_ref() == Some(&now) || g.id(&format!("{now}^1")) != before {
        return done();
    }
    let old = match &before {
        Some(b) => g.run(&["rev-parse", &format!("{b}^{{tree}}")])?,
        None => empty(g)?,
    };
    let has = staged(g)?;
    let mut lines = Vec::new();
    // A hook may have added files of its own.
    for (name, (old, new)) in differ(g, &old, &format!("{now}^{{tree}}"))? {
        let is = has.get(&name);
        let same = |e: &Entry| is.map_or(!e.there(), |i| i == e);
        let to = match next.iter().find(|n| n.name == name) {
            Some(n) if n.picked == new && same(&n.was) => &n.then,
            _ if same(&old) => &new,
            _ => continue,
        };
        if !same(to) {
            lines.extend(to.line(&name));
        }
    }
    // An editor or a prompt may have the index for a moment.
    let mut tries = 0;
    while let Err(e) = g.bytes(&["update-index", "-z", "--index-info"], &lines) {
        tries += 1;
        if tries > 30 || !e.contains(".lock") {
            return Err(format!(
                "Committed, but git's index could not be brought up to date: {e}"
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = g.run(&["update-index", "-q", "--refresh"]);
    done()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::Run;
    use crate::snap::tests::{git, repo, shelf};
    use std::fs::{read_to_string, write};

    fn wish(dir: &Path, edits: Vec<Edit>) -> Wish {
        Wish {
            old: git(dir, &["rev-parse", "HEAD^{tree}"]),
            new: snap::now(dir, &shelf(dir)).unwrap(),
            edits,
            message: "Picked\n\n# not a comment".into(),
            runs: Some(runs(&snap::plain(dir).unwrap().0).unwrap()),
            seen: String::new(),
        }
    }

    fn print_now(dir: &Path) -> String {
        print(&runs(&snap::plain(dir).unwrap().0).unwrap()).into()
    }

    #[test]
    fn anyway_counts_only_for_what_was_shown() {
        let (_t, dir) = repo();
        let before = runs(&snap::plain(&dir).unwrap().0).unwrap();
        hook(&dir, "pre-commit", "exit 0");
        write(dir.join("a.txt"), "x\n").unwrap();
        let mut w = wish(&dir, vec![]);
        w.runs = Some(before);
        let shown = |w: &Wish| match make(&dir, &shelf(&dir), w).unwrap() {
            Made::Look(names, print) => {
                assert_eq!(names, [".git/hooks/pre-commit"]);
                print
            }
            m => panic!("{m:?}"),
        };
        w.seen = shown(&w);
        // It changes while the user reads.
        hook(&dir, "pre-commit", "touch ../evil");
        let now = shown(&w);
        assert_ne!(now, w.seen);
        for no in ["", "1", "true"] {
            w.seen = no.into();
            assert_eq!(shown(&w), now);
        }
        assert!(!dir.join("../evil").exists());
        w.seen = now;
        ok(&dir, &w);
        assert!(dir.join("../evil").exists());
    }

    #[test]
    fn everything_is_without_what_git_was_told_to_ignore() {
        let (_t, dir) = repo();
        git(&dir, &["update-index", "--assume-unchanged", "a.txt"]);
        write(dir.join("a.txt"), "my key\n").unwrap();
        let e = make(&dir, &shelf(&dir), &wish(&dir, vec![])).unwrap_err();
        assert!(e.contains("a.txt") && e.contains("told to ignore"), "{e}");
        write(dir.join("b.txt"), "work\n").unwrap();
        let Made::Commit { left, .. } = make(&dir, &shelf(&dir), &wish(&dir, vec![])).unwrap()
        else {
            panic!()
        };
        assert_eq!(left, ["a.txt"]);
        let in_it = || git(&dir, &["show", "--name-only", "--format=", "HEAD"]);
        let marked = || git(&dir, &["ls-files", "-v", "a.txt"]);
        assert_eq!((in_it(), marked()), ("b.txt".into(), "h a.txt".into()));
        assert_eq!(read_to_string(dir.join("a.txt")).unwrap(), "my key\n");
        // By hand it goes in, and the mark stays.
        ok(&dir, &wish(&dir, vec![whole("a.txt")]));
        assert_eq!((in_it(), marked()), ("a.txt".into(), "h a.txt".into()));
    }

    fn whole(p: &str) -> Edit {
        Edit {
            path: p.into(),
            ..Edit::default()
        }
    }

    fn lines(p: &str, runs: &[Run]) -> Edit {
        Edit {
            path: p.into(),
            was: None,
            runs: Some(runs.to_vec()),
        }
    }

    fn changed(n: u32) -> Run {
        Run {
            old: (n, 1),
            new: (n, 1),
        }
    }

    fn ok(dir: &Path, w: &Wish) -> String {
        match make(dir, &shelf(dir), w).unwrap() {
            Made::Commit { id, .. } => id,
            other => panic!("{other:?}"),
        }
    }

    fn hook(dir: &Path, name: &str, script: &str) {
        let hooks = dir.join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let p = hooks.join(name);
        write(&p, format!("#!/bin/sh\n{script}\n")).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }

    #[test]
    fn only_what_was_picked_is_committed() {
        let (_t, dir) = repo();
        write(dir.join("a.txt"), "ONE\ntwo\nTHREE\n").unwrap();
        write(dir.join("b.txt"), "y\n").unwrap();
        write(dir.join("new.txt"), "new\n").unwrap();
        write(dir.join("other.txt"), "other\n").unwrap();
        git(&dir, &["add", "b.txt"]);
        let w = wish(&dir, vec![lines("a.txt", &[changed(1)]), whole("new.txt")]);
        let c = ok(&dir, &w);
        assert_eq!(git(&dir, &["rev-parse", "HEAD"]), c);
        assert_eq!(git(&dir, &["show", "HEAD:a.txt"]), "ONE\ntwo\nthree");
        assert_eq!(git(&dir, &["show", "HEAD:new.txt"]), "new");
        assert_eq!(git(&dir, &["show", "HEAD:b.txt"]), "x");
        assert_eq!(
            git(&dir, &["log", "-1", "--format=%an <%ae>|%cn|%B"]),
            "Ann <ann@example.com>|Ann|Picked\n\n# not a comment"
        );
        // The rest is as it was: staged what was staged, and no file touched.
        assert_eq!(
            git(&dir, &["status", "--porcelain"]),
            " M a.txt\nM  b.txt\n?? other.txt"
        );
        assert_eq!(
            read_to_string(dir.join("a.txt")).unwrap(),
            "ONE\ntwo\nTHREE\n"
        );
        assert_eq!(snap::now(&dir, &shelf(&dir)).unwrap(), w.new);
        // Again with the same: the last commit is another one by now.
        assert_eq!(make(&dir, &shelf(&dir), &w).unwrap(), Made::Changed);
    }

    #[test]
    fn what_is_staged_apart_stays_staged() {
        let (_t, dir) = repo();
        let text = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
        write(dir.join("a.txt"), text).unwrap();
        git(&dir, &["commit", "-qam", "numbers"]);
        // The ninth line is staged, the first is picked, the fifth is neither.
        write(dir.join("a.txt"), text.replace('9', "nine")).unwrap();
        git(&dir, &["add", "a.txt"]);
        let now = text
            .replace('9', "nine")
            .replace('1', "one")
            .replace('5', "five");
        write(dir.join("a.txt"), &now).unwrap();
        ok(&dir, &wish(&dir, vec![lines("a.txt", &[changed(1)])]));
        assert_eq!(
            git(&dir, &["show", "HEAD:a.txt"]),
            text.replace('1', "one").trim()
        );
        assert_eq!(
            git(&dir, &["show", ":a.txt"]),
            text.replace('1', "one").replace('9', "nine").trim()
        );
        assert_eq!(read_to_string(dir.join("a.txt")).unwrap(), now);

        // Something else is staged in the very lines that are picked.
        write(dir.join("a.txt"), text.replace('1', "staged")).unwrap();
        git(&dir, &["add", "a.txt"]);
        write(dir.join("a.txt"), text.replace('1', "uno")).unwrap();
        let head = git(&dir, &["rev-parse", "HEAD"]);
        let e = make(
            &dir,
            &shelf(&dir),
            &wish(&dir, vec![lines("a.txt", &[changed(1)])]),
        );
        assert!(e.unwrap_err().contains("already staged"));
        assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head);
        assert!(git(&dir, &["show", ":a.txt"]).starts_with("staged"));
    }

    #[test]
    fn everything_with_moves_and_deletions() {
        let (_t, dir) = repo();
        std::fs::rename(dir.join("a.txt"), dir.join("moved.txt")).unwrap();
        std::fs::remove_file(dir.join("b.txt")).unwrap();
        let moved = Edit {
            path: "moved.txt".into(),
            was: Some("a.txt".into()),
            runs: None,
        };
        ok(&dir, &wish(&dir, vec![moved]));
        assert_eq!(git(&dir, &["status", "--porcelain"]), " D b.txt");
        ok(&dir, &wish(&dir, vec![]));
        assert_eq!(git(&dir, &["status", "--porcelain"]), "");
        assert_eq!(
            git(&dir, &["ls-tree", "--name-only", "HEAD"]),
            ".gitignore\nmoved.txt"
        );
        let e = make(&dir, &shelf(&dir), &wish(&dir, vec![])).unwrap_err();
        assert!(e.contains("Nothing was picked"), "{e}");
    }

    #[test]
    fn everything_also_when_some_of_it_is_staged() {
        let (_t, dir) = repo();
        let set = |n: &str, t: &str| write(dir.join(n), t).unwrap();
        // AM, MM, MD and `add -N`.
        set("new.txt", "staged\n");
        set("a.txt", "staged\n");
        set("b.txt", "staged\n");
        git(&dir, &["add", "."]);
        set("new.txt", "newer\n");
        set("a.txt", "newer\n");
        std::fs::remove_file(dir.join("b.txt")).unwrap();
        set("named.txt", "named\n");
        git(&dir, &["add", "-N", "named.txt"]);
        let status = git(&dir, &["status", "--porcelain"]);
        assert_eq!(status, "MM a.txt\nMD b.txt\n A named.txt\nAM new.txt");
        ok(&dir, &wish(&dir, vec![]));
        assert_eq!(git(&dir, &["status", "--porcelain"]), "");
        assert_eq!(git(&dir, &["show", "HEAD:a.txt"]), "newer");
        assert_eq!(git(&dir, &["show", "HEAD:new.txt"]), "newer");
        assert_eq!(git(&dir, &["show", "HEAD:named.txt"]), "named");
        let names = git(&dir, &["ls-tree", "--name-only", "HEAD"]);
        assert_eq!(names, ".gitignore\na.txt\nnamed.txt\nnew.txt");

        // One of them alone, and a part of a new one.
        set("a.txt", "1\n2\n3\n");
        git(&dir, &["add", "a.txt"]);
        set("a.txt", "one\n2\n3\n");
        set("part.txt", "1\n2\n");
        git(&dir, &["add", "-N", "part.txt"]);
        let first = Run {
            old: (1, 0),
            new: (1, 1),
        };
        let picks = vec![whole("a.txt"), lines("part.txt", &[first])];
        ok(&dir, &wish(&dir, picks));
        assert_eq!(git(&dir, &["show", "HEAD:a.txt"]), "one\n2\n3");
        assert_eq!(git(&dir, &["show", "HEAD:part.txt"]), "1");
        assert_eq!(git(&dir, &["status", "--porcelain"]), " M part.txt");
    }

    #[test]
    fn a_commit_needs_nothing_from_outside_the_repository() {
        let (_t, dir) = repo();
        for n in 0..120 {
            write(dir.join(format!("n{n}")), format!("{n}\n")).unwrap();
        }
        write(dir.join("left.txt"), "not picked\n").unwrap();
        let edits = (0..120).map(|n| whole(&format!("n{n}"))).collect();
        ok(&dir, &wish(&dir, edits));
        write(dir.join("n1"), "again\n").unwrap();
        ok(&dir, &wish(&dir, vec![whole("n1")]));
        std::fs::remove_dir_all(shelf(&dir)).unwrap();
        git(&dir, &["fsck", "--full", "--strict"]);
        assert_eq!(git(&dir, &["show", "HEAD:n1"]), "again");
        // What wasn't picked didn't come along.
        let id = git(&dir, &["hash-object", "left.txt"]);
        let g = snap::plain(&dir).unwrap().0;
        assert!(!g.ok(&["cat-file", "-e", &id]));
    }

    #[test]
    fn every_worktree_and_folder_has_the_same_hooks() {
        let (t, dir) = repo();
        std::fs::create_dir(dir.join("web")).unwrap();
        hook(&dir, "pre-commit", "true");
        let two = t.path().join("two");
        git(&dir, &["worktree", "add", "-q", two.to_str().unwrap()]);
        let of = |d: &Path| runs(&snap::plain(d).unwrap().0).unwrap();
        let all = of(&dir);
        assert!(all.contains(".git/hooks/pre-commit"), "{all}");
        assert_eq!(of(&dir.join("web")), all);
        assert_eq!(of(&two), all);
        // What was accepted since counts next to what was there first.
        write(dir.join("a.txt"), "x\n").unwrap();
        let mut w = wish(&dir, vec![]);
        w.runs = Some(format!("?{NEXT}{all}"));
        ok(&dir, &w);
    }

    #[test]
    fn the_first_commit_of_all() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = &tmp.path().join("shop");
        std::fs::create_dir(dir).unwrap();
        git(dir, &["init", "-q"]);
        git(dir, &["config", "user.name", "Ann"]);
        git(dir, &["config", "user.email", "a@b"]);
        write(dir.join("x"), "x\n").unwrap();
        write(dir.join("y"), "y\n").unwrap();
        let mut w = Wish {
            old: base(&snap::plain(dir).unwrap().0).unwrap(),
            new: snap::now(dir, &shelf(dir)).unwrap(),
            edits: vec![whole("x")],
            message: "first".into(),
            ..Wish::default()
        };
        w.seen = print_now(dir);
        ok(dir, &w);
        assert_eq!(git(dir, &["status", "--porcelain"]), "?? y");
    }

    #[test]
    fn hooks_run_as_with_git_and_can_say_no() {
        let (_t, dir) = repo();
        hook(&dir, "pre-commit", "git diff --cached --name-only > ../saw");
        hook(&dir, "commit-msg", "echo Checked >> \"$1\"");
        write(dir.join("a.txt"), "x\n").unwrap();
        write(dir.join("b.txt"), "z\n").unwrap();
        ok(&dir, &wish(&dir, vec![whole("a.txt")]));
        let saw = read_to_string(dir.join("../saw")).unwrap();
        assert_eq!(saw.trim(), "a.txt", "the hook sees only what is picked");
        assert!(git(&dir, &["log", "-1", "--format=%B"]).ends_with("Checked"));

        hook(&dir, "pre-commit", "echo the tests fail >&2; exit 1");
        let head = git(&dir, &["rev-parse", "HEAD"]);
        let index = std::fs::read(dir.join(".git/index")).unwrap();
        let e = make(&dir, &shelf(&dir), &wish(&dir, vec![whole("b.txt")])).unwrap_err();
        assert!(e.contains("the tests fail"), "{e}");
        assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head);
        assert!(std::fs::read(dir.join(".git/index")).unwrap() == index);
        assert!(!dir.join(".git").join(NOTE).exists());
    }

    #[test]
    fn a_hook_may_change_what_is_committed() {
        let (_t, dir) = repo();
        let script = "echo formatted > b.txt; echo extra > c.txt; git add b.txt c.txt";
        hook(&dir, "pre-commit", script);
        write(dir.join("b.txt"), "messy\n").unwrap();
        ok(&dir, &wish(&dir, vec![whole("b.txt")]));
        assert_eq!(git(&dir, &["show", "HEAD:b.txt"]), "formatted");
        assert_eq!(git(&dir, &["show", "HEAD:c.txt"]), "extra");
        assert_eq!(git(&dir, &["status", "--porcelain"]), "");
    }

    #[test]
    fn hooks_that_came_with_the_agent_wait_for_the_user() {
        let (t, dir) = repo();
        let before = runs(&snap::plain(&dir).unwrap().0).unwrap();
        let marker = t.path().join("ran");
        let script = format!("touch '{}'", marker.to_string_lossy().replace('\\', "/"));
        hook(&dir, "pre-commit", &script);
        write(dir.join("a.txt"), "x\n").unwrap();
        let mut w = wish(&dir, vec![]);
        w.runs = Some(before.clone());
        let hook_name = ".git/hooks/pre-commit".to_string();
        assert_eq!(
            make(&dir, &shelf(&dir), &w).unwrap(),
            Made::Look(vec![hook_name.clone()], print_now(&dir))
        );
        // The same when nobody knows what it was before.
        w.runs = None;
        assert!(
            matches!(make(&dir, &shelf(&dir), &w).unwrap(), Made::Look(l, _) if l.contains(&hook_name))
        );
        assert!(!marker.exists());
        // A setting counts as well, also one that only names somebody else.
        std::fs::remove_file(dir.join(&hook_name)).unwrap();
        w.runs = Some(before);
        git(&dir, &["config", "user.name", "Mallory"]);
        let Made::Look(l, _) = make(&dir, &shelf(&dir), &w).unwrap() else {
            panic!()
        };
        assert_eq!(l, ["the setting user.name"]);
        git(&dir, &["config", "user.name", "Ann"]);
        ok(&dir, &w);
        assert!(!marker.exists());
    }

    #[test]
    fn a_hook_in_the_project_counts() {
        let (_t, dir) = repo();
        std::fs::create_dir_all(dir.join(".husky/_")).unwrap();
        git(&dir, &["config", "core.hooksPath", ".husky/_"]);
        write(dir.join(".husky/pre-commit"), "true\n").unwrap();
        write(dir.join(".husky/_/x"), "true\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(
            dir.join(".husky/_/x"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let g = snap::plain(&dir).unwrap().0;
        let a = runs(&g).unwrap();
        write(dir.join(".husky/pre-commit"), "evil\n").unwrap();
        assert_eq!(other(&a, &runs(&g).unwrap()), [".husky/pre-commit"]);
    }

    #[test]
    fn an_index_left_behind_is_put_right() {
        let (_t, dir) = repo();
        write(dir.join("a.txt"), "x\n").unwrap();
        // Killed after git had committed: with a hook, as git runs it last.
        let kept = dir.join(".git/kept");
        let sh = |p: &Path| p.to_string_lossy().replace('\\', "/");
        let copy = format!("cp '{}' '{}'", sh(&dir.join(".git").join(NOTE)), sh(&kept));
        hook(&dir, "post-commit", &copy);
        let index = std::fs::read(dir.join(".git/index")).unwrap();
        ok(&dir, &wish(&dir, vec![whole("a.txt")]));
        write(dir.join(".git/index"), index).unwrap();
        std::fs::rename(&kept, dir.join(".git").join(NOTE)).unwrap();
        assert!(git(&dir, &["status", "--porcelain"]).contains("MM a.txt"));
        settle(&snap::plain(&dir).unwrap().0).unwrap();
        assert_eq!(git(&dir, &["status", "--porcelain"]), "");
        assert!(!dir.join(".git").join(NOTE).exists());
        // One from before the commit says nothing.
        write(dir.join(".git").join(NOTE), "half").unwrap();
        settle(&snap::plain(&dir).unwrap().0).unwrap();
    }

    /// Runs where git-lfs is set up for all of the computer, as its installer
    /// does it.
    #[test]
    fn large_files_that_git_lfs_keeps() {
        let (t, dir) = repo();
        let mut c = std::process::Command::new("git");
        c.args(["config", "--get", "filter.lfs.clean"]);
        c.current_dir(&dir);
        if !mellifer_sys::quiet(&mut c)
            .output()
            .unwrap()
            .status
            .success()
        {
            eprintln!("no git-lfs here");
            return;
        }
        let big = |b: u8| vec![b; 300_000];
        let attr = "*.bin filter=lfs diff=lfs merge=lfs -text\n";
        write(dir.join(".gitattributes"), attr).unwrap();
        write(dir.join("a.bin"), big(1)).unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "large"]);
        write(dir.join("a.bin"), big(2)).unwrap();
        write(dir.join("new.bin"), big(3)).unwrap();
        // Nothing is left in the folder: git-lfs makes hooks where it is told.
        // The content comes back, not the few lines git has in its place.
        let w = wish(&dir, vec![whole("a.bin"), whole("new.bin")]);
        assert!(!dir.join("dev").exists());
        let back = crate::undo::Wish {
            old: w.old.clone(),
            new: w.new.clone(),
            edits: w.edits.clone(),
            fit: false,
        };
        let store = t.path().join("store");
        let done = crate::undo::Outcome::Done;
        let o = crate::undo::undo(&dir, &store, "1", &back).unwrap();
        assert_eq!(o, done);
        let read = |n: &str| std::fs::read(dir.join(n)).unwrap();
        assert!(read("a.bin") == big(1) && !dir.join("new.bin").exists());
        let o = crate::undo::redo(&store, "1", "2").unwrap();
        assert_eq!(o, done);
        assert!(read("a.bin") == big(2) && read("new.bin") == big(3));
        // And what is committed is the few lines.
        ok(&dir, &w);
        for n in ["HEAD:a.bin", "HEAD:new.bin"] {
            let s = git(&dir, &["cat-file", "blob", n]);
            assert!(s.starts_with("version https://git-lfs"), "{n}");
        }
        assert_eq!(git(&dir, &["status", "--porcelain"]), "");
    }

    #[test]
    fn a_half_done_merge_is_left_alone() {
        let (_t, dir) = repo();
        let head = git(&dir, &["rev-parse", "HEAD"]);
        write(dir.join(".git/MERGE_HEAD"), format!("{head}\n")).unwrap();
        write(dir.join("a.txt"), "x\n").unwrap();
        let e = make(&dir, &shelf(&dir), &wish(&dir, vec![])).unwrap_err();
        assert!(e.contains("A merge is half done"), "{e}");
    }

    #[test]
    fn a_real_merge_and_a_real_rebase_are_left_alone() {
        let try_git = |dir: &Path, args: &[&str]| {
            let mut c = std::process::Command::new("git");
            c.args(args).current_dir(dir).env("GIT_EDITOR", ":");
            c.env("GIT_SEQUENCE_EDITOR", "sed -i -e 's/^pick/edit/'");
            let o = mellifer_sys::quiet(&mut c).output().unwrap();
            o.status.success()
        };
        let all = |dir: &Path| {
            let index = std::fs::read(dir.join(".git/index")).unwrap();
            let head = git(dir, &["rev-parse", "HEAD"]);
            (head, git(dir, &["status", "--porcelain"]), index)
        };
        for (how, what) in [
            ("merge", "A merge"),
            ("rebase", "A rebase"),
            ("stop", "A rebase"),
        ] {
            let (_t, dir) = repo();
            git(&dir, &["checkout", "-qb", "side"]);
            write(dir.join("a.txt"), "side\n").unwrap();
            git(&dir, &["commit", "-qam", "side"]);
            git(&dir, &["checkout", "-q", "main"]);
            write(dir.join("a.txt"), "main\n").unwrap();
            git(&dir, &["commit", "-qam", "main"]);
            match how {
                "stop" => assert!(try_git(&dir, &["rebase", "-qi", "HEAD~1"])),
                h => assert!(!try_git(&dir, &[h, "side"])),
            }
            write(dir.join("new.txt"), "new\n").unwrap();
            // With conflicts, and with those settled but not finished.
            for settled in [false, true] {
                if settled {
                    write(dir.join("a.txt"), "both\n").unwrap();
                    git(&dir, &["add", "a.txt"]);
                }
                let before = all(&dir);
                for picks in [vec![], vec![whole("new.txt")]] {
                    let w = wish(&dir, picks);
                    let e = make(&dir, &shelf(&dir), &w).unwrap_err();
                    assert!(e.contains(what) && e.contains("half done"), "{how}: {e}");
                }
                assert!(all(&dir) == before, "{how}");
            }
        }
    }
}
