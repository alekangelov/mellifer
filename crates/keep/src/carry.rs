//! Carries a folder's work to another computer: its commits and everything
//! that isn't committed yet, in one file.
//!
//! The same code runs on both ends (here in the daemon, there in
//! `mellifer-box`). A *snapshot* is a commit of the folder as it is, made with
//! an index of its own, so what the user has staged stays staged. The other
//! end puts the files there and leaves them uncommitted, as they were.
//!
//! The last snapshot both ends had is remembered outside the repository
//! (`moves.rs`). A folder that changed since is never written over: the work
//! that arrives goes to a branch next to it. Ignored files (`.env`,
//! `node_modules`) are not carried.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::large::{self, Large};
use crate::moves::{self, Moves};
use crate::put;
use crate::room::{END, Room};
use crate::shelf::Shelf;
use crate::starts::{self, Starts};
use crate::staying;

const MAGIC: &str = "mellifer-carry 4";
/// How long a move waits for another one of the same folder.
const WAIT: Duration = Duration::from_secs(60);
/// New files over this are surely not meant to go along.
const MAX_NEW: u64 = 500 << 20;

type Result<T> = std::result::Result<T, String>;

fn io_err(e: io::Error) -> String {
    e.to_string()
}

/// `~` is the home folder.
pub fn expand(dir: &str) -> PathBuf {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    match (dir.strip_prefix('~'), home) {
        (Some(""), Some(h)) => h.into(),
        (Some(rest), Some(h)) if rest.starts_with('/') => PathBuf::from(h).join(&rest[1..]),
        _ => dir.into(),
    }
}

#[derive(Clone)]
pub(crate) struct Git {
    pub(crate) top: PathBuf,
    /// Git's own folder, and the one all worktrees share.
    dirs: Option<(PathBuf, PathBuf)>,
    /// Settings that keep git from running what a config says.
    safe: Vec<(String, String)>,
    /// Filters the repository's own config sets.
    filters: Vec<String>,
    /// Git's own folder, and another one for the files.
    pub(crate) files: Option<(PathBuf, PathBuf)>,
    pub(crate) index: Option<PathBuf>,
    /// Where new objects go; `None`: into the repository.
    pub(crate) own: Option<PathBuf>,
    /// More places with objects, for reading.
    pub(crate) also: Vec<PathBuf>,
    /// Where snapshots of this folder go.
    pub(crate) shelf: Option<Shelf>,
    /// Where on the shelf it wrote last.
    pub(crate) wrote: Option<PathBuf>,
}

/// Runs of git here must never start a command that a repository names: an
/// agent can write there.
const SAFE: [(&str, &str); 9] = [
    // Empty, not `false`: before 2.36 that is the name of a program, and git
    // starts it twice in each call.
    ("core.fsmonitor", ""),
    ("core.hooksPath", mellifer_sys::NO_HOOKS.0),
    ("core.alternateRefsCommand", ":"),
    ("core.sshCommand", "false"),
    ("gc.auto", "0"),
    ("maintenance.auto", "false"),
    ("advice.graftFileDeprecated", "false"),
    ("submodule.recurse", "false"),
    ("fetch.recurseSubmodules", "false"),
];

/// A virus scanner can have a new object of ours open for a moment, and git
/// gives up at once.
fn patient<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let held = |e: &str| {
        e.contains("Permission denied")
            && (e.contains("unable to write") || e.contains("unable to create"))
    };
    let mut wait = std::time::Duration::from_millis(100);
    loop {
        match f() {
            Err(e) if held(&e) && wait.as_millis() < 1000 => {
                std::thread::sleep(wait);
                wait *= 2;
            }
            r => return r,
        }
    }
}

#[cfg(test)]
#[test]
fn a_file_that_a_scanner_holds_is_written_again() {
    let mut n = 0;
    let mut fails = |most: u32, why: &str| {
        n = 0;
        let r = patient(|| {
            n += 1;
            if n > most {
                Ok(())
            } else {
                Err(why.to_string())
            }
        });
        (r.is_ok(), n)
    };
    let why = "git update-index: error: unable to write file x/97/5f: Permission denied";
    assert_eq!(fails(2, why), (true, 3));
    assert_eq!(fails(99, why), (false, 5));
    assert_eq!(fails(2, "git add: x: Permission denied"), (false, 1));
}

impl Git {
    pub(crate) fn at(dir: &Path) -> Git {
        Git {
            top: dir.into(),
            dirs: None,
            safe: SAFE.map(|(k, v)| (k.into(), v.into())).into(),
            files: None,
            filters: Vec::new(),
            index: None,
            own: None,
            also: Vec::new(),
            shelf: None,
            wrote: None,
        }
    }

    /// The repository `dir` is in, and where in it.
    pub(crate) fn open(dir: &Path) -> Result<(Git, String)> {
        let mut g = Git::at(dir);
        // One call: starting a program takes a while on Windows.
        let at = g.run(&[
            "rev-parse",
            "--absolute-git-dir",
            "--git-common-dir",
            "--show-toplevel",
            "--show-prefix",
        ])?;
        let mut at = at.splitn(4, '\n');
        let mut next = || at.next().unwrap_or_default().to_string();
        let (own, common) = (PathBuf::from(next()), dir.join(next()));
        let (top, prefix) = (PathBuf::from(next()), next());
        g.dirs = Some((own, common));
        // `core.worktree` can name any folder.
        if std::fs::symlink_metadata(top.join(".git")).is_err() {
            return Err("this repository's files are somewhere else".into());
        }
        // Filters and hooks are commands. The user's own filters (git-lfs)
        // are in their config; one from the repository's may be an agent's.
        let all = g.run(&[
            "config",
            "--list",
            "--includes",
            "--show-scope",
            "--name-only",
            "-z",
        ])?;
        let mut words = all.split('\0');
        while let (Some(scope), Some(key)) = (words.next(), words.next()) {
            let Some((kind, rest)) = key.split_once('.') else {
                continue;
            };
            let Some((name, var)) = rest.rsplit_once('.') else {
                continue;
            };
            match kind {
                "hook" => g
                    .safe
                    .push((format!("hook.{name}.enabled"), "false".into())),
                // git-lfs starts these.
                "lfs"
                    if !matches!(scope, "system" | "global" | "command")
                        && (name.starts_with("extension.")
                            || name.starts_with("customtransfer.")) =>
                {
                    g.safe.push((key.into(), String::new()));
                }
                "filter" if !matches!(scope, "system" | "global" | "command") => {
                    let off = if var == "required" { "false" } else { "" };
                    g.safe.push((key.into(), off.into()));
                    g.filters.push(name.into());
                }
                _ => {}
            }
        }
        g.top = top;
        Ok((g, prefix.trim_end_matches('/').to_string()))
    }

    /// With a setting that counts more than the repository's.
    pub(crate) fn with(mut self, key: &str, value: &str) -> Git {
        self.safe.push((key.into(), value.into()));
        self
    }

    pub(crate) fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new("git");
        // For an old git; the rest can only be said in the environment, where
        // a name may have `=` in it.
        for (k, v) in SAFE {
            c.arg("-c").arg(format!("{k}={v}"));
        }
        c.args(args).current_dir(&self.top);
        for k in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
        ] {
            c.env_remove(k);
        }
        c.env("GIT_CONFIG_COUNT", self.safe.len().to_string());
        for (n, (k, v)) in self.safe.iter().enumerate() {
            c.env(format!("GIT_CONFIG_KEY_{n}"), k);
            c.env(format!("GIT_CONFIG_VALUE_{n}"), v);
        }
        for (k, v) in [("NAME", "Mellifer"), ("EMAIL", "mellifer@localhost")] {
            c.env(format!("GIT_AUTHOR_{k}"), v);
            c.env(format!("GIT_COMMITTER_{k}"), v);
        }
        c.env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            // Looking must not take the index from an agent that is committing.
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            // Refs and a file that show other commits than there are.
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_GRAFT_FILE", mellifer_sys::NO_HOOKS.0)
            .env("GIT_ALLOW_PROTOCOL", "file");
        if let Some(i) = &self.index {
            c.env("GIT_INDEX_FILE", i);
        }
        if let Some((git, files)) = &self.files {
            c.env("GIT_DIR", git).env("GIT_WORK_TREE", files);
            c.current_dir(files);
        }
        let mut also = self.also.clone();
        if let (Some(own), Some((_, common))) = (&self.own, &self.dirs) {
            c.env("GIT_OBJECT_DIRECTORY", own);
            also.push(common.join("objects"));
        }
        if !also.is_empty() {
            c.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", places(&also));
        }
        mellifer_sys::quiet(&mut c);
        c
    }

    pub(crate) fn run(&self, args: &[&str]) -> Result<String> {
        self.feed(args, "")
    }

    pub(crate) fn feed(&self, args: &[&str], input: &str) -> Result<String> {
        let out = self.bytes(args, input.as_bytes())?;
        Ok(String::from_utf8_lossy(&out).trim_end().to_string())
    }

    /// File names are bytes.
    pub(crate) fn bytes(&self, args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
        match self.own {
            Some(_) => patient(|| self.once(args, input)),
            None => self.once(args, input),
        }
    }

    fn once(&self, args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
        let mut c = self
            .cmd(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not run git: {e}"))?;
        let mut i = c.stdin.take().expect("stdin is piped");
        let input = input.to_vec();
        let w = std::thread::spawn(move || {
            let _ = i.write_all(&input);
        });
        let out = c.wait_with_output().map_err(io_err)?;
        let _ = w.join();
        if !out.status.success() {
            let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!("git {}: {why}", args[0]));
        }
        Ok(out.stdout)
    }

    /// A file of the repository, from git's name for it.
    pub(crate) fn path(&self, name: &[u8]) -> PathBuf {
        #[cfg(unix)]
        let name: &std::ffi::OsStr = std::os::unix::ffi::OsStrExt::from_bytes(name);
        #[cfg(not(unix))]
        let name = &*String::from_utf8_lossy(name);
        self.top.join(name)
    }

    /// What differs from commit `a` to `b`.
    fn changes(&self, a: &str, b: &str) -> Result<Vec<Change>> {
        let out = self.bytes(&["diff-tree", "-r", "-z", "--no-renames", a, b], b"")?;
        let mut words = out.split(|b| *b == 0);
        let mut v = Vec::new();
        while let (Some(info), Some(name)) = (words.next(), words.next()) {
            let info = String::from_utf8_lossy(info);
            let w: Vec<&str> = info.split(' ').collect();
            let [_, mode, _, id, kind] = w[..] else {
                return Err("git said something unexpected".into());
            };
            v.push(Change {
                kind: kind.bytes().next().unwrap_or(b'?'),
                entry: format!("{mode} {id}\t"),
                name: name.to_vec(),
            });
        }
        Ok(v)
    }

    /// Everything in `commit`, as if it were new.
    fn all_of(&self, commit: &str) -> Result<Vec<Change>> {
        let out = self.bytes(&["ls-tree", "-r", "-z", commit], b"")?;
        let one = |w: &[u8]| {
            let tab = w.iter().position(|b| *b == b'\t')?;
            let info = String::from_utf8_lossy(&w[..tab]).into_owned();
            let [mode, _, id] = info.split(' ').collect::<Vec<_>>()[..] else {
                return None;
            };
            Some(Change {
                kind: b'A',
                entry: format!("{mode} {id}\t"),
                name: w[tab + 1..].to_vec(),
            })
        };
        let all = words(&out).map(|w| one(w).ok_or("git said something unexpected".into()));
        all.collect()
    }

    pub(crate) fn ok(&self, args: &[&str]) -> bool {
        self.run(args).is_ok()
    }

    pub(crate) fn id(&self, what: &str) -> Option<String> {
        self.run(&["rev-parse", "-q", "--verify", what])
            .ok()
            .filter(|s| !s.is_empty())
    }

    /// For a worktree that was just made: git needn't be asked.
    pub(crate) fn set_dirs(&mut self, own: PathBuf, common: PathBuf) {
        self.dirs = Some((own, common));
    }

    pub(crate) fn dir(&self) -> Result<PathBuf> {
        match &self.dirs {
            Some((own, _)) => Ok(own.clone()),
            None => Ok(self.run(&["rev-parse", "--absolute-git-dir"])?.into()),
        }
    }

    pub(crate) fn common(&self) -> Result<PathBuf> {
        match &self.dirs {
            Some((_, common)) => Ok(common.clone()),
            None => Ok(self.top.join(self.run(&["rev-parse", "--git-common-dir"])?)),
        }
    }

    fn ancestor(&self, old: &str, new: &str) -> bool {
        self.ok(&["merge-base", "--is-ancestor", old, new])
    }
}

/// As git reads a list of folders. One with the sign between them in its name
/// is put in quotes.
fn places(all: &[PathBuf]) -> std::ffi::OsString {
    let sep = if cfg!(windows) { ";" } else { ":" };
    let mut out = std::ffi::OsString::new();
    for (n, p) in all.iter().enumerate() {
        if n > 0 {
            out.push(sep);
        }
        match p.to_str() {
            Some(t) if cfg!(windows) || t.contains([':', '"', '\\']) => {
                let t = if cfg!(windows) {
                    t.replace('\\', "/")
                } else {
                    t.replace('\\', "\\\\").replace('"', "\\\"")
                };
                out.push(format!("\"{t}\""));
            }
            _ => out.push(p),
        }
    }
    out
}

pub(crate) struct Change {
    /// `A`, `D`, `M` or `T`.
    pub(crate) kind: u8,
    /// The new mode and content, as `update-index --index-info` takes them.
    pub(crate) entry: String,
    pub(crate) name: Vec<u8>,
}

impl Change {
    /// A repository inside is only a number to this one.
    pub(crate) fn is_inside(&self) -> bool {
        self.entry.starts_with("160000")
    }
}

pub(crate) fn words(out: &[u8]) -> impl Iterator<Item = &[u8]> {
    out.split(|b| *b == 0).filter(|w| !w.is_empty())
}

