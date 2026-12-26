//! Carries a folder's work to another computer: its commits and everything
//! that isn't committed yet, in one file.
//!
//! The same code runs on both ends (here in the daemon, there in
//! `mellifer-box`). A *snapshot* is a commit of the folder as it is, made with
//! an index of its own, so what the user has staged stays staged. The other
//! end puts the files there and leaves them uncommitted, as they were.
//!
//! `refs/worktree/mellifer/synced` remembers the last snapshot both ends had. A folder
//! that changed since is never written over: the work that arrives goes to a
//! branch next to it. Ignored files (`.env`, `node_modules`) are not carried.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const MAGIC: &str = "mellifer-carry 1";
// Each linked worktree has its own.
const SYNCED: &str = "refs/worktree/mellifer/synced";
/// The folder as it looked here right after a package was put there. Line
/// endings can make it differ from [`SYNCED`].
const LANDED: &str = "refs/worktree/mellifer/landed";
/// The folder before the last package, in case that went wrong.
const BEFORE: &str = "refs/worktree/mellifer/before";
const OUT: &str = "refs/worktree/mellifer/out";
const IN: &str = "refs/worktree/mellifer/in";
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

pub(crate) struct Git {
    pub(crate) top: PathBuf,
    /// Settings that keep git from running what a config says.
    safe: Vec<(String, String)>,
    /// Filters the repository's own config sets.
    filters: Vec<String>,
    index: Option<PathBuf>,
}

/// Runs of git here must never start a command that a repository names: an
/// agent can write there.
const SAFE: [(&str, &str); 8] = [
    ("core.fsmonitor", "false"),
    ("core.hooksPath", "/dev/null"),
    ("core.alternateRefsCommand", ":"),
    ("core.sshCommand", "false"),
    ("gc.auto", "0"),
    ("maintenance.auto", "false"),
    ("submodule.recurse", "false"),
    ("fetch.recurseSubmodules", "false"),
];

impl Git {
    fn at(dir: &Path) -> Git {
        Git {
            top: dir.into(),
            safe: SAFE.map(|(k, v)| (k.into(), v.into())).into(),
            filters: Vec::new(),
            index: None,
        }
    }

    /// The repository `dir` is in, and where in it.
    pub(crate) fn open(dir: &Path) -> Result<(Git, String)> {
        let mut g = Git::at(dir);
        let top = PathBuf::from(g.run(&["rev-parse", "--show-toplevel"])?);
        let prefix = g.run(&["rev-parse", "--show-prefix"])?;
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

    fn cmd(&self, args: &[&str]) -> Command {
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
            .env("GIT_ALLOW_PROTOCOL", "file");
        if let Some(i) = &self.index {
            c.env("GIT_INDEX_FILE", i);
        }
        mellifer_sys::quiet(&mut c);
        c
    }

    fn run(&self, args: &[&str]) -> Result<String> {
        self.feed(args, "")
    }

    fn feed(&self, args: &[&str], input: &str) -> Result<String> {
        let out = self.bytes(args, input.as_bytes())?;
        Ok(String::from_utf8_lossy(&out).trim_end().to_string())
    }

    /// File names are bytes.
    pub(crate) fn bytes(&self, args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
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
    fn path(&self, name: &[u8]) -> PathBuf {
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

    fn ok(&self, args: &[&str]) -> bool {
        self.run(args).is_ok()
    }

    pub(crate) fn id(&self, what: &str) -> Option<String> {
        self.run(&["rev-parse", "-q", "--verify", what])
            .ok()
            .filter(|s| !s.is_empty())
    }

    fn dir(&self) -> Result<PathBuf> {
        Ok(self.run(&["rev-parse", "--absolute-git-dir"])?.into())
    }

    fn ancestor(&self, old: &str, new: &str) -> bool {
        self.ok(&["merge-base", "--is-ancestor", old, new])
    }
}

struct Change {
    /// `A`, `D`, `M` or `T`.
    kind: u8,
    /// The new mode and content, as `update-index --index-info` takes them.
    entry: String,
    name: Vec<u8>,
}

fn words(out: &[u8]) -> impl Iterator<Item = &[u8]> {
    out.split(|b| *b == 0).filter(|w| !w.is_empty())
}

fn there(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// Removes its file at the end.
struct Temp(PathBuf);

impl Temp {
    fn new(dir: &Path, what: &str) -> Temp {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        Temp(dir.join(format!("mellifer-{what}-{}-{n}", std::process::id())))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("lock"));
    }
}

/// The folder as it is, as a commit nobody sees.
struct Snapshot {
    commit: String,
    tree: String,
    head: String,
    branch: Option<String>,
    /// Files that differ from the last commit.
    changed: usize,
    index: Temp,
}

/// Put the folder as it is into the index.
fn stage(g: &Git, head: &str) -> Result<()> {
    // What came with the last package and isn't committed: this computer may
    // not know that a file is a program or a link. And a file that is ignored
    // by now still belongs to the work; without it here, the other end would
    // delete it.
    if let Some(synced) = g.id(SYNCED) {
        let same_base = g.id(&format!("{SYNCED}^")).as_deref() == Some(head);
        let mut known = Vec::new();
        for ch in g.changes(head, &synced)? {
            let ours = match ch.kind {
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
    for n in words(&g.bytes(&ls, b"")?).filter(|n| !n.ends_with(b"/")) {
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
fn own_filter(g: &Git) -> Result<()> {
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

fn snapshot(g: &mut Git) -> Result<Snapshot> {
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
    let index = Temp::new(&dir, "index");
    // A copy: it knows which files didn't change.
    let _ = std::fs::copy(dir.join("index"), &index.0);
    g.index = Some(index.0.clone());
    let made = (|| {
        stage(g, &head)?;
        let tree = g.run(&["write-tree"])?;
        let msg = "Work in progress, carried by Mellifer";
        let commit = g.run(&["commit-tree", &tree, "-p", &head, "-m", msg])?;
        let diff = g.run(&["diff-tree", "-r", "--name-only", &head, &commit])?;
        Ok::<_, String>((tree, commit, diff.lines().count()))
    })();
    g.index = None;
    let (tree, commit, changed) = made?;
    Ok(Snapshot {
        commit,
        tree,
        branch: g.run(&["symbolic-ref", "-q", "--short", "HEAD"]).ok(),
        head,
        changed,
        index,
    })
}

/// What a folder is, for the other end.
#[derive(Debug, Default, PartialEq)]
pub struct Look {
    /// Nothing is there: it can be made.
    pub free: bool,
    pub repo: bool,
    /// The last snapshot both ends had.
    pub synced: Option<String>,
    /// Commits it has, for a smaller package.
    pub has: Vec<String>,
}

pub fn look(dir: &Path) -> Look {
    let empty = std::fs::read_dir(dir).map_or(!dir.exists(), |mut d| d.next().is_none());
    if empty {
        return Look {
            free: true,
            ..Look::default()
        };
    }
    let Ok((g, _)) = Git::open(dir) else {
        return Look::default();
    };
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
    Look {
        free: false,
        repo: true,
        synced: g.id(SYNCED),
        has,
    }
}

/// Does the repository at `dir` have this commit?
pub fn knows(dir: &Path, commit: &str) -> bool {
    Git::open(dir).is_ok_and(|(g, _)| g.ok(&["cat-file", "-e", &format!("{commit}^{{commit}}")]))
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
    origin: String,
    name: String,
    email: String,
}

impl Packed {
    fn lines(&self) -> String {
        let one = |s: &str| s.replace(['\n', '\r'], " ");
        format!(
            "{MAGIC}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
            self.snapshot,
            self.head,
            self.branch.as_deref().unwrap_or(""),
            self.changed,
            one(&self.prefix),
            one(&self.origin),
            one(&self.name),
            one(&self.email),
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
        let p = Packed {
            snapshot: line()?,
            head: line()?,
            branch: Some(line()?).filter(|b| !b.is_empty()),
            changed: line()?.parse().unwrap_or(0),
            prefix: line()?,
            origin: line()?,
            name: line()?,
            email: line()?,
        };
        let id = |s: &str| s.len() >= 40 && s.bytes().all(|b| b.is_ascii_hexdigit());
        let inside = Path::new(&p.prefix)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)));
        if !id(&p.snapshot) || !id(&p.head) || !inside {
            return Err("the package is damaged".into());
        }
        Ok(p)
    }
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

/// Pack the work in `dir` into `file`, without the commits in `has`.
pub fn pack(dir: &Path, file: &Path, has: &[String]) -> Result<Packed> {
    let (mut g, prefix) = Git::open(dir)
        .map_err(|e| format!("this folder's git can't be used, so nothing can carry it: {e}"))?;
    if g.run(&["rev-parse", "--is-shallow-repository"])? == "true" {
        return Err("this is a shallow clone; run `git fetch --unshallow` first".into());
    }
    let s = snapshot(&mut g)?;
    g.run(&["update-ref", OUT, &s.commit])?;
    let config = |k: &str| g.run(&["config", "--get", k]).unwrap_or_default();
    let p = Packed {
        snapshot: s.commit.clone(),
        head: s.head.clone(),
        branch: s.branch.clone(),
        changed: s.changed,
        prefix,
        origin: no_password(&config("remote.origin.url")),
        name: config("user.name"),
        email: config("user.email"),
    };
    // Only what is here too can be left out.
    let asked: String = has.iter().map(|h| format!("{h}\n")).collect();
    let known = g
        .feed(
            &["cat-file", "--batch-check=%(objecttype) %(objectname)"],
            &asked,
        )
        .unwrap_or_default();
    let bundle = Temp::new(&g.dir()?, "bundle");
    let path = bundle.0.to_string_lossy().into_owned();
    let mut args = vec!["bundle", "create", "-q", &path, OUT, "--not"];
    args.extend(
        known
            .lines()
            .filter_map(|l| l.strip_prefix("commit "))
            .filter(|c| *c != s.commit),
    );
    g.run(&args)?;
    let mut out = File::create(file).map_err(io_err)?;
    out.write_all(p.lines().as_bytes()).map_err(io_err)?;
    io::copy(&mut File::open(&bundle.0).map_err(io_err)?, &mut out).map_err(io_err)?;
    out.flush().map_err(io_err)?;
    let _ = g.run(&["update-ref", "-d", OUT]);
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
}

/// Put a package's work into `dir`; `from` names the other computer.
pub fn unpack(dir: &Path, from: &str, input: impl Read) -> Result<Landed> {
    let mut input = BufReader::new(input);
    let p = Packed::read(&mut input)?;
    let now = look(dir);
    if !now.free && !now.repo {
        return Err(format!("{} has other files in it", dir.display()));
    }
    let r = unpack_into(dir, from, &p, &now, input);
    if r.is_err() && now.free {
        // The next try finds it free again, unless there are files in it.
        let only_git =
            std::fs::read_dir(dir).is_ok_and(|d| d.flatten().all(|e| e.file_name() == ".git"));
        if only_git {
            let _ = std::fs::remove_dir_all(dir.join(".git"));
            let _ = std::fs::remove_dir(dir);
        }
    }
    r
}

fn unpack_into(
    dir: &Path,
    from: &str,
    p: &Packed,
    now: &Look,
    mut input: impl Read,
) -> Result<Landed> {
    let mut g = if now.free {
        std::fs::create_dir_all(dir).map_err(io_err)?;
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
        g
    } else {
        Git::open(dir)?.0
    };
    let bundle = Temp::new(&g.dir()?, "bundle");
    let mut file = File::create(&bundle.0).map_err(io_err)?;
    io::copy(&mut input, &mut file).map_err(io_err)?;
    drop(file);
    let path = bundle.0.to_string_lossy().into_owned();
    g.run(&[
        "-c",
        "transfer.fsckObjects=true",
        "fetch",
        "-q",
        "--no-tags",
        "--no-recurse-submodules",
        &path,
        &format!("+{OUT}:{IN}"),
    ])?;
    if g.id(IN).as_deref() != Some(&p.snapshot) {
        return Err("the package is damaged".into());
    }
    let landed = place(&mut g, now.free, p, from);
    let _ = g.run(&["update-ref", "-d", IN]);
    Ok(Landed {
        dir: if p.prefix.is_empty() {
            g.top.clone()
        } else {
            g.top.join(&p.prefix)
        },
        aside: landed?,
    })
}

/// The branch the work was put on when it can't go into the folder.
fn place(g: &mut Git, free: bool, p: &Packed, from: &str) -> Result<Option<String>> {
    let here = if free { None } else { Some(snapshot(g)?) };
    let fits = match &here {
        Some(h) => may_replace(g, h, p) && !in_the_way(g, h, p)?,
        None => true,
    };
    // The branch before the files: if git can't have it, nothing changed yet.
    let mut undo = None;
    let fits = fits
        && match &p.branch {
            Some(b) => {
                let r = format!("refs/heads/{b}");
                let old = g.id(&r);
                let made = g.ok(&["check-ref-format", &r]) && g.ok(&["update-ref", &r, &p.head]);
                undo = Some((r, old));
                made
            }
            None => true,
        };
    if !fits {
        let base = format!("mellifer/from-{from}");
        for n in 1..1000 {
            let name = match n {
                1 => base.clone(),
                n => format!("{base}-{n}"),
            };
            let r = format!("refs/heads/{name}");
            if g.id(&r).is_none() {
                g.run(&["update-ref", &r, &p.snapshot])?;
                return Ok(Some(name));
            }
        }
        return Err("too many branches with work from there".into());
    }
    let files = match &here {
        Some(h) => {
            g.run(&["update-ref", BEFORE, &h.commit])?;
            g.index = Some(h.index.0.clone());
            let r = g.run(&["read-tree", "-m", "-u", &h.commit, &p.snapshot]);
            g.index = None;
            r.map_err(|e| format!("{e} (the folder as it was is in {BEFORE})"))
        }
        None => g.run(&["read-tree", "--reset", "-u", &p.snapshot]),
    };
    if let Err(e) = files {
        match undo {
            Some((r, Some(old))) => drop(g.run(&["update-ref", &r, &old])),
            Some((r, None)) => drop(g.run(&["update-ref", "-d", &r])),
            None => {}
        }
        return Err(e);
    }
    match &p.branch {
        Some(b) => g.run(&["symbolic-ref", "HEAD", &format!("refs/heads/{b}")])?,
        None => g.run(&["update-ref", "--no-deref", "HEAD", &p.head])?,
    };
    // What wasn't committed there isn't here.
    g.run(&["read-tree", &p.head])?;
    let _ = g.run(&["update-index", "-q", "--refresh"]);
    g.run(&["update-ref", SYNCED, &p.snapshot])?;
    let landed = snapshot(g).map_or(p.snapshot.clone(), |s| s.commit);
    g.run(&["update-ref", LANDED, &landed])?;
    Ok(None)
}

/// Would a file that git ignores here be written over? Newer versions of git
/// do that without a word.
fn in_the_way(g: &Git, here: &Snapshot, p: &Packed) -> Result<bool> {
    let changes = g.changes(&here.commit, &p.snapshot)?;
    let gone: std::collections::HashSet<Vec<u8>> = changes
        .iter()
        .filter(|c| c.kind == b'D')
        .map(|c| c.name.to_ascii_lowercase())
        .collect();
    Ok(changes.iter().filter(|c| c.kind == b'A').any(|c| {
        // A renamed file can be there under its old spelling.
        let blocks = |n: &[u8]| !gone.contains(&n.to_ascii_lowercase());
        let above = c.name.iter().enumerate().filter(|(_, b)| **b == b'/');
        (there(&g.path(&c.name)) && blocks(&c.name))
            || above.map(|(i, _)| &c.name[..i]).any(|dir| {
                let m = std::fs::symlink_metadata(g.path(dir));
                m.is_ok_and(|m| !m.is_dir()) && blocks(dir)
            })
    }))
}

/// Nothing in the folder would be lost.
fn may_replace(g: &Git, here: &Snapshot, p: &Packed) -> bool {
    let same_as = |commit: &str, head: &str| {
        g.id(&format!("{commit}^{{tree}}")).as_ref() == Some(&here.tree) && here.head == head
    };
    let last = g.id(&format!("{SYNCED}^"));
    let landed = g.id(LANDED);
    let untouched = matches!((&landed, &last), (Some(s), Some(h)) if same_as(s, h));
    let behind = here.changed == 0 && g.ancestor(&here.head, &p.head);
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
pub fn mark(dir: &Path, snapshot: &str) -> Result<()> {
    let (g, _) = Git::open(dir)?;
    g.run(&["update-ref", LANDED, snapshot])?;
    g.run(&["update-ref", SYNCED, snapshot]).map(|_| ())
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
        let mut t = format!("{kind}\n{}\n", self.synced.as_deref().unwrap_or(""));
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
        })
    }
}

/// `mellifer-box carry …`, for the other end.
pub fn main(args: &[&str]) -> Result<()> {
    let out = |s: String| io::stdout().write_all(s.as_bytes()).map_err(io_err);
    match args {
        ["look", dir] => out(look(&expand(dir)).text()),
        ["knows", dir, commit] => out(format!("{}\n", knows(&expand(dir), commit))),
        ["pack", dir, has @ ..] => {
            let tmp = Temp::new(&std::env::temp_dir(), "carry");
            let has: Vec<String> = has.iter().map(|s| s.to_string()).collect();
            pack(&expand(dir), &tmp.0, &has)?;
            let mut f = File::open(&tmp.0).map_err(io_err)?;
            io::copy(&mut f, &mut io::stdout()).map_err(io_err)?;
            Ok(())
        }
        ["unpack", dir, from] => {
            let l = unpack(&expand(dir), from, io::stdin())?;
            let aside = l.aside.unwrap_or_default();
            out(format!("{}\n{aside}\n", l.dir.display()))
        }
        ["mark", dir, snapshot] => mark(&expand(dir), snapshot),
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

    fn send(a: &Path, b: &Path, from: &str) -> Landed {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("p");
        let l = look(b);
        assert_eq!(Look::parse(&l.text()), l);
        let p = pack(a, &f, &l.has).unwrap();
        assert_eq!(head_of(&f).unwrap(), p);
        let l = unpack(b, from, File::open(&f).unwrap()).unwrap();
        if l.aside.is_none() {
            mark(a, &p.snapshot).unwrap();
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
        assert!(look(&b).free);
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
        assert_eq!(l.dir, b.join("app"));
        assert!(b.join("app/x").exists() && b.join("a.txt").exists());
        std::fs::create_dir_all(&c).unwrap();
        write(c.join("letter"), "x").unwrap();
        let f = t.path().join("p");
        pack(&a, &f, &[]).unwrap();
        assert!(unpack(&c, "pc", File::open(&f).unwrap()).is_err());
        assert!(pack(&c, &f, &[]).unwrap_err().contains("can't be used"));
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
        let e = pack(&a, &t.path().join("p"), &[]).unwrap_err();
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
        let back = pack(&b, &f, &[]).unwrap();
        let tree = h.run(&["ls-tree", &back.snapshot, "run.sh"]).unwrap();
        assert!(tree.starts_with("100755"), "{tree}");
        assert_eq!(send(&b, &a, "box").aside, None);
        let dos = std::fs::read(a.join("dos.txt")).unwrap();
        assert_eq!(dos, b"x\r\ny\r\n");
    }

    #[test]
    fn passwords_stay() {
        assert_eq!(no_password("https://me:tok@x.org/a/b"), "https://x.org/a/b");
        assert_eq!(no_password("git@x.org:a/b"), "git@x.org:a/b");
    }
}