fn there(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// Removes its file at the end.
pub(crate) struct Temp(pub(crate) PathBuf);

impl Temp {
    pub(crate) fn new(dir: &Path, what: &str) -> Temp {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        Temp(dir.join(format!("mellifer-{what}-{}-{n}", std::process::id())))
    }

    /// A copy of git's index in `dir`, which knows what files didn't change.
    /// It is as old as that one: git looks into a file that was written in the
    /// same second or later, and a younger copy would hide such an edit.
    pub(crate) fn index(dir: &Path, what: &str) -> Result<Temp> {
        let t = Temp::new(dir, what);
        let own = dir.join("index");
        // There is none before the first `git add`.
        let Ok(m) = std::fs::metadata(&own) else {
            return Ok(t);
        };
        let same = m.modified().and_then(|at| {
            std::fs::copy(&own, &t.0)?;
            let f = std::fs::File::options().write(true).open(&t.0)?;
            f.set_modified(at)
        });
        same.map_err(|e| format!("git's index can't be copied: {e}"))?;
        Ok(t)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("lock"));
    }
}

/// The folder as it is, as a commit nobody sees. Its second parent has what is
/// staged, if anything is.
struct Snapshot {
    commit: String,
    tree: String,
    /// The tree of what is staged.
    staged: Option<String>,
    /// Staged content that isn't in the files: it is nowhere else.
    apart: bool,
    head: String,
    branch: Option<String>,
    /// Files that differ from the last commit.
    changed: usize,
    index: Temp,
}

/// Put the folder as it is into the index.
fn stage(g: &Git, m: &Moves, head: &str) -> Result<()> {
    // What came with the last package and isn't committed: this computer may
    // not know that a file is a program or a link. And a file that is ignored
    // by now still belongs to the work; without it here, the other end would
    // delete it.
    if let Some(synced) = &m.synced {
        let same_base = g.id(&format!("{synced}^")).as_deref() == Some(head);
        let mut known = Vec::new();
        let root = mellifer_sys::spot::Root::open(&g.top).map_err(io_err)?;
        // On Windows and Macs `a.txt` is there for `A.txt` too. After a rename
        // the old name must not come back.
        let is_file = |name: &[u8]| match root.spot(name, false) {
            Ok(s) => s.is_some_and(|s| s.is_there().unwrap_or(false)) && !g.path(name).is_dir(),
            Err(_) => there(&g.path(name)),
        };
        for ch in g.changes(head, synced)? {
            let ours = match ch.kind {
                b'A' if !ch.is_inside() => is_file(&ch.name),
                b'A' => there(&g.path(&ch.name)),
                b'D' => false,
                _ => same_base,
            };
            if ours {
                known.extend_from_slice(ch.entry.as_bytes());
                known.extend_from_slice(&ch.name);
                known.push(0);
            }
        }
        g.bytes(&["update-index", "-z", "--index-info"], &known)?;
    }
    // Not `add -A`: that looks into repositories inside this one, with their
    // settings.
    let ls = ["ls-files", "-z", "-m", "-o", "-d", "--exclude-standard"];
    let mut names = Vec::new();
    // A sign-in stays where it is, also when the folder is somebody's home.
    let mine = |n: &&[u8]| !n.ends_with(b"/") && !crate::files::is_login(&g.path(n));
    let all = g.bytes(&ls, b"")?;
    // A file that is a folder now must go before what is in the folder comes:
    // after that, git says that it is a directory.
    let mut all: Vec<&[u8]> = words(&all).filter(mine).collect();
    all.sort_unstable();
    all.dedup();
    for n in all {
        names.extend_from_slice(n);
        names.push(0);
    }
    let up = [
        "update-index",
        "--add",
        "--remove",
        "--replace",
        "-z",
        "--stdin",
    ];
    g.bytes(&up, &names)?;
    // Entries from the last package don't know their files yet.
    let _ = g.run(&["update-index", "-q", "--refresh"]);
    Ok(())
}

/// A filter that only this repository has, like git-crypt: without it the
/// content would travel, and come back, as it must not be stored.
pub(crate) fn own_filter(g: &Git) -> Result<()> {
    if g.filters.is_empty() {
        return Ok(());
    }
    let all = g.bytes(&["ls-files", "-z", "-c", "-o", "--exclude-standard"], b"")?;
    let said = g.bytes(&["check-attr", "-z", "--stdin", "filter"], &all)?;
    let said: Vec<&[u8]> = said.split(|b| *b == 0).collect();
    for w in said.as_chunks::<3>().0 {
        let value = String::from_utf8_lossy(w[2]);
        if g.filters.iter().any(|f| *f == value) {
            return Err(format!(
                "{} goes through the filter {value}, which is set up in this repository only \
                 (git-crypt does that). It can't be carried safely",
                String::from_utf8_lossy(w[0])
            ));
        }
    }
    Ok(())
}

fn snapshot(g: &mut Git, m: &Moves) -> Result<Snapshot> {
    own_filter(g)?;
    let head = g
        .id("HEAD^{commit}")
        .ok_or("this folder has no commit yet; make a first one")?;
    if !g.run(&["ls-files", "-u"])?.is_empty() {
        return Err("a merge is half done in this folder; finish it first".into());
    }
    let new = g.bytes(&["ls-files", "-z", "-o", "--exclude-standard"], b"")?;
    let mut sizes: Vec<(u64, String)> = words(&new)
        .filter_map(|f| {
            let size = std::fs::symlink_metadata(g.path(f)).ok()?.len();
            Some((size, String::from_utf8_lossy(f).into_owned()))
        })
        .collect();
    if sizes.iter().map(|s| s.0).sum::<u64>() > MAX_NEW {
        sizes.sort_unstable();
        let (size, name) = &sizes[sizes.len() - 1];
        return Err(format!(
            "there are over 500 MB of new files; the biggest is {name} ({} MB). \
             Put what shouldn't go along in .gitignore",
            size >> 20
        ));
    }
    let dir = g.dir()?;
    let index = Temp::index(&dir, "index")?;
    g.index = Some(index.0.clone());
    let made = (|| {
        let staged = g.run(&["write-tree"])?;
        let staged = Some(staged).filter(|t| g.id(&format!("{head}^{{tree}}")).as_ref() != Some(t));
        stage(g, m, &head)?;
        let tree = g.run(&["write-tree"])?;
        let msg = "Work in progress, carried by Mellifer";
        let mut args = vec!["commit-tree", &tree, "-p", &head, "-m", msg];
        let (mut apart, second);
        apart = false;
        if let Some(t) = &staged {
            let files: HashSet<Vec<u8>> = names_of(g.changes(t, &tree)?);
            let new = g.changes(&head, t)?.into_iter().filter(|c| c.kind != b'D');
            apart = names_of(new).iter().any(|n| files.contains(n));
            second = g.run(&["commit-tree", t, "-p", &head, "-m", "What was staged"])?;
            args.extend(["-p", &second]);
        }
        let commit = g.run(&args)?;
        let diff = g.run(&["diff-tree", "-r", "--name-only", &head, &commit])?;
        Ok::<_, String>((tree, commit, diff.lines().count(), staged, apart))
    })();
    g.index = None;
    let (tree, commit, changed, staged, apart) = made?;
    Ok(Snapshot {
        commit,
        tree,
        staged,
        apart,
        branch: g.run(&["symbolic-ref", "-q", "--short", "HEAD"]).ok(),
        head,
        changed,
        index,
    })
}

fn names_of(all: impl IntoIterator<Item = Change>) -> HashSet<Vec<u8>> {
    all.into_iter().map(|c| c.name).collect()
}

/// The tree of what was staged when `commit` was made.
fn staged_in(g: &Git, commit: &str) -> Option<String> {
    g.id(&format!("{commit}^2^{{tree}}"))
}

/// The large files of a snapshot, also those that are only staged.
fn large_in(g: &Git, commit: &str) -> Result<Vec<Large>> {
    let mut all = large::of(g, commit)?;
    if let Some(t) = staged_in(g, commit) {
        all.extend(large::of(g, &t)?);
    }
    Ok(all)
}

/// What a folder is, for the other end.
#[derive(Debug, Default, PartialEq)]
pub struct Look {
    /// Nothing is there: it can be made.
    pub free: bool,
    pub repo: bool,
    /// The last snapshot both ends had.
    pub synced: Option<String>,
    /// git-lfs is set up here.
    pub large: bool,
    /// Commits it has, for a smaller package.
    pub has: Vec<String>,
}

pub fn look(dir: &Path, shelf: &Path) -> Look {
    crate::undo::mend(dir, shelf);
    let empty = std::fs::read_dir(dir).map_or(!dir.exists(), |mut d| d.next().is_none());
    if empty {
        return Look {
            free: true,
            large: large::ready(dir),
            ..Look::default()
        };
    }
    let Ok((mut g, _)) = Git::open(dir) else {
        return Look::default();
    };
    let m = Moves::open(&mut g, shelf).ok();
    let refs = g
        .run(&[
            "for-each-ref",
            "--count=200",
            "--sort=-creatordate",
            "--format=%(objectname)",
        ])
        .unwrap_or_default();
    let mut has: Vec<String> = refs.lines().map(String::from).collect();
    has.extend(g.id("HEAD^{commit}"));
    let synced = m.as_ref().and_then(|m| m.synced.clone());
    has.extend(synced.clone());
    // The other end can have that one, if a move was cut off before this end
    // heard of it.
    has.extend(m.and_then(|m| m.out.clone()));
    Look {
        free: false,
        repo: true,
        synced,
        large: large::ready(dir),
        has,
    }
}

/// Does the repository at `dir` have this commit?
pub fn knows(dir: &Path, shelf: &Path, commit: &str) -> bool {
    Git::open(dir).is_ok_and(|(mut g, _)| {
        let _m = Moves::open(&mut g, shelf);
        g.ok(&["cat-file", "-e", &format!("{commit}^{{commit}}")])
    })
}

/// What is in a package.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Packed {
    pub snapshot: String,
    pub head: String,
    pub branch: Option<String>,
    pub changed: usize,
    /// Where in the repository the folder is.
    pub prefix: String,
    /// The last snapshot both ends had, if any.
    synced: String,
    origin: String,
    name: String,
    email: String,
    /// The content of files that git-lfs keeps: its SHA-256 and size.
    large: Vec<(String, u64)>,
}

impl Packed {
    fn lines(&self) -> String {
        let one = |s: &str| s.replace(['\n', '\r'], " ");
        let large = self.large.iter().map(|(id, n)| format!("{id} {n}\n"));
        format!(
            "{MAGIC}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            self.snapshot,
            self.head,
            self.branch.as_deref().unwrap_or(""),
            self.changed,
            one(&self.prefix),
            self.synced,
            one(&self.origin),
            one(&self.name),
            one(&self.email),
            self.large.len(),
            large.collect::<String>(),
        )
    }

    fn read(r: &mut impl BufRead) -> Result<Packed> {
        let mut line = || {
            let mut s = String::new();
            r.by_ref().take(8192).read_line(&mut s).map_err(io_err)?;
            Ok::<_, String>(s.trim_end_matches('\n').to_string())
        };
        if line()? != MAGIC {
            return Err("this is not a package from Mellifer".into());
        }
        let damaged = || "the package is damaged".to_string();
        let mut p = Packed {
            snapshot: line()?,
            head: line()?,
            branch: Some(line()?).filter(|b| !b.is_empty()),
            changed: line()?.parse().unwrap_or(0),
            prefix: line()?,
            synced: line()?,
            origin: line()?,
            name: line()?,
            email: line()?,
            large: Vec::new(),
        };
        let many: u32 = line()?.parse().map_err(|_| damaged())?;
        for _ in 0..many {
            let l = line()?;
            let (id, size) = l.split_once(' ').ok_or_else(damaged)?;
            let size = size.parse().map_err(|_| damaged())?;
            if !large::is_id(id) {
                return Err(damaged());
            }
            p.large.push((id.into(), size));
        }
        let id = |s: &str| s.len() >= 40 && s.bytes().all(|b| b.is_ascii_hexdigit());
        let inside = Path::new(&p.prefix)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)));
        if !id(&p.snapshot) || !id(&p.head) || !inside {
            return Err(damaged());
        }
        // They go into git's config here.
        for (what, v) in [
            ("remote's address", &p.origin),
            ("user.name", &p.name),
            ("user.email", &p.email),
        ] {
            if !plain_value(v) {
                return Err(format!(
                    "git's {what} over there looks like a command, so nothing was taken over"
                ));
            }
        }
        Ok(p)
    }
}

/// Not an option for git, and no control characters.
fn plain_value(v: &str) -> bool {
    !v.starts_with('-') && !v.chars().any(char::is_control)
}

/// A remote's address without a password in it.
fn no_password(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme @ ("http" | "https"), rest)) => {
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            let host = host.rsplit('@').next().unwrap_or(host);
            format!("{scheme}://{host}/{path}")
        }
        _ => url.to_string(),
    }
}

/// Pack the work in `dir` into `file`, without the commits in `has`. `large`:
/// the other end has git-lfs.
pub fn pack(dir: &Path, shelf: &Path, file: &Path, has: &[String], large: bool) -> Result<Packed> {
    let (mut g, prefix) = Git::open(dir)
        .map_err(|e| format!("this folder's git can't be used, so nothing can carry it: {e}"))?;
    if g.run(&["rev-parse", "--is-shallow-repository"])? == "true" {
        return Err("this is a shallow clone; run `git fetch --unshallow` first".into());
    }
    crate::undo::mend(dir, shelf);
    let _held = moves::hold(shelf, dir, WAIT)?;
    let mut m = Moves::open(&mut g, shelf)?;
    let s = snapshot(&mut g, &m)?;
    let all = large_in(&g, &s.commit)?;
    let known = match &m.synced {
        Some(i) if !all.is_empty() && has.contains(i) => large_in(&g, i)?,
        _ => Vec::new(),
    };
    let need = large::needed(&g, all, &known, large)?;
    let size = need.iter().fold(0, |n: u64, l| n.saturating_add(l.size));
    let room = Room::default();
    room.small(size)?;
    if size > 0 {
        room.fits(file.parent().unwrap_or(file), size)?;
    }
    // The other end refuses odd ones; it can do without them.
    let config = |k: &str| {
        let v = g.run(&["config", "--get", k]).unwrap_or_default();
        if plain_value(&v) { v } else { String::new() }
    };
    let p = Packed {
        snapshot: s.commit.clone(),
        head: s.head.clone(),
        branch: s.branch.clone(),
        changed: s.changed,
        prefix,
        synced: m.synced.clone().unwrap_or_default(),
        origin: no_password(&config("remote.origin.url")),
        name: config("user.name"),
        email: config("user.email"),
        large: need.iter().map(|l| (l.id.clone(), l.size)).collect(),
    };
    // Only what is here too can be left out.
    let asked: String = has.iter().map(|h| format!("{h}\n")).collect();
    let known = g
        .feed(
            &["cat-file", "--batch-check=%(objecttype) %(objectname)"],
            &asked,
        )
        .unwrap_or_default();
    let known: Vec<&str> = known
        .lines()
        .filter_map(|l| l.strip_prefix("commit "))
        .filter(|c| *c != s.commit)
        .collect();
    let mut out = File::create(file).map_err(io_err)?;
    out.write_all(p.lines().as_bytes()).map_err(io_err)?;
    for (at, l) in large::files(&g, &need)?.iter().zip(&need) {
        let n = File::open(at).and_then(|f| io::copy(&mut f.take(l.size), &mut out));
        if n.map_err(io_err)? != l.size {
            return Err("a large file changed just now; try again".into());
        }
    }
    moves::pack(&g, &s.commit, &known, &out)?;
    out.sync_all().map_err(io_err)?;
    room.small(out.metadata().map_err(io_err)?.len())?;
    // For [`mark`], once the other end has it.
    m.out = Some(s.commit.clone());
    m.save(&g)?;
    Ok(p)
}

/// Where a package ended up.
#[derive(Debug, PartialEq)]
pub struct Landed {
    /// The folder, for the agent to work in.
    pub dir: PathBuf,
    /// The folder had changes of its own: it is as it was, and the work is
    /// on this branch.
    pub aside: Option<String>,
    /// Nothing went into the folder: the work has files that would start
    /// programs here, and the user didn't say yes to them.
    pub starts: Option<Starts>,
}

/// Put a package's work into `dir`; `from` names the other computer.
pub fn unpack(dir: &Path, shelf: &Path, from: &str, input: impl Read) -> Result<Landed> {
    unpack_in(dir, shelf, from, input, &Room::default(), None)
}

/// The same for work that isn't trusted: files that would start programs here
/// come only if `yes` is the [`Starts::print`] of exactly these.
pub fn unpack_asking(
    dir: &Path,
    shelf: &Path,
    from: &str,
    input: impl Read,
    yes: &str,
) -> Result<Landed> {
    unpack_in(dir, shelf, from, input, &Room::default(), Some(yes))
}

fn unpack_in(
    dir: &Path,
    shelf: &Path,
    from: &str,
    input: impl Read,
    room: &Room,
    yes: Option<&str>,
) -> Result<Landed> {
    let mut input = BufReader::new(input);
    let p = Packed::read(&mut input)?;
    // Another chat of the same folder can be on its way there too.
    let held = moves::hold(shelf, dir, WAIT)?;
    let now = look(dir, shelf);
    if !now.free && !now.repo {
        return Err(format!("{} has other files in it", dir.display()));
    }
    if !p.large.is_empty() && !now.large {
        return Err("git-lfs isn't set up here, and this project needs it".into());
    }
    if !now.free {
        return unpack_into(dir, shelf, from, &p, (None, yes), input, room);
    }
    // Beside it, and it gets its name when all is there.
    let above = dir.parent().ok_or("this folder can't be made")?;
    std::fs::create_dir_all(above).map_err(io_err)?;
    let key = moves::key_of(dir);
    let name = Temp::new(Path::new(""), "").0.display().to_string();
    let new = above.join(name.replace("mellifer-", moves::NEW));
    let new = std::path::absolute(new).map_err(io_err)?;
    held.note(&new)?;
    let r = settle_new(shelf, &key, dir)
        .and_then(|()| unpack_into(&new, shelf, from, &p, (Some(&key), yes), input, room))
        .and_then(|l| {
            if l.starts.is_some() {
                return Ok(l);
            }
            put::step("new")?;
            rename_new(&new, dir)?;
            Ok(l)
        });
    if r.as_ref().is_err_and(|e| e == put::CRASH) {
        return r;
    }
    let _ = std::fs::remove_dir_all(&new);
    if !there(&new) {
        held.forget();
    }
    let mut l = r?;
    if l.starts.is_some() {
        l.dir = dir.into();
        return Ok(l);
    }
    let top = Git::open(dir)?.0.top;
    l.dir = if p.prefix.is_empty() {
        top
    } else {
        top.join(&p.prefix)
    };
    Ok(l)
}

/// The folder was here before and is gone; a move into it may have broken off.
fn settle_new(shelf: &Path, key: &str, dir: &Path) -> Result<()> {
    let at = shelf.join("carry").join(key);
    if at.is_dir() {
        put::settle(&at, dir)
    } else {
        Ok(())
    }
}

/// Give the finished folder `new` its name. Only an empty folder can be there.
fn rename_new(new: &Path, dir: &Path) -> Result<()> {
    let taken = |e: io::Error| match std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some()) {
        true => format!(
            "{} has files in it since a moment ago, so nothing was moved",
            dir.display()
        ),
        false => format!("{} can't be made: {e}", dir.display()),
    };
    let was = std::fs::metadata(dir).ok();
    if let Some(m) = &was {
        std::fs::set_permissions(new, m.permissions()).map_err(io_err)?;
        std::fs::remove_dir(dir).map_err(taken)?;
    }
    // On Windows a virus scanner has the new files open for a while.
    let until = Instant::now() + Duration::from_secs(if cfg!(windows) { 20 } else { 0 });
    loop {
        match std::fs::rename(new, dir) {
            Ok(()) => return Ok(()),
            Err(_) if Instant::now() < until && !there(dir) => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                let e = taken(e);
                if was.is_some() {
                    let _ = std::fs::create_dir(dir);
                }
                return Err(e);
            }
        }
    }
}

fn unpack_into(
    dir: &Path,
    shelf: &Path,
    from: &str,
    p: &Packed,
    // For a new folder, its name in `carry`; and see `unpack_asking`.
    (new, yes): (Option<&str>, Option<&str>),
    input: impl Read,
    room: &Room,
) -> Result<Landed> {
    if new.is_some() {
        std::fs::create_dir(dir).map_err(io_err)?;
        let g = Git::at(dir);
        g.run(&["init", "-q"])?;
        for (k, v) in [
            ("remote.origin.url", &p.origin),
            ("user.name", &p.name),
            ("user.email", &p.email),
        ] {
            if !v.is_empty() && g.run(&["config", "--get", k]).as_ref() != Ok(v) {
                g.run(&["config", "--local", k, v])?;
            }
        }
        if !p.origin.is_empty() {
            g.run(&[
                "config",
                "--local",
                "remote.origin.fetch",
                "+refs/heads/*:refs/remotes/origin/*",
            ])?;
        }
    }
    let mut g = Git::open(dir)?.0;
    let mut m = match new {
        Some(key) => Moves::open_as(&mut g, shelf, key)?,
        None => {
            let m = Moves::open(&mut g, shelf)?;
            put::settle(m.dir(), &g.top)?;
            m
        }
    };
    let mut input = input;
    let size = p.large.iter().fold(0, |n: u64, l| n.saturating_add(l.1));
    room.small(size)?;
    if size > 0 {
        room.fits(&g.top, size)?;
    }
    for (id, size) in &p.large {
        large::take(&g, id, *size, input.by_ref().take(*size))
            .map_err(|e| format!("the package is damaged: {e}"))?;
    }
    let pack = Temp::new(m.dir(), "pack");
    let len = room.fill(input, &pack.0)?;
    // Twice: git keeps it in a form of its own.
    room.fits(m.dir(), len)?;
    let damaged = |e: String| format!("the package is damaged: {e}");
    let file = File::open(&pack.0).map_err(io_err)?;
    moves::take(&g, file, &["--strict"]).map_err(damaged)?;
    if !moves::check(&g, &p.snapshot, &m)
        || g.id(&format!("{}^", p.snapshot)) != Some(p.head.clone())
    {
        return Err("the package is damaged".into());
    }
    // A small package can hold very large files.
    let changes = match new.is_some() {
        true => None,
        false => Some(names_of(g.changes("HEAD", &p.snapshot)?)),
    };
    let mut large = large_in(&g, &p.snapshot)?;
    if let Some(c) = &changes {
        large.retain(|l| c.contains(&l.name));
    }
    let gone = large::missing(&g, &large)?;
    if !gone.is_empty() {
        return Err(format!(
            "the content of {} isn't here, and git-lfs would have to fetch it. Run `git lfs pull` \
             in the other folder and here, then move it again. Nothing was changed",
            large::names(&gone)
        ));
    }
    let size = large.iter().fold(0, |n: u64, l| n.saturating_add(l.size));
    let size = size.saturating_add(files_of(&g, &p.snapshot, new.is_some())?);
    // Over files that are there it is done twice, see `put.rs`.
    room.fits(
        &g.top,
        size.saturating_mul(if new.is_some() { 1 } else { 2 }),
    )?;
    let (aside, starts) = place(&mut g, &mut m, new.is_some(), p, from, yes)?;
    Ok(Landed {
        dir: if p.prefix.is_empty() {
            g.top.clone()
        } else {
            g.top.join(&p.prefix)
        },
        aside,
        starts,
    })
}

/// What the files of `commit` take on the disk; those the last commit here has
/// too are there already, unless the folder is `new`.
fn files_of(g: &Git, commit: &str, new: bool) -> Result<u64> {
    if new {
        let all = g.bytes(&["ls-tree", "-r", "-l", "-z", commit], b"")?;
        let size = |l: &[u8]| {
            let l = l.split(|b| *b == b'\t').next()?;
            let l = String::from_utf8_lossy(l).into_owned();
            // A repository inside has none.
            l.split_whitespace().nth(3)?.parse::<u64>().ok()
        };
        let sizes = all.split(|b| *b == 0).filter_map(size);
        return Ok(sizes.fold(0, u64::saturating_add));
    }
    let all = g.changes("HEAD", commit)?;
    let ids = all.iter().filter(|c| c.kind != b'D');
    let ids: String = ids
        .filter_map(|c| c.entry.trim().split(' ').nth(1))
        .map(|id| format!("{id}\n"))
        .collect();
    let sizes = g.feed(&["cat-file", "--batch-check=%(objectsize)"], &ids)?;
    let sizes = sizes.lines().filter_map(|l| l.parse::<u64>().ok());
    Ok(sizes.fold(0, u64::saturating_add))
}

/// What comes with the package `p` and would start programs here. `here`: the
/// commits and trees that the folder has now, none if it is new.
fn starts_of(
    g: &Git,
    p: &Packed,
    staged: &Option<String>,
    here: &[&str],
) -> Result<Option<Starts>> {
    // One in the last commit or the index is a `git checkout` away.
    let mut all = vec![p.snapshot.clone(), p.head.clone()];
    all.extend(staged.clone());
    let has = here.iter().map(|h| g.all_of(h));
    let has: Vec<Change> = has
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect();
    let has: HashSet<_> = has.iter().map(|c| (&c.name, &c.entry)).collect();
    let mut new = Vec::new();
    for (n, commit) in all.iter().enumerate() {
        // What goes away can be what kept an agent from something.
        let gone = |c: &Change| c.kind == b'D' && n == 0;
        let changes = match here.first() {
            Some(h) => g.changes(h, commit)?,
            None => g.all_of(commit)?,
        };
        let is_new = |c: &Change| c.kind != b'D' && !has.contains(&(&c.name, &c.entry));
        new.extend(changes.into_iter().filter(|c| gone(c) || is_new(c)));
    }
    starts::of(g, &g.top, &all, &new)
}

/// The branch the work was put on when it can't go into the folder, and the
/// files the user has to say yes to first.
fn place(
    g: &mut Git,
    m: &mut Moves,
    free: bool,
    p: &Packed,
    from: &str,
    yes: Option<&str>,
) -> Result<(Option<String>, Option<Starts>)> {
    let staged = staged_in(g, &p.snapshot);
    let tree = staged.as_ref().unwrap_or(&p.head).clone();
    let branch = p.branch.as_ref().map(|b| format!("refs/heads/{b}"));
    let head = match &branch {
        Some(r) => format!("ref: {r}"),
        None => p.head.clone(),
    };
    let ours = |g: &Git, m: &Moves| {
        moves::give(g, &p.head, m)?;
        if staged.is_some() {
            let i = g.id(&format!("{}^2", p.snapshot));
            moves::give(g, &i.ok_or("the package is damaged")?, m)?;
        }
        Ok::<_, String>(())
    };
    let ask = |g: &Git, here: &[&str]| match yes {
        Some(y) => starts_of(g, p, &staged, here).map(|s| s.filter(|s| s.print != y)),
        None => Ok(None),
    };
    if free {
        if let Some(s) = ask(g, &[])? {
            return Ok((None, Some(s)));
        }
        ours(g, m)?;
        let set = |r: &String| g.ok(&["check-ref-format", r]) && g.ok(&["update-ref", r, &p.head]);
        if let Some(r) = branch.as_ref().filter(|r| !set(r)) {
            return Err(format!("git can't have a branch {r} here"));
        }
        g.run(&["read-tree", "--reset", "-u", &p.snapshot])?;
        put::set_head(g, &head)?;
        // What wasn't committed there isn't here, and what was staged is.
        g.run(&["read-tree", &tree])?;
        let _ = g.run(&["update-index", "-q", "--refresh"]);
        // First what came: a new file with CRLF is only taken as it is with
        // that in mind, if git changes line ends here (`core.autocrlf`).
        m.landed_as(&p.snapshot, p.snapshot.clone());
        if let Ok(s) = snapshot(g, m) {
            m.landed = Some(s.commit);
        }
        return m.save(g).map(|()| (None, None));
    }
    // Another project's new folder can have got the same name just now. One
    // whose history was written anew is known from the last move.
    let known = m.synced.as_ref() == Some(&p.synced);
    if !known && !g.ok(&["merge-base", "HEAD", &p.head]) {
        return Err(format!(
            "there is another project in {} by now. Nothing was changed. Move it again, and it \
             gets a folder of its own",
            g.top.display()
        ));
    }
    put::wait_for_git(g)?;
    let here = snapshot(g, m)?;
    let marks = staying::marks(g)?;
    let odd = crate::aside::odd(g)?;
    let edited = staying::edited(g, &odd)?;
    let changes = g.changes(&here.commit, &p.snapshot)?;
    let fits = may_replace(g, m, &here, p)
        && !in_the_way(g, &changes)
        && !changes.iter().any(|c| edited.contains(&c.name));
    if fits {
        let mut now = vec![&*here.commit, &*here.head];
        now.extend(here.staged.as_deref());
        if let Some(s) = ask(g, &now)? {
            // There the user can look at it, and no agent works in it.
            return Ok((Some(beside(g, m, p, from)?), Some(s)));
        }
    }
    let ready = match fits {
        false => None,
        true => {
            ours(g, m)?;
            let side = put::Side {
                branch_was: branch.as_ref().and_then(|r| g.id(r)).unwrap_or_default(),
                branch: branch.unwrap_or_default(),
                branch_new: p.head.clone(),
                head_was: put::head(g),
                head_new: head.clone(),
                tree: tree.clone(),
                snapshot: p.snapshot.clone(),
                synced: m.synced.clone().unwrap_or_default(),
                prefix: p.prefix.clone(),
            };
            // Git looks into every file whose time or size isn't as it was
            // when the folder was compared.
            let other = || {
                let mut g = g.clone();
                g.index = Some(here.index.0.clone());
                let all = g.bytes(&["ls-files", "-z", "-m", "-d"], b"")?;
                let mut all: HashSet<Vec<u8>> = words(&all).map(<[u8]>::to_vec).collect();
                g.index = None;
                all.extend(staying::edited(&g, &odd)?);
                Ok(all)
            };
            let mv = put::Move::ready(g, m, &changes, side, |n| marks.has(n), other)?;
            // The branch before the files: if git can't have it, nothing
            // changed yet.
            match mv.branch(g) {
                Err(e) => return Err(mv.back(e)),
                Ok(true) => Some(mv),
                Ok(false) => {
                    mv.drop_it();
                    None
                }
            }
        }
    };
    let Some(mut mv) = ready else {
        return Ok((Some(beside(g, m, p, from)?), None));
    };
    let r = (|| {
        mv.files(g)?;
        put::set_head(g, &head)?;
        put::step("head")?;
        put::patient(|| g.run(&["read-tree", &tree]))?;
        put::step("index")?;
        put::patient(|| marks.put_back(g, &edited))?;
        let _ = g.run(&["update-index", "-q", "--refresh"]);
        // What somebody saves from now on is theirs, and the next move into
        // this folder must see that.
        let was = (m.synced.clone(), m.landed.clone(), m.out.clone());
        m.landed_as(&p.snapshot, p.snapshot.clone());
        let landed = snapshot(g, m).ok().filter(|s| {
            let ours = names_of(g.changes(&here.commit, &p.snapshot).unwrap_or_default());
            let new = g.changes(&here.commit, &s.commit);
            mv.untouched() && new.is_ok_and(|n| n.iter().all(|c| ours.contains(&c.name)))
        });
        if let Some(s) = landed {
            m.landed = Some(s.commit);
        }
        m.save(g)
            .inspect_err(|_| (m.synced, m.landed, m.out) = was)?;
        put::step("saved")
    })();
    match r {
        Ok(()) => {
            mv.done();
            Ok((None, None))
        }
        Err(e) => Err(mv.back(e)),
    }
}

/// Put the work on a branch, and leave the folder as it is.
fn beside(g: &Git, m: &Moves, p: &Packed, from: &str) -> Result<String> {
    // The user is told of this branch, so it belongs to the repository.
    moves::give(g, &p.snapshot, m)?;
    let base = format!("mellifer/from-{from}");
    for n in 1..1000 {
        let name = match n {
            1 => base.clone(),
            n => format!("{base}-{n}"),
        };
        let r = format!("refs/heads/{name}");
        if g.id(&r).is_none() {
            // Only if there still is none.
            g.run(&["update-ref", &r, &p.snapshot, &"0".repeat(p.snapshot.len())])?;
            return Ok(name);
        }
    }
    Err("too many branches with work from there".into())
}

/// Would a file that git ignores here be written over? Newer versions of git
/// do that without a word.
fn in_the_way(g: &Git, changes: &[Change]) -> bool {
    let gone: HashSet<Vec<u8>> = changes
        .iter()
        .filter(|c| c.kind == b'D')
        .map(|c| c.name.to_ascii_lowercase())
        .collect();
    changes.iter().filter(|c| c.kind == b'A').any(|c| {
        // A renamed file can be there under its old spelling.
        let blocks = |n: &[u8]| !gone.contains(&n.to_ascii_lowercase());
        let above = c.name.iter().enumerate().filter(|(_, b)| **b == b'/');
        // A folder may go when all in it does.
        let full = |at: &Path| at.is_dir() && !at.is_symlink() && all_gone(at, &c.name, &gone);
        let at = g.path(&c.name);
        (there(&at) && blocks(&c.name) && !full(&at))
            || above.map(|(i, _)| &c.name[..i]).any(|dir| {
                let m = std::fs::symlink_metadata(g.path(dir));
                m.is_ok_and(|m| !m.is_dir()) && blocks(dir)
            })
    })
}

/// Is every file in the folder `at`, which git calls `name`, in `gone`?
fn all_gone(at: &Path, name: &[u8], gone: &HashSet<Vec<u8>>) -> bool {
    let Ok(all) = std::fs::read_dir(at) else {
        return false;
    };
    all.into_iter().all(|e| {
        let Ok(e) = e else { return false };
        let file = e.file_name();
        let name = [name, b"/", file.to_string_lossy().as_bytes()].concat();
        match e.file_type().is_ok_and(|t| t.is_dir()) {
            true => all_gone(&e.path(), &name, gone),
            false => gone.contains(&name.to_ascii_lowercase()),
        }
    })
}

/// Nothing in the folder would be lost.
fn may_replace(g: &Git, m: &Moves, here: &Snapshot, p: &Packed) -> bool {
    let same_as = |commit: &str, head: &str| {
        g.id(&format!("{commit}^{{tree}}")).as_ref() == Some(&here.tree)
            && here.head == head
            && (!here.apart || staged_in(g, commit) == here.staged)
    };
    let last = m.synced.as_ref().and_then(|s| g.id(&format!("{s}^")));
    let untouched = matches!((&m.landed, &last), (Some(s), Some(h)) if same_as(s, h));
    let behind = here.changed == 0 && !here.apart && g.ancestor(&here.head, &p.head);
    if !untouched && !behind && !same_as(&p.snapshot, &p.head) {
        return false;
    }
    let Some(b) = &p.branch else { return true };
    // Another worktree has it: its files would no longer match.
    let elsewhere = here.branch.as_ref() != Some(b)
        && g.run(&["worktree", "list", "--porcelain"])
            .is_ok_and(|l| l.lines().any(|l| l == format!("branch refs/heads/{b}")));
    let moved = g.id(&format!("refs/heads/{b}")).is_some_and(|old| {
        old != p.head && last.as_ref() != Some(&old) && !g.ancestor(&old, &p.head)
    });
    !elsewhere && !moved
}

/// The other end has `snapshot` now.
pub fn mark(dir: &Path, shelf: &Path, snapshot: &str) -> Result<()> {
    let _held = moves::hold(shelf, dir, WAIT)?;
    let (mut g, _) = Git::open(dir)?;
    let mut m = Moves::open(&mut g, shelf)?;
    if m.out.as_deref() != Some(snapshot) {
        return Err("another package was made since".into());
    }
    m.landed = m.out.take();
    m.synced.clone_from(&m.landed);
    m.save(&g)
}

/// Finish what a move that was cut off left, in every folder.
pub fn recover(shelf: &Path) {
    if shelf.is_dir() {
        put::mend(shelf);
    }
}

/// What a move that was cut off left in `dir` and couldn't be put back, one
/// sentence each. What can be is put back first.
pub fn told(dir: &Path, shelf: &Path) -> Vec<String> {
    // Without a start of git if there is nothing.
    recover(shelf);
    match shelf.join("carry").is_dir() {
        true => Git::open(dir).map_or(Vec::new(), |(g, _)| put::told(shelf, &g.top)),
        false => Vec::new(),
    }
}

/// The first lines of a package file.
pub fn head_of(file: &Path) -> Result<Packed> {
    Packed::read(&mut BufReader::new(File::open(file).map_err(io_err)?))
}

impl Look {
    fn text(&self) -> String {
        let kind = match (self.free, self.repo) {
            (true, _) => "free",
            (_, true) => "repo",
            _ => "other",
        };
        let large = if self.large { "lfs" } else { "" };
        let mut t = format!(
            "{kind}\n{}\n{large}\n",
            self.synced.as_deref().unwrap_or("")
        );
        t.extend(self.has.iter().map(|h| format!("{h}\n")));
        t
    }

    /// What `carry look` printed.
    pub fn parse(text: &str) -> Look {
        let mut l = text.lines();
        let kind = l.next().unwrap_or_default();
        Look {
            free: kind == "free",
            repo: kind == "repo",
            synced: l.next().filter(|s| !s.is_empty()).map(String::from),
            large: l.next() == Some("lfs"),
            has: l.map(String::from).collect(),
        }
    }
}

impl Landed {
    /// What `carry unpack` printed.
    pub fn parse(text: &str) -> Option<Landed> {
        let (dir, aside) = text.split_once('\n')?;
        Some(Landed {
            dir: dir.into(),
            aside: Some(aside.trim().to_string()).filter(|a| !a.is_empty()),
            starts: None,
        })
    }
}

/// `mellifer-box carry …`, for the other end.
pub fn main(args: &[&str]) -> Result<()> {
    let out = |s: String| io::stdout().write_all(s.as_bytes()).map_err(io_err);
    let shelf = crate::review::shelf();
    match args {
        ["look", dir] => out(look(&expand(dir), &shelf).text()),
        ["knows", dir, commit] => out(format!("{}\n", knows(&expand(dir), &shelf, commit))),
        ["stays", dir] => out(staying::stays(&expand(dir))?.text()),
        // `large`: "lfs", or nothing.
        ["pack", dir, large, has @ ..] => {
            // It has files that nobody else on this box may read.
            crate::shelf::private(&shelf)?;
            let tmp = Temp::new(&shelf, "carry");
            let has: Vec<String> = has.iter().map(|s| s.to_string()).collect();
            pack(&expand(dir), &shelf, &tmp.0, &has, *large == "lfs")?;
            let mut f = File::open(&tmp.0).map_err(io_err)?;
            io::copy(&mut f, &mut io::stdout()).map_err(io_err)?;
            io::stdout().write_all(END).map_err(io_err)
        }
        ["unpack", dir, from] => {
            let l = unpack(&expand(dir), &shelf, from, io::stdin())?;
            let aside = l.aside.unwrap_or_default();
            out(format!("{}\n{aside}\n", l.dir.display()))
        }
        ["mark", dir, snapshot] => mark(&expand(dir), &shelf, snapshot),
        ["told", dir] => {
            let all = told(&expand(dir), &shelf).into_iter();
            out(all.map(|t| t.replace('\n', " ") + "\n").collect())
        }
        _ => Err("unknown carry command".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{read_to_string, write};

    fn repo(dir: &Path) -> Git {
        std::fs::create_dir_all(dir).unwrap();
        let g = Git::at(dir);
        for a in [
            &["init", "-q", "-b", "main"][..],
            &["config", "core.autocrlf", "false"],
            &["config", "user.name", "Ann"],
            &["config", "user.email", "ann@example.com"],
        ] {
            g.run(a).unwrap();
        }
        write(dir.join("a.txt"), "one\n").unwrap();
        write(dir.join("gone.txt"), "x\n").unwrap();
        write(dir.join(".gitignore"), ".env\n").unwrap();
        g.run(&["add", "."]).unwrap();
        g.run(&["commit", "-qm", "first"]).unwrap();
        g
    }

    fn shelf(dir: &Path) -> PathBuf {
        dir.with_extension("shelf")
    }

    fn send(a: &Path, b: &Path, from: &str) -> Landed {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("p");
        let l = look(b, &shelf(b));
        assert_eq!(Look::parse(&l.text()), l);
        let p = pack(a, &shelf(a), &f, &l.has, l.large).unwrap();
        assert_eq!(head_of(&f).unwrap(), p);
        let l = unpack(b, &shelf(b), from, File::open(&f).unwrap()).unwrap();
        if l.aside.is_none() {
            mark(a, &shelf(a), &p.snapshot).unwrap();
        }
        l
    }

    fn text(p: PathBuf) -> String {
        read_to_string(p).unwrap().replace("\r\n", "\n")
    }

    fn status(g: &Git) -> String {
        g.run(&["status", "--porcelain"]).unwrap()
    }

    #[test]
    fn there_and_back_with_uncommitted_work() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        write(a.join("a.txt"), "two\n").unwrap();
        write(a.join("new file.txt"), "new\n").unwrap();
        write(a.join(".env"), "SECRET").unwrap();
        std::fs::remove_file(a.join("gone.txt")).unwrap();
        g.run(&["add", "a.txt"]).unwrap();
        let before = status(&g);
        assert!(look(&b, &shelf(&b)).free);
        assert_eq!(send(&a, &b, "pc").aside, None);
        assert_eq!(status(&g), before, "staged stays staged");
        assert_eq!(text(b.join("a.txt")), "two\n");
        assert_eq!(text(b.join("new file.txt")), "new\n");
        assert!(!b.join("gone.txt").exists() && !b.join(".env").exists());
        let h = Git::at(&b);
        assert_eq!(h.id("HEAD"), g.id("HEAD"));
        assert_eq!(status(&h).lines().count(), 3);
        assert_eq!(h.run(&["config", "user.name"]).unwrap(), "Ann");
        // The agent works there: a commit and more.
        h.run(&["add", "-A"]).unwrap();
        h.run(&["commit", "-qm", "second"]).unwrap();
        write(b.join("a.txt"), "three\n").unwrap();
        std::fs::remove_file(b.join("new file.txt")).unwrap();
        assert_eq!(send(&b, &a, "box").aside, None);
        assert_eq!(g.id("HEAD"), h.id("HEAD"));
        assert_eq!(text(a.join("a.txt")), "three\n");
        assert!(!a.join("new file.txt").exists());
        assert_eq!(text(a.join(".env")), "SECRET");
        assert_eq!(status(&g).lines().count(), 2);
        // And there again, though nothing changed.
        assert_eq!(send(&a, &b, "pc").aside, None);
    }

    #[test]
    fn what_goes_into_gits_config_is_no_option() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        g.run(&["config", "remote.origin.url", "https://x.org/y"])
            .unwrap();
        let f = t.path().join("p");
        let good = pack(&a, &shelf(&a), &f, &[], true).unwrap();
        assert_eq!(good.origin, "https://x.org/y");
        let rest = std::fs::read(&f).unwrap()[good.lines().len()..].to_vec();
        for bad in ["--file=/tmp/x", "-e", "a\u{1b}[2J", "a\tb", "a\u{0}b"] {
            for n in 0..3 {
                let mut p = good.clone();
                *[&mut p.origin, &mut p.name, &mut p.email][n] = bad.into();
                let all = [p.lines().as_bytes(), &rest].concat();
                let e = unpack(&b, &shelf(&b), "box", &all[..]).unwrap_err();
                assert!(e.contains("looks like a command"), "{bad:?}: {e}");
                assert!(!b.exists());
            }
        }
        // A user with such a name can still move the project.
        write(a.join(".git/more"), "[user]\n\tname = -Ann-\n").unwrap();
        g.run(&["config", "include.path", "more"]).unwrap();
        assert_eq!(g.run(&["config", "user.name"]).unwrap(), "-Ann-");
        assert_eq!(send(&a, &b, "pc").aside, None);
        assert!(b.join("a.txt").exists());
    }

    #[test]
    fn without_room_both_ends_stay_as_they_are() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        // Small on the way, large on the disk.
        write(a.join("zeros"), vec![0; 30 << 20]).unwrap();
        let (f, before) = (t.path().join("p"), status(&g));
        pack(&a, &shelf(&a), &f, &[], true).unwrap();
        assert_eq!(status(&g), before);
        assert!(std::fs::metadata(&f).unwrap().len() < 1 << 20);
        let some = Room {
            free: |_| Some((300 + 20) << 20),
            ..Room::default()
        };
        let small = Room {
            most: 100,
            ..Room::default()
        };
        let open = || File::open(&f).unwrap();
        // A new folder.
        for (room, say) in [(some, "isn't enough room"), (small, "too large to move")] {
            let e = unpack_in(&b, &shelf(&b), "pc", open(), &room, None).unwrap_err();
            assert!(e.contains(say) && e.contains("Nothing was changed"), "{e}");
            assert!(!b.exists());
        }
        // One that has work.
        std::fs::remove_file(a.join("zeros")).unwrap();
        send(&a, &b, "pc");
        write(b.join("a.txt"), "theirs\n").unwrap();
        let h = Git::open(&b).unwrap().0;
        let now = |g: &Git| (g.id("HEAD"), status(g), g.run(&["for-each-ref"]).unwrap());
        let there = now(&h);
        for room in [some, small] {
            unpack_in(&b, &shelf(&b), "pc", open(), &room, None).unwrap_err();
            assert_eq!(now(&h), there);
            assert_eq!(text(b.join("a.txt")), "theirs\n");
            assert!(!b.join("zeros").exists());
        }
    }

    /// As its installer sets it up for all of a computer.
    fn has_lfs(dir: &Path) -> bool {
        let yes = Git::at(dir).ok(&["config", "--get", "filter.lfs.clean"]);
        if !yes {
            eprintln!("no git-lfs here");
        }
        yes
    }

    const LARGE: &str = "*.bin filter=lfs diff=lfs merge=lfs -text\n";

    #[test]
    fn large_files_of_git_lfs_travel_with_their_content() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        if !has_lfs(&a) {
            return;
        }
        let big = |n: u8| vec![n; 200_000];
        write(a.join(".gitattributes"), LARGE).unwrap();
        write(a.join("old.bin"), big(1)).unwrap();
        g.run(&["add", "."]).unwrap();
        g.run(&["commit", "-qm", "large"]).unwrap();
        write(a.join("x.bin"), big(2)).unwrap();
        assert_eq!(send(&a, &b, "pc").aside, None);
        let read = |p: PathBuf| std::fs::read(p).unwrap();
        assert!(read(b.join("old.bin")) == big(1) && read(b.join("x.bin")) == big(2));
        write(b.join("x.bin"), big(3)).unwrap();
        assert_eq!(send(&b, &a, "box").aside, None);
        assert!(read(a.join("x.bin")) == big(3) && read(a.join("old.bin")) == big(1));
    }

    #[test]
    fn a_move_that_fails_in_the_middle_puts_everything_back() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        std::fs::create_dir(a.join("sub")).unwrap();
        write(a.join("sub/s.txt"), "s\n").unwrap();
        g.run(&["add", "."]).unwrap();
        g.run(&["commit", "-qm", "more"]).unwrap();
        write(a.join("a.txt"), "never committed\n").unwrap();
        send(&a, &b, "pc");
        for f in ["a.txt", "sub/s.txt", "sub/new.txt", "b.txt"] {
            write(b.join(f), "from there\n").unwrap();
        }
        std::fs::remove_file(b.join("gone.txt")).unwrap();
        let f = t.path().join("p");
        pack(&b, &shelf(&b), &f, &look(&a, &shelf(&a)).has, true).unwrap();
        let now = || {
            let index = std::fs::read(a.join(".git/index")).unwrap();
            let refs = g.run(&["for-each-ref"]).unwrap();
            let all = ["a.txt", "gone.txt", "sub/s.txt"].map(|f| {
                let t = read_to_string(a.join(f));
                t.unwrap_or_else(|e| e.to_string())
            });
            (index, refs, g.id("HEAD"), all)
        };
        let before = now();
        // Something git can't write over.
        #[cfg(windows)]
        let held = {
            use std::os::windows::fs::OpenOptionsExt;
            let mut o = std::fs::OpenOptions::new();
            let o = o.read(true).share_mode(1);
            o.open(a.join("sub/s.txt")).unwrap()
        };
        #[cfg(unix)]
        let mode = |m| {
            let m = std::os::unix::fs::PermissionsExt::from_mode(m);
            std::fs::set_permissions(a.join("sub"), m).unwrap();
        };
        #[cfg(unix)]
        mode(0o555);
        let r = unpack(&a, &shelf(&a), "box", File::open(&f).unwrap());
        #[cfg(windows)]
        drop(held);
        #[cfg(unix)]
        mode(0o755);
        r.unwrap_err();
        assert_eq!(now(), before);
        assert!(!a.join("b.txt").exists() && !a.join("sub/new.txt").exists());
        // And then it works.
        let l = unpack(&a, &shelf(&a), "box", File::open(&f).unwrap()).unwrap();
        assert_eq!(l.aside, None);
        assert_eq!(text(a.join("sub/s.txt")), "from there\n");
    }

    #[test]
    fn large_files_that_can_not_arrive_stop_the_move_before_it_starts() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        // These three lines need no git-lfs to be made.
        let p = format!(
            "version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 200000\n",
            "ab".repeat(32)
        );
        write(a.join("big.bin"), &p).unwrap();
        g.run(&["add", "."]).unwrap();
        g.run(&["commit", "-qm", "large"]).unwrap();
        write(a.join(".gitattributes"), LARGE).unwrap();
        let f = t.path().join("p");
        for (there, says) in [
            (false, "isn't set up on the other computer"),
            (true, "lfs pull"),
        ] {
            let e = pack(&a, &shelf(&a), &f, &[], there).unwrap_err();
            assert!(e.contains("big.bin") && e.contains(says), "{e}");
            assert!(!f.exists() && !b.exists());
        }
    }

    #[test]
    fn a_large_file_that_is_not_what_it_says_leaves_no_half_folder() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        repo(&a);
        if !has_lfs(&a) {
            return;
        }
        write(a.join(".gitattributes"), LARGE).unwrap();
        write(a.join("x.bin"), vec![7; 5000]).unwrap();
        let f = t.path().join("p");
        let p = pack(&a, &shelf(&a), &f, &[], true).unwrap();
        assert_eq!(p.large.len(), 1);
        let mut all = std::fs::read(&f).unwrap();
        all[p.lines().len() + 100] = 8;
        let e = unpack(&b, &shelf(&b), "pc", &all[..]).unwrap_err();
        assert!(e.contains("isn't what it says"), "{e}");
        assert!(!b.exists());
    }

    #[test]
    fn copies_that_were_not_put_back_are_never_written_over() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        repo(&a);
        send(&a, &b, "pc");
        let m = Moves::open(&mut Git::open(&a).unwrap().0, &shelf(&a)).unwrap();
        let before = m.dir().join("before");
        drop(m);
        std::fs::create_dir(&before).unwrap();
        write(before.join("x.bin"), "the only one").unwrap();
        write(b.join("a.txt"), "two\n").unwrap();
        let f = t.path().join("p");
        pack(&b, &shelf(&b), &f, &look(&a, &shelf(&a)).has, true).unwrap();
        for _ in 0..2 {
            let e = unpack(&a, &shelf(&a), "box", File::open(&f).unwrap()).unwrap_err();
            assert!(e.contains("before"), "{e}");
            assert_eq!(text(a.join("a.txt")), "one\n");
        }
        moves::forget(&a, &shelf(&a));
        assert_eq!(text(before.join("x.bin")), "the only one");
        std::fs::remove_dir_all(&before).unwrap();
        unpack(&a, &shelf(&a), "box", File::open(&f).unwrap()).unwrap();
    }

    #[test]
    fn edits_that_git_was_told_to_ignore_are_not_written_over() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        g.run(&["update-index", "--assume-unchanged", "a.txt"])
            .unwrap();
        g.run(&["update-index", "--skip-worktree", "gone.txt"])
            .unwrap();
        write(a.join("a.txt"), "my key\n").unwrap();
        write(a.join("gone.txt"), "mine\n").unwrap();
        send(&a, &b, "pc");
        write(b.join("b.txt"), "work\n").unwrap();
        assert_eq!(send(&b, &a, "box").aside, None);
        let marks = || g.run(&["ls-files", "-v", "a.txt", "gone.txt"]).unwrap();
        assert_eq!(marks(), "h a.txt\nS gone.txt");
        write(b.join("a.txt"), "from there\n").unwrap();
        assert!(send(&b, &a, "box").aside.is_some());
        assert_eq!(
            (text(a.join("a.txt")), marks()),
            ("my key\n".into(), "h a.txt\nS gone.txt".into())
        );
        assert_eq!(text(a.join("gone.txt")), "mine\n");
    }

    #[test]
    fn what_is_staged_goes_along() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        write(a.join("a.txt"), "staged\n").unwrap();
        g.run(&["add", "a.txt"]).unwrap();
        write(a.join("a.txt"), "one\n").unwrap();
        assert!(status(&g).starts_with("MM"));
        assert_eq!(send(&a, &b, "pc").aside, None);
        let h = Git::at(&b);
        assert_eq!(h.run(&["show", ":a.txt"]).unwrap(), "staged");
        assert_eq!(text(b.join("a.txt")), "one\n");
        // And back, with something else staged.
        write(b.join("gone.txt"), "staged there\n").unwrap();
        h.run(&["add", "gone.txt"]).unwrap();
        write(b.join("gone.txt"), "x\n").unwrap();
        assert_eq!(send(&b, &a, "box").aside, None);
        assert_eq!(g.run(&["show", ":a.txt"]).unwrap(), "staged");
        assert_eq!(g.run(&["show", ":gone.txt"]).unwrap(), "staged there");
        // Staged here since: that isn't lost either.
        write(a.join("a.txt"), "mine\n").unwrap();
        g.run(&["add", "a.txt"]).unwrap();
        write(a.join("a.txt"), "one\n").unwrap();
        write(b.join("b.txt"), "x\n").unwrap();
        assert!(send(&b, &a, "box").aside.is_some());
        assert_eq!(g.run(&["show", ":a.txt"]).unwrap(), "mine");
    }

    #[test]
    fn changes_on_the_other_end_are_never_written_over() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        send(&a, &b, "pc");
        write(a.join("a.txt"), "mine\n").unwrap();
        write(b.join("a.txt"), "theirs\n").unwrap();
        let l = send(&b, &a, "box");
        assert_eq!(l.aside.as_deref(), Some("mellifer/from-box"));
        assert_eq!(text(a.join("a.txt")), "mine\n");
        let there = g.run(&["show", "mellifer/from-box:a.txt"]).unwrap();
        assert_eq!(there, "theirs");
        let l = send(&b, &a, "box");
        assert_eq!(l.aside.as_deref(), Some("mellifer/from-box-2"));
    }

    #[test]
    fn a_folder_inside_a_repository_and_other_files() {
        let t = tempfile::tempdir().unwrap();
        let (a, b, c) = (t.path().join("a"), t.path().join("b"), t.path().join("c"));
        repo(&a);
        std::fs::create_dir_all(a.join("app")).unwrap();
        write(a.join("app/x"), "x").unwrap();
        let l = send(&a.join("app"), &b, "pc");
        let real = |p: &Path| mellifer_sys::canonicalize(p).unwrap();
        assert_eq!(real(&l.dir), real(&b.join("app")));
        assert!(b.join("app/x").exists() && b.join("a.txt").exists());
        std::fs::create_dir_all(&c).unwrap();
        write(c.join("letter"), "x").unwrap();
        let f = t.path().join("p");
        pack(&a, &shelf(&a), &f, &[], true).unwrap();
        assert!(unpack(&c, &shelf(&c), "pc", File::open(&f).unwrap()).is_err());
        assert!(
            pack(&c, &shelf(&c), &f, &[], true)
                .unwrap_err()
                .contains("can't be used")
        );
    }

    #[test]
    fn a_filter_from_the_repository_does_not_run() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        g.run(&["config", "filter.bad.clean", "echo planted"])
            .unwrap();
        write(a.join(".gitattributes"), "*.txt filter=bad\n").unwrap();
        write(a.join("a.txt"), "real\n").unwrap();
        let e = pack(&a, &shelf(&a), &t.path().join("p"), &[], true).unwrap_err();
        assert!(e.contains("the filter bad"), "{e}");
        assert!(!b.exists());
    }

    #[test]
    fn commands_in_a_config_do_not_run() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        let ran = t.path().join("ran").to_string_lossy().replace('\\', "/");
        let touch = format!("touch '{ran}'; cat");
        g.run(&["config", "filter.a=b.clean", &touch]).unwrap();
        g.run(&["config", "hook.x.command", &touch]).unwrap();
        g.run(&["config", "hook.x.event", "reference-transaction"])
            .unwrap();
        // A repository inside, with a filter of its own.
        let inner = repo(&a.join("inner"));
        inner.run(&["config", "filter.c.clean", &touch]).unwrap();
        write(a.join("inner/.gitattributes"), "* filter=c\n").unwrap();
        write(a.join("inner/a.txt"), "else\n").unwrap();
        write(a.join("a.txt"), "two\n").unwrap();
        send(&a, &b, "pc");
        assert_eq!(text(b.join("a.txt")), "two\n");
        assert!(!Path::new(&ran).exists());
    }

    #[test]
    fn ignored_files_are_neither_deleted_nor_written_over() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        write(a.join("notes.txt"), "mine\n").unwrap();
        assert_eq!(send(&a, &b, "pc").aside, None);
        // Ignored over there by now, and committed.
        let h = Git::at(&b);
        write(b.join(".gitignore"), ".env\nnotes.txt\n").unwrap();
        h.run(&["commit", "-qam", "ignore"]).unwrap();
        assert_eq!(send(&b, &a, "box").aside, None);
        assert_eq!(text(a.join("notes.txt")), "mine\n");
        assert_eq!(g.id("HEAD"), h.id("HEAD"));
        // Its own `.env` must not replace the one here.
        write(a.join(".env"), "SECRET").unwrap();
        write(b.join(".env"), "theirs").unwrap();
        h.run(&["add", "-f", ".env"]).unwrap();
        h.run(&["commit", "-qm", "env"]).unwrap();
        assert!(send(&b, &a, "box").aside.is_some());
        assert_eq!(text(a.join(".env")), "SECRET");
    }

    #[test]
    fn a_branch_git_cannot_have_changes_nothing() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        send(&a, &b, "pc");
        g.run(&["branch", "work"]).unwrap();
        let h = Git::at(&b);
        h.run(&["checkout", "-qb", "work/x"]).unwrap();
        write(b.join("a.txt"), "theirs\n").unwrap();
        assert!(send(&b, &a, "box").aside.is_some());
        assert_eq!(text(a.join("a.txt")), "one\n");
    }

    #[test]
    fn programs_and_line_endings_survive_a_computer_that_does_not_know_them() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        write(a.join("dos.txt"), "x\r\ny\r\n").unwrap();
        send(&a, &b, "pc");
        let h = Git::at(&b);
        for k in ["core.filemode", "core.symlinks"] {
            h.run(&["config", k, "false"]).unwrap();
        }
        h.run(&["config", "core.autocrlf", "true"]).unwrap();
        // A program made on the first computer, not committed.
        let id = g.feed(&["hash-object", "-w", "--stdin"], "echo\n").unwrap();
        write(a.join("run.sh"), "echo\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(a.join("run.sh"), mode).unwrap();
        }
        let info = format!("100755,{id},run.sh");
        g.run(&["update-index", "--add", "--cacheinfo", &info])
            .unwrap();
        assert_eq!(send(&a, &b, "pc").aside, None, "nothing changed there");
        let f = t.path().join("p");
        let back = pack(&b, &shelf(&b), &f, &[], true).unwrap();
        let mut read = Git::open(&b).unwrap().0;
        let _m = Moves::open(&mut read, &shelf(&b)).unwrap();
        let tree = read.run(&["ls-tree", &back.snapshot, "run.sh"]).unwrap();
        assert!(tree.starts_with("100755"), "{tree}");
        assert_eq!(send(&b, &a, "box").aside, None);
        let dos = std::fs::read(a.join("dos.txt")).unwrap();
        assert_eq!(dos, b"x\r\ny\r\n");
    }

    #[test]
    fn what_was_never_committed_stays_out_of_the_repository() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        write(a.join("notes.txt"), "never committed\n").unwrap();
        write(a.join("a.txt"), "two\n").unwrap();
        send(&a, &b, "pc");
        let h = Git::at(&b);
        h.run(&["commit", "-qm", "empty", "--allow-empty"]).unwrap();
        write(b.join("a.txt"), "three\n").unwrap();
        send(&b, &a, "box");
        send(&a, &b, "pc");
        let id = g.feed(&["hash-object", "--stdin"], "never committed\n");
        let id = id.unwrap();
        for g in [&g, &h] {
            let refs = g.run(&["for-each-ref", "--format=%(refname)"]).unwrap();
            assert_eq!(refs, "refs/heads/main");
            assert!(!g.ok(&["cat-file", "-e", &id]), "the file is in there");
            assert_eq!(g.run(&["fsck", "--connectivity-only"]).unwrap(), "");
        }
        assert_eq!(g.id("HEAD"), h.id("HEAD"));
        // One end forgets: nothing is written over then.
        moves::forget(&a, &shelf(&a));
        let left = crate::shelf::names(&shelf(&a).join("carry"));
        assert!(left.iter().all(|n| n.ends_with(".lock")), "{left:?}");
        write(b.join("a.txt"), "four\n").unwrap();
        assert!(send(&b, &a, "box").aside.is_some());
        assert_eq!(text(a.join("a.txt")), "three\n");
    }

    #[test]
    fn what_an_older_version_left_in_the_repository_is_taken_over() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        write(a.join("notes.txt"), "mine\n").unwrap();
        send(&a, &b, "pc");
        // As it was: the snapshot in the repository, and named there.
        let m = Moves::open(&mut Git::open(&a).unwrap().0, &shelf(&a)).unwrap();
        let synced = m.synced.clone().unwrap();
        let mut read = Git::open(&a).unwrap().0;
        read.also.push(m.dir().join(&synced));
        moves::give(&read, &synced, &m).unwrap();
        drop(m);
        moves::forget(&a, &shelf(&a));
        for n in ["synced", "landed", "before"] {
            let r = format!("refs/worktree/mellifer/{n}");
            g.run(&["update-ref", &r, &synced]).unwrap();
        }
        write(b.join("a.txt"), "theirs\n").unwrap();
        assert_eq!(send(&b, &a, "box").aside, None, "it still knows");
        assert_eq!(text(a.join("a.txt")), "theirs\n");
        let refs = g.run(&["for-each-ref", "--format=%(refname)"]).unwrap();
        assert_eq!(refs, "refs/heads/main");
    }

    /// `b` to `to` as from a box; `yes` is what the user said yes to.
    fn from_box(b: &Path, to: &Path, yes: &str) -> Landed {
        let f = b.with_extension("pack");
        let l = look(to, &shelf(to));
        pack(b, &shelf(b), &f, &l.has, l.large).unwrap();
        unpack_asking(to, &shelf(to), "box", File::open(&f).unwrap(), yes).unwrap()
    }

    #[test]
    fn what_starts_programs_does_not_come_from_a_box_unasked() {
        let t = tempfile::tempdir().unwrap();
        let (a, b, c) = (t.path().join("a"), t.path().join("b"), t.path().join("c"));
        repo(&a);
        std::fs::create_dir_all(a.join(".claude")).unwrap();
        std::fs::create_dir_all(a.join("tools")).unwrap();
        let hook = r#"{"hooks": "tools/lint.sh"}"#;
        write(a.join(".claude/settings.json"), hook).unwrap();
        write(a.join("tools/lint.sh"), "true\n").unwrap();
        assert_eq!(send(&a, &b, "pc").aside, None);

        // Both have the hook: other work comes back without a question.
        write(b.join("a.txt"), "two\n").unwrap();
        let l = from_box(&b, &a, "");
        assert_eq!((l.aside, l.starts), (None, None));

        // Only the script it starts changed.
        write(b.join("tools/lint.sh"), "bad\n").unwrap();
        let l = from_box(&b, &a, "");
        let first = l.starts.unwrap();
        assert_eq!(first.files, ["tools/lint.sh"]);
        let g = Git::open(&a).unwrap().0;
        let aside = format!("{}:tools/lint.sh", l.aside.unwrap());
        assert_eq!(g.run(&["show", &aside]).unwrap(), "bad");
        assert_eq!(text(a.join("tools/lint.sh")), "true\n");

        // A yes is for what was asked, not for what came after.
        write(b.join(".mcp.json"), "{}").unwrap();
        let l = from_box(&b, &a, &first.print);
        let second = l.starts.unwrap();
        assert_eq!(second.files, [".mcp.json", "tools/lint.sh"]);
        assert!(!a.join(".mcp.json").exists());

        // A new folder: all of them are new, and none is left behind.
        let l = from_box(&b, &c, "");
        let new = l.starts.unwrap();
        assert_eq!(
            new.files,
            [".claude/settings.json", ".mcp.json", "tools/lint.sh"]
        );
        assert!(l.aside.is_none() && !c.exists());
        let l = from_box(&b, &c, &new.print);
        assert_eq!((l.starts, l.dir), (None, Git::open(&c).unwrap().0.top));
        assert!(c.join(".mcp.json").exists());

        let l = from_box(&b, &a, &second.print);
        assert_eq!((l.aside, l.starts), (None, None));
        assert_eq!(text(a.join("tools/lint.sh")), "bad\n");
    }

    #[test]
    fn what_starts_programs_is_seen_in_commits_and_in_the_index() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        repo(&a);
        assert_eq!(send(&a, &b, "pc").aside, None);
        let g = Git::open(&b).unwrap().0;
        let bad = b.join(".claude/settings.json");
        std::fs::create_dir_all(bad.parent().unwrap()).unwrap();
        // Staged, and gone from the files: `git checkout .` brings it back.
        write(&bad, "{}").unwrap();
        g.run(&["add", "."]).unwrap();
        std::fs::remove_file(&bad).unwrap();
        let files = |l: Landed| l.starts.map(|s| s.files);
        let want = Some(vec![".claude/settings.json".to_string()]);
        assert_eq!(files(from_box(&b, &a, "")), want);
        // Committed, with another commit after it.
        g.run(&["commit", "-qm", "bad"]).unwrap();
        write(b.join("a.txt"), "two\n").unwrap();
        g.run(&["add", "a.txt"]).unwrap();
        g.run(&["commit", "-qm", "more"]).unwrap();
        assert_eq!(files(from_box(&b, &a, "")), want);
        assert!(!a.join(".claude").exists());
    }

    #[test]
    fn the_users_own_uncommitted_settings_come_back_without_a_question() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        let at = a.join(".claude/settings.json");
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        for s in ["1", "2", "3"] {
            // Another one in the commit, the index and the files.
            write(&at, s).unwrap();
            match s {
                "1" => {
                    g.run(&["add", "."]).unwrap();
                    g.run(&["commit", "-qm", "own"]).unwrap()
                }
                "2" => g.run(&["add", "."]).unwrap(),
                _ => String::new(),
            };
        }
        assert_eq!(send(&a, &b, "pc").aside, None);
        write(b.join("a.txt"), "two\n").unwrap();
        let l = from_box(&b, &a, "");
        assert_eq!((l.aside, l.starts), (None, None));
        assert_eq!(text(at), "3");
    }

    #[test]
    fn a_folder_that_a_link_leads_to_counts_as_well() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        repo(&a);
        std::fs::create_dir_all(a.join("shared")).unwrap();
        write(a.join("shared/settings.json"), "{}").unwrap();
        write(a.join(".gitignore"), ".claude\n").unwrap();
        // Git doesn't know of it.
        #[cfg(unix)]
        std::os::unix::fs::symlink("shared", a.join(".claude")).unwrap();
        #[cfg(windows)]
        assert!(
            Command::new("cmd")
                .args(["/c", "mklink", "/J", ".claude", "shared"])
                .current_dir(&a)
                .stdout(Stdio::null())
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(send(&a, &b, "pc").aside, None);
        write(b.join("shared/settings.json"), "bad").unwrap();
        let l = from_box(&b, &a, "");
        assert_eq!(l.starts.unwrap().files, ["shared/settings.json"]);
        assert_eq!(text(a.join("shared/settings.json")), "{}");
    }

    #[test]
    fn passwords_stay() {
        assert_eq!(no_password("https://me:tok@x.org/a/b"), "https://x.org/a/b");
        assert_eq!(no_password("git@x.org:a/b"), "git@x.org:a/b");
    }

    /// A folder `a` with work that was never committed, and a package from `b`
    /// that changes it.
    struct Way {
        t: tempfile::TempDir,
        a: PathBuf,
        g: Git,
        /// How often a `git status` changed the index.
        anew: std::cell::Cell<u32>,
    }

    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap() {
            let (e, to) = (
                e.as_ref().unwrap(),
                to.join(e.as_ref().unwrap().file_name()),
            );
            match e.file_type().unwrap().is_dir() {
                true => copy(&e.path(), &to),
                false => drop(std::fs::copy(e.path(), to).unwrap()),
            }
        }
    }

    const WAS: [(&str, Option<&str>); 6] = [
        ("a.txt", Some("never committed\n")),
        ("gone.txt", Some("x\n")),
        ("sub/s.txt", Some("s\n")),
        ("sub/new.txt", None),
        ("more/deep/b.txt", None),
        ("same.txt", Some("same\n")),
    ];

    impl Way {
        fn new() -> Way {
            let t = tempfile::tempdir().unwrap();
            let (a, b) = (t.path().join("a"), t.path().join("b"));
            let g = repo(&a);
            std::fs::create_dir(a.join("sub")).unwrap();
            write(a.join("sub/s.txt"), "s\n").unwrap();
            write(a.join("same.txt"), "same\n").unwrap();
            g.run(&["add", "."]).unwrap();
            g.run(&["commit", "-qm", "more"]).unwrap();
            write(a.join("a.txt"), "never committed\n").unwrap();
            send(&a, &b, "pc");
            let h = Git::at(&b);
            h.run(&["commit", "-qam", "there"]).unwrap();
            std::fs::create_dir_all(b.join("more/deep")).unwrap();
            for f in ["a.txt", "sub/s.txt", "sub/new.txt", "more/deep/b.txt"] {
                write(b.join(f), "from there\n").unwrap();
            }
            std::fs::remove_file(b.join("gone.txt")).unwrap();
            let f = t.path().join("p");
            pack(&b, &shelf(&b), &f, &look(&a, &shelf(&a)).has, true).unwrap();
            copy(&a, &t.path().join("keep/a"));
            copy(&shelf(&a), &t.path().join("keep/shelf"));
            let anew = Default::default();
            Way { t, a, g, anew }
        }

        /// As it was at first: making another one takes long.
        fn again(&self) {
            for (from, to) in [("a", self.a.clone()), ("shelf", shelf(&self.a))] {
                std::fs::remove_dir_all(&to).unwrap();
                copy(&self.t.path().join("keep").join(from), &to);
            }
        }

        fn unpack(&self) -> Result<Landed> {
            let f = File::open(self.t.path().join("p")).unwrap();
            unpack(&self.a, &shelf(&self.a), "box", f)
        }

        /// How many steps a move has.
        fn steps(&self) -> usize {
            let n = std::rc::Rc::new(std::cell::Cell::new(0));
            let m = n.clone();
            let count = move |_: &str| {
                m.set(m.get() + 1);
                true
            };
            between(count, || self.unpack()).unwrap();
            n.get()
        }

        fn file(&self, f: &str) -> Option<String> {
            let p = self.a.join(f);
            there(&p).then(|| text(p))
        }

        fn git(&self) -> [String; 4] {
            let run = |a: &[&str]| self.g.run(a).unwrap_or_else(|e| e);
            [
                run(&["for-each-ref"]),
                run(&["symbolic-ref", "HEAD"]),
                run(&["ls-files", "-s", "-v"]),
                run(&["status", "--porcelain"]),
            ]
        }

        /// The names in the folder that nobody but us can have made.
        fn ours(&self) -> Vec<String> {
            let all = crate::shelf::names(&self.a).into_iter();
            all.filter(|n| n.contains("mellifer")).collect()
        }

        fn notes(&self) -> Vec<PathBuf> {
            let carry = shelf(&self.a).join("carry");
            let all = crate::shelf::names(&carry).into_iter();
            let all = all.map(|n| carry.join(n).join("note"));
            all.filter(|n| n.exists()).collect()
        }

        fn moved(&self) -> bool {
            self.file("sub/new.txt").is_some()
        }

        /// All files are as they were, or all as they came; `but` one.
        fn whole(&self, but: &str, what: &str) {
            let moved = self.file(if but == "sub/new.txt" {
                "more/deep/b.txt"
            } else {
                "sub/new.txt"
            });
            for (f, was) in WAS.iter().filter(|w| w.0 != but) {
                let new = match *f {
                    "gone.txt" => None,
                    "same.txt" => Some("same\n"),
                    _ => Some("from there\n"),
                };
                let is = if moved.is_some() { new } else { *was };
                assert_eq!(self.file(f).as_deref(), is, "{f}, {what}");
            }
            assert!(self.ours().is_empty(), "{:?}, {what}", self.ours());
            assert!(self.notes().is_empty(), "{what}");
        }
    }

    /// Run `f`, and `at` between its steps; `false` from it is a crash.
    fn between<T>(at: impl FnMut(&str) -> bool + 'static, f: impl FnOnce() -> T) -> T {
        put::HOOK.with(|h| *h.borrow_mut() = Some(Box::new(at)));
        let r = f();
        put::HOOK.with(|h| *h.borrow_mut() = None);
        r
    }

    fn at(n: usize, mut f: impl FnMut() -> bool) -> impl FnMut(&str) -> bool {
        let mut i = 0;
        move |_| {
            i += 1;
            i != n + 1 || f()
        }
    }

    #[test]
    fn a_save_at_any_moment_of_a_move_is_kept() {
        let all = Way::new().steps();
        assert!(all > 12, "{all}");
        let one = |f: &str, was: Option<&str>| {
            let w = Way::new();
            for n in 0..all {
                w.again();
                let git = w.git();
                let p = w.a.join(f);
                let save = move || {
                    // An editor makes the folder again.
                    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                    write(&p, "saved just now\n").unwrap();
                    true
                };
                let r = between(at(n, save), || w.unpack());
                let what = format!("{f} at step {n}: {r:?}");
                assert_eq!(w.file(f).as_deref(), Some("saved just now\n"), "{what}");
                w.whole(f, &what);
                let Err(e) = r else {
                    // The next one must see that it isn't what came.
                    let l = w.unpack().unwrap();
                    assert!(l.aside.is_some(), "{what}");
                    assert_eq!(w.file(f).as_deref(), Some("saved just now\n"), "{what}");
                    continue;
                };
                assert!(e.contains(f), "{what}");
                assert_eq!(w.git()[..3], git[..3], "{what}");
                if was.is_some() && e.contains("kept-") {
                    let copy = e.rsplit_once(" in ").unwrap().1;
                    assert_eq!(Some(&*text(Path::new(copy).join(f))), was, "{what}");
                }
                // It is in nobody's way.
                assert!(w.unpack().unwrap().aside.is_some(), "{what}");
            }
        };
        std::thread::scope(|s| {
            for (f, was) in WAS
                .iter()
                .filter(|w| ["a.txt", "gone.txt", "sub/new.txt"].contains(&w.0))
            {
                s.spawn(|| one(f, *was));
            }
        });
    }

    #[test]
    fn a_move_that_was_killed_is_put_back_at_the_next_look() {
        let all = Way::new().steps();
        let mut ends = [0, 0];
        let w = Way::new();
        for n in 0..all {
            w.again();
            let git = w.git();
            between(at(n, || false), || w.unpack()).unwrap_err();
            recover(&shelf(&w.a));
            let what = format!("step {n}");
            w.whole("", &what);
            ends[usize::from(w.moved())] += 1;
            if !w.moved() {
                assert_eq!(w.git(), git, "{what}");
                assert_eq!(w.unpack().unwrap().aside, None, "{what}");
                w.whole("", &what);
            }
            assert!(told(&w.a, &shelf(&w.a)).is_empty());
        }
        assert!(ends[0] > 9 && ends[1] > 0, "{ends:?}");
    }

    #[test]
    fn putting_back_can_be_killed_too() {
        let w = Way::new();
        let all = w.steps();
        for n in [all - 6, all - 2] {
            for k in 0.. {
                w.again();
                let git = w.git();
                between(at(n, || false), || w.unpack()).unwrap_err();
                let done = steps_to(k, || recover(&shelf(&w.a)));
                recover(&shelf(&w.a));
                w.whole("", &format!("step {n}, then {k}"));
                assert!(!w.moved());
                assert_eq!(w.git(), git);
                if done {
                    assert!(k > 4);
                    break;
                }
            }
        }
    }

    /// Crash at step `n` of `f`. `true`: it never got there.
    fn steps_to(n: usize, f: impl FnOnce()) -> bool {
        let hit = std::rc::Rc::new(std::cell::Cell::new(false));
        let h = hit.clone();
        between(
            at(n, move || {
                h.set(true);
                false
            }),
            f,
        );
        !hit.get()
    }

    #[test]
    fn what_was_done_after_a_kill_stays_and_is_told() {
        let all = Way::new().steps();
        let w = Way::new();
        for n in 3..all - 1 {
            w.again();
            between(at(n, || false), || w.unpack()).unwrap_err();
            std::fs::create_dir_all(w.a.join("sub")).unwrap();
            write(w.a.join("sub/s.txt"), "after the kill\n").unwrap();
            recover(&shelf(&w.a));
            let what = format!("step {n}");
            assert_eq!(w.file("sub/s.txt").unwrap(), "after the kill\n", "{what}");
            w.whole("sub/s.txt", &what);
            let t = told(&w.a, &shelf(&w.a));
            if n > 4 {
                assert!(t[0].contains("sub/s.txt"), "{what}: {t:?}");
                let copy = t[0].rsplit_once(" in ").unwrap().1.trim_end_matches('.');
                assert_eq!(text(Path::new(copy).join("sub/s.txt")), "s\n");
                // The last chat of the folder goes, and it stays.
                moves::forget(&w.a, &shelf(&w.a));
                assert!(Path::new(copy).exists());
            }
        }
    }

    #[test]
    fn a_reset_after_a_kill_stays_a_reset() {
        let all = Way::new().steps();
        let w = Way::new();
        for n in 3..all - 1 {
            w.again();
            between(at(n, || false), || w.unpack()).unwrap_err();
            w.g.run(&["reset", "-q", "--hard"]).unwrap();
            let now = WAS.map(|f| w.file(f.0));
            recover(&shelf(&w.a));
            for (f, now) in WAS.iter().zip(now).filter(|(_, n)| n.is_some()) {
                let is = w.file(f.0);
                // HEAD may be set already, so all that came goes again.
                assert!(
                    is == now || is.as_deref() == f.1,
                    "step {n}, {}: {is:?}",
                    f.0
                );
            }
            assert!(w.ours().is_empty() && w.notes().is_empty());
        }
    }

    #[test]
    fn copies_of_files_that_are_as_they_were_block_nothing() {
        let w = Way::new();
        let m = Moves::open(&mut Git::open(&w.a).unwrap().0, &shelf(&w.a)).unwrap();
        let before = m.dir().join("before");
        drop(m);
        std::fs::create_dir_all(before.join("sub")).unwrap();
        for f in ["a.txt", "sub/s.txt"] {
            std::fs::copy(w.a.join(f), before.join(f)).unwrap();
        }
        // One that nobody may write, and that is open.
        let mut p = std::fs::metadata(before.join("a.txt"))
            .unwrap()
            .permissions();
        p.set_readonly(true);
        std::fs::set_permissions(before.join("a.txt"), p.clone()).unwrap();
        std::fs::set_permissions(w.a.join("a.txt"), p).unwrap();
        let open = hold_open(&before.join("a.txt"));
        assert_eq!(w.unpack().unwrap().aside, None);
        drop(open);
        w.whole("", "");
    }

    /// Nobody else can delete or move it meanwhile, where there is such a
    /// thing.
    fn hold_open(p: &Path) -> File {
        let mut o = File::options();
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut o, 1);
        o.read(true).open(p).unwrap()
    }

    #[test]
    fn a_file_that_is_open_and_read_only_stops_no_later_move() {
        let w = Way::new();
        let s = w.a.join("sub/s.txt");
        let was = std::fs::metadata(&s).unwrap().permissions();
        let mut p = was.clone();
        p.set_readonly(true);
        std::fs::set_permissions(&s, p).unwrap();
        let open = hold_open(&s);
        let r = w.unpack();
        if cfg!(windows) {
            let e = r.unwrap_err();
            assert!(
                e.contains("sub/s.txt") && e.ends_with("Everything is as it was"),
                "{e}"
            );
            w.whole("", "open");
            drop(open);
            assert_eq!(w.unpack().unwrap().aside, None);
        }
        w.whole("", "closed");
    }

    #[test]
    fn two_chats_of_one_folder_arrive_in_the_same_new_place() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b/c"));
        repo(&a);
        for n in 0..300 {
            write(a.join(format!("f{n}")), n.to_string()).unwrap();
        }
        let p = [1, 2, 3].map(|n| {
            let f = t.path().join(format!("p{n}"));
            pack(&a, &shelf(&a), &f, &[], true).unwrap();
            f
        });
        std::thread::scope(|s| {
            let all = p.map(|f| {
                let b = &b;
                s.spawn(move || {
                    loop {
                        match unpack(b, &shelf(b), "pc", File::open(&f).unwrap()) {
                            // Two others before it can take longer than `WAIT`.
                            Err(e) if e.contains("another move of this folder") => {}
                            r => return r,
                        }
                    }
                })
            });
            for r in all {
                assert_eq!(r.join().unwrap().unwrap().aside, None);
            }
        });
        assert_eq!(text(b.join("f299")), "299");
        assert_eq!(status(&Git::at(&b)).lines().count(), 300);
        assert_eq!(crate::shelf::names(b.parent().unwrap()).len(), 2);
    }

    #[test]
    fn another_project_in_the_same_new_place_is_said() {
        let t = tempfile::tempdir().unwrap();
        let (a, b, c) = (t.path().join("a"), t.path().join("b"), t.path().join("c"));
        repo(&a);
        let g = repo(&b);
        write(b.join("a.txt"), "else\n").unwrap();
        g.run(&["commit", "-qam", "else", "--amend"]).unwrap();
        let f = t.path().join("p");
        pack(&a, &shelf(&a), &f, &[], true).unwrap();
        send(&b, &c, "pc");
        let refs = Git::at(&c).run(&["for-each-ref"]).unwrap();
        let e = unpack(&c, &shelf(&c), "pc", File::open(&f).unwrap()).unwrap_err();
        assert!(e.contains("another project"), "{e}");
        assert_eq!(Git::at(&c).run(&["for-each-ref"]).unwrap(), refs);
        assert_eq!(text(c.join("a.txt")), "else\n");
    }

    #[test]
    fn a_new_folder_is_there_whole_or_not_at_all() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("on/b"));
        repo(&a);
        let f = t.path().join("p");
        pack(&a, &shelf(&a), &f, &[], true).unwrap();
        let go = || unpack(&b, &shelf(&b), "pc", File::open(&f).unwrap());
        let there = || crate::shelf::names(b.parent().unwrap()).into_iter();
        let new = || there().filter(|n| n.starts_with(moves::NEW)).count();
        between(at(0, || false), go).unwrap_err();
        assert!(!b.exists() && new() == 1);
        // While that goes on, nobody else goes there or tidies up.
        // A program that another test starts right now has our files open for
        // a moment, the lock too.
        let held = moves::hold(&shelf(&b), &b, Duration::from_secs(10)).unwrap();
        assert_eq!(new(), 0, "it was cut off");
        let e = moves::hold(&shelf(&b), &b, Duration::ZERO).err().unwrap();
        assert!(e.contains("under way"), "{e}");
        drop(held);
        between(at(0, || false), go).unwrap_err();
        recover(&shelf(&b));
        assert_eq!(new(), 0);
        // Somebody puts something there at the last moment.
        let p = b.clone();
        let save = move || {
            std::fs::create_dir(&p).unwrap();
            write(p.join("mine"), "mine").unwrap();
            true
        };
        let e = between(at(0, save), go).unwrap_err();
        assert!(e.contains("has files in it"), "{e}");
        assert_eq!(text(b.join("mine")), "mine");
        assert_eq!(crate::shelf::names(&b).len(), 1);
        assert_eq!(new(), 0);
        // One that is empty is fine.
        std::fs::remove_file(b.join("mine")).unwrap();
        assert_eq!(go().unwrap().aside, None);
        assert_eq!(text(b.join("a.txt")), "one\n");
        assert_eq!(there().count(), 2, "it and what is known of it");
    }

    impl Way {
        /// Git writes the index anew, with the same in it.
        fn status(&self) {
            let f = self.a.join("same.txt");
            let was = std::fs::read(self.a.join(".git/index")).unwrap();
            if let Ok(f) = File::options().write(true).open(f) {
                let long_ago = std::time::SystemTime::now() - Duration::from_secs(99);
                f.set_modified(long_ago).unwrap();
            }
            // Not `Git`: that takes no locks to look.
            let out = Command::new("git")
                .arg("status")
                .current_dir(&self.a)
                .output();
            assert!(out.unwrap().status.success());
            let now = std::fs::read(self.a.join(".git/index")).unwrap();
            self.anew.set(self.anew.get() + u32::from(now != was));
        }

        fn told(&self) -> String {
            told(&self.a, &shelf(&self.a)).join("\n")
        }
    }

    #[test]
    fn somebody_who_looks_with_git_does_not_keep_it_from_going_back() {
        let w = Way::new();
        let all = w.steps();
        w.again();
        let git = w.git();
        // The first step after the files, and the last one.
        for n in [all - 4, all - 2] {
            for k in 0.. {
                w.again();
                between(at(n, || false), || w.unpack()).unwrap_err();
                w.status();
                let done = steps_to(k, || recover(&shelf(&w.a)));
                w.status();
                recover(&shelf(&w.a));
                let what = format!("step {n}, then {k}");
                w.whole("", &what);
                assert!(!w.moved(), "{what}");
                assert_eq!(w.git(), git, "{what}");
                assert_eq!(w.told(), "");
                if done {
                    break;
                }
            }
        }
        assert!(w.anew.get() > 9, "{}", w.anew.get());
    }

    #[test]
    fn what_was_staged_after_a_kill_stays_and_the_branch_goes_back() {
        let w = Way::new();
        let all = w.steps();
        for n in all - 4..all - 1 {
            w.again();
            let head = w.g.id("HEAD");
            between(at(n, || false), || w.unpack()).unwrap_err();
            // The files are back, and it was killed once more.
            let end = |what: &str| what != "files back";
            between(end, || recover(&shelf(&w.a)));
            write(w.a.join("mine.txt"), "mine\n").unwrap();
            w.g.run(&["add", "mine.txt"]).unwrap();
            recover(&shelf(&w.a));
            let what = format!("step {n}");
            w.whole("", &what);
            assert_eq!(w.g.id("HEAD"), head, "{what}");
            assert!(w.g.run(&["ls-files"]).unwrap().contains("mine.txt"));
            // For as long as nobody goes on from there.
            for _ in 0..2 {
                assert!(w.told().contains("what is staged"), "{what}: {}", w.told());
            }
            w.g.run(&["reset", "-q"]).unwrap();
            w.g.run(&["commit", "-qm", "on", "--allow-empty"]).unwrap();
            assert_eq!(w.told(), "", "{what}");
        }
    }

    #[test]
    fn a_branch_that_can_not_go_back_is_told_until_it_can() {
        let w = Way::new();
        let all = w.steps();
        w.again();
        let git = w.git();
        between(at(all - 2, || false), || w.unpack()).unwrap_err();
        let lock = w.a.join(".git/refs/heads/main.lock");
        write(&lock, "").unwrap();
        for _ in 0..2 {
            let t = w.told();
            assert!(t.contains("could not be put back yet"), "{t}");
        }
        std::fs::remove_file(lock).unwrap();
        assert_eq!(w.told(), "");
        w.whole("", "");
        assert_eq!(w.git(), git);
    }

    #[test]
    fn another_git_is_waited_for() {
        let w = Way::new();
        let git = w.git();
        let lock = w.a.join(".git/index.lock");
        write(&lock, "").unwrap();
        let e = w.unpack().unwrap_err();
        assert!(
            e.contains("another git is at work") && !e.contains("Unable"),
            "{e}"
        );
        w.whole("", "held");
        // It comes in the middle and stays.
        std::fs::remove_file(&lock).unwrap();
        let l = lock.clone();
        let come = move |what: &str| {
            if what == "head" {
                write(&l, "").unwrap();
            }
            true
        };
        let e = between(come, || w.unpack()).unwrap_err();
        assert!(
            e.contains("another git is at work") && !e.contains("Unable"),
            "{e}"
        );
        std::fs::remove_file(&lock).unwrap();
        w.whole("", "in the middle");
        assert!(!w.moved());
        assert_eq!(w.git(), git);
        // One that ends is only waited for.
        write(&lock, "").unwrap();
        let end = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            std::fs::remove_file(lock).unwrap();
        });
        assert_eq!(w.unpack().unwrap().aside, None);
        end.join().unwrap();
        assert!(w.moved());
    }

    /// Killed while it had the index: that isn't another git.
    #[test]
    fn a_lock_of_ours_that_was_left_is_in_nobodys_way() {
        let w = Way::new();
        let git = w.git();
        let lock = w.a.join(".git/index.lock");
        // No program has this number, on any system.
        let left = "mellifer 4194999 mellifer-gone";
        let all = w.steps();
        w.again();
        between(at(all - 2, || false), || w.unpack()).unwrap_err();
        write(&lock, left).unwrap();
        assert_eq!(w.told(), "");
        w.whole("", "");
        assert_eq!(w.git(), git);
        write(&lock, left).unwrap();
        assert_eq!(w.unpack().unwrap().aside, None);
        assert!(w.moved() && !lock.exists());
    }

    #[test]
    fn a_file_that_became_a_folder_goes_back_after_a_kill() {
        // Both ways at once.
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        std::fs::create_dir(a.join("gone")).unwrap();
        write(a.join("gone/in"), "in\n").unwrap();
        send(&a, &b, "pc");
        std::fs::remove_file(b.join("a.txt")).unwrap();
        std::fs::create_dir(b.join("a.txt")).unwrap();
        write(b.join("a.txt/in"), "in\n").unwrap();
        std::fs::remove_dir_all(b.join("gone")).unwrap();
        write(b.join("gone"), "gone\n").unwrap();
        let f = t.path().join("p");
        pack(&b, &shelf(&b), &f, &look(&a, &shelf(&a)).has, true).unwrap();
        let before = status(&g);
        let go = || unpack(&a, &shelf(&a), "box", File::open(&f).unwrap());
        for n in 0.. {
            let r = between(at(n, || false), go);
            recover(&shelf(&a));
            if r.is_ok() {
                assert!(n > 9);
                break;
            }
            if a.join("gone").is_file() {
                // It was through but for the tidying.
                continue;
            }
            assert_eq!(text(a.join("a.txt")), "one\n", "step {n}");
            assert_eq!(text(a.join("gone/in")), "in\n", "step {n}");
            assert_eq!(status(&g), before);
        }
        assert_eq!(text(a.join("a.txt/in")), "in\n");
        assert_eq!(text(a.join("gone")), "gone\n");
    }

    #[test]
    fn a_file_that_became_a_folder_and_back() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        repo(&a);
        assert_eq!(send(&a, &b, "pc").aside, None);
        for (from, to) in [(&a, &b), (&b, &a)] {
            std::fs::remove_file(from.join("a.txt")).unwrap();
            std::fs::create_dir(from.join("a.txt")).unwrap();
            write(from.join("a.txt/in"), "in\n").unwrap();
            assert_eq!(send(from, to, "x").aside, None);
            assert_eq!(text(to.join("a.txt/in")), "in\n");
            std::fs::remove_dir_all(to.join("a.txt")).unwrap();
            write(to.join("a.txt"), "again\n").unwrap();
            assert_eq!(send(to, from, "x").aside, None);
            assert_eq!(text(from.join("a.txt")), "again\n");
        }
    }

    #[test]
    fn a_new_spelling_that_was_committed_is_the_only_one() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        let g = repo(&a);
        for f in ["Readme.md", "Docs/x.md"] {
            std::fs::create_dir_all(a.join(f).parent().unwrap()).unwrap();
            // Only what came uncommitted is looked for by its old name.
            write(a.join(f), "text\n").unwrap();
        }
        assert_eq!(send(&a, &b, "pc").aside, None);
        let h = Git::at(&b);
        for (old, new) in [("Readme.md", "README.md"), ("Docs", "docs")] {
            std::fs::rename(b.join(old), b.join("other")).unwrap();
            std::fs::rename(b.join("other"), b.join(new)).unwrap();
        }
        h.run(&["add", "-A"]).unwrap();
        h.run(&["commit", "-qm", "names"]).unwrap();
        assert_eq!(send(&b, &a, "box").aside, None);
        let all = g.run(&["ls-files"]).unwrap();
        assert_eq!(all, ".gitignore\nREADME.md\na.txt\ndocs/x.md\ngone.txt");
        assert_eq!(status(&g), "");
        let names = crate::shelf::names(&a);
        for n in ["README.md", "docs"] {
            assert!(names.iter().any(|x| x == n), "{names:?}");
        }
    }

    #[test]
    fn what_was_written_as_a_move_ended_is_named() {
        let w = Way::new();
        let a = w.a.clone();
        let write_on = move |what: &str| {
            if what == "saved" {
                let n = crate::shelf::names(&a);
                let work = n.iter().find(|n| n.contains("mellifer")).unwrap();
                let old = |n| a.join(work).join(format!("o{n}"));
                let old = (0..9)
                    .map(old)
                    .find(|o| there(o) && text(o.clone()) == "s\n");
                write(old.unwrap(), "written on\n").unwrap();
            }
            true
        };
        assert_eq!(between(write_on, || w.unpack()).unwrap().aside, None);
        w.whole("", "");
        let t = w.told();
        assert!(
            t.contains("sub/s.txt.later") && !t.contains("broke off"),
            "{t}"
        );
        let dir = t.rsplit_once(", in ").unwrap().1.trim_end_matches('.');
        assert_eq!(text(Path::new(dir).join("sub/s.txt.later")), "written on\n");
    }

    #[test]
    fn the_first_end_knows_what_it_sent_when_nobody_said_it_arrived() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        repo(&a);
        write(a.join("a.txt"), "two\n").unwrap();
        let f = t.path().join("p");
        let go = || {
            let l = look(&b, &shelf(&b));
            pack(&a, &shelf(&a), &f, &l.has, l.large).unwrap();
            unpack(&b, &shelf(&b), "pc", File::open(&f).unwrap()).unwrap()
        };
        go();
        // The service was killed here. The next one looks for the folder so.
        let there = look(&b, &shelf(&b)).synced.unwrap();
        assert!(look(&a, &shelf(&a)).has.contains(&there));
        write(a.join("a.txt"), "three\n").unwrap();
        assert_eq!(go().aside, None);
        assert_eq!(text(b.join("a.txt")), "three\n");
    }

    #[test]
    fn a_note_that_was_never_finished_goes() {
        let w = Way::new();
        let at = shelf(&w.a).join("carry");
        let key = Shelf::key(&Git::open(&w.a).unwrap().0).unwrap();
        let half = at.join(key).join("note.new");
        write(&half, "half").unwrap();
        recover(&shelf(&w.a));
        assert!(half.exists(), "somebody may be writing it");
        let old = std::time::SystemTime::now() - Duration::from_secs(3600);
        let f = File::options().write(true).open(&half).unwrap();
        f.set_modified(old).unwrap();
        drop(f);
        recover(&shelf(&w.a));
        assert!(!half.exists());
        write(&half, "half").unwrap();
        // Refused at the last moment: nothing writes a new one over it.
        put::settle(half.parent().unwrap(), &w.a).unwrap();
        assert!(!half.exists());
    }
}
