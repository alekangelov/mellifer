//! git worktree create, list and clean up, per run.
//!
//! Each run gets its own worktree on its own branch, kept outside the repo at
//! `<repo>/../.mellifer-worktrees/<repo-name>/<name>` so agents never see each
//! other's half-finished edits.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not run git: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("git {args} failed: {stderr}")]
    Git { args: String, stderr: String },
    #[error("git {args} took longer than {limit:?}")]
    Timeout { args: String, limit: Duration },
    #[error("{0} is not inside a git repository")]
    NotARepo(PathBuf),
    #[error("refusing to use the worktree {0}")]
    Untrusted(String),
    #[error("{path}: {why}")]
    Folder { path: PathBuf, why: String },
}

pub type Result<T> = std::result::Result<T, Error>;

/// A worktree made for one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// The main checkout the worktree belongs to.
    pub repo: PathBuf,
    /// Where the worktree is checked out.
    pub path: PathBuf,
    /// The branch checked out in it.
    pub branch: String,
}

/// One entry of `git worktree list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeInfo {
    pub path: PathBuf,
    pub head: Option<String>,
    /// Short branch name (without `refs/heads/`), if one is checked out.
    pub branch: Option<String>,
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = mellifer_sys::quiet(Command::new("git").arg("-C").arg(dir).args(args)).output()?;
    if !out.status.success() {
        return Err(Error::Git {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

/// The top level of the repository containing `dir`.
pub fn repo_root(dir: &Path) -> Result<PathBuf> {
    git(dir, &["rev-parse", "--show-toplevel"])
        .map(PathBuf::from)
        .map_err(|_| Error::NotARepo(dir.to_path_buf()))
}

/// `<repo>/../.mellifer-worktrees/<repo-name>`.
pub fn default_root(repo: &Path) -> PathBuf {
    let name = repo
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into());
    repo.parent()
        .unwrap_or(repo)
        .join(".mellifer-worktrees")
        .join(name)
}

/// Lowercase ASCII slug for branch and folder names, at most 40 chars.
pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= 40 {
            break;
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() { "task".into() } else { out }
}

/// Create a worktree on a new `branch` starting at `base` (default `HEAD`),
/// under [`default_root`] in a folder named after the branch.
pub fn create(repo: &Path, branch: &str, base: Option<&str>) -> Result<Worktree> {
    let repo = repo_root(repo)?;
    let path = default_root(&repo).join(branch.replace('/', "-"));
    create_at(&repo, branch, base, &path)
}

/// Create a worktree on a new `branch` at an explicit `path`.
pub fn create_at(repo: &Path, branch: &str, base: Option<&str>, path: &Path) -> Result<Worktree> {
    let repo = repo_root(repo)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let path_str = path.to_string_lossy();
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            branch,
            &path_str,
            base.unwrap_or("HEAD"),
        ],
    )?;
    Ok(Worktree {
        repo,
        path: mellifer_sys::canonicalize(path)?,
        branch: branch.to_string(),
    })
}

/// All worktrees of `repo`, the main checkout first.
pub fn list(repo: &Path) -> Result<Vec<WorktreeInfo>> {
    let out = git(repo, &["worktree", "list", "--porcelain"])?;
    Ok(parse_porcelain(&out))
}

fn parse_porcelain(out: &str) -> Vec<WorktreeInfo> {
    let mut items = Vec::new();
    let mut cur: Option<WorktreeInfo> = None;
    for line in out.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            items.extend(cur.take());
            cur = Some(WorktreeInfo {
                path: PathBuf::from(p),
                head: None,
                branch: None,
            });
        } else if let Some(c) = cur.as_mut() {
            if let Some(h) = line.strip_prefix("HEAD ") {
                c.head = Some(h.to_string());
            } else if let Some(b) = line.strip_prefix("branch ") {
                c.branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
            }
        }
    }
    items.extend(cur);
    items
}

impl Worktree {
    /// Remove the worktree folder. The branch is kept so its work can be merged.
    pub fn remove(&self, force: bool) -> Result<()> {
        let path = self.path.to_string_lossy();
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
        }
        args.push(&path);
        git(&self.repo, &args)?;
        Ok(())
    }

    /// Delete the branch too (after [`Worktree::remove`]).
    pub fn delete_branch(&self) -> Result<()> {
        git(&self.repo, &["branch", "-D", &self.branch])?;
        Ok(())
    }

    /// Commits on the branch that are not on `base`, oldest first, as one-line summaries.
    pub fn commits_since(&self, base: &str) -> Result<Vec<String>> {
        let range = format!("{base}..{}", self.branch);
        let out = git(&self.repo, &["log", "--reverse", "--format=%h %s", &range])?;
        Ok(out.lines().map(str::to_string).collect())
    }

    /// `git status --porcelain` inside the worktree; empty when clean.
    pub fn status(&self) -> Result<String> {
        git(&self.path, &["status", "--porcelain"])
    }
}

/// Git options for commands run where agents have written files: no hooks,
/// no fsmonitor, no extra attributes file, whatever config says.
pub const HARDENED: [&str; 6] = [
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.attributesFile=/dev/null",
];

/// The repository's shared git dir (`.git` of the main checkout).
pub fn common_dir(repo: &Path) -> Result<PathBuf> {
    let c = git(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    Ok(PathBuf::from(c.trim()))
}

/// Commit everything in the worktree `wt` onto `branch`, without trusting
/// anything the agent could have changed in it.
///
/// Agents can rewrite a linked worktree's `.git` file and most of its admin
/// dir (`<common>/worktrees/<name>/`, which stays writable so they can
/// commit), including `commondir`. Git follows those even when GIT_DIR and
/// GIT_COMMON_DIR are set (ref updates still went through a tampered
/// `commondir`), so a crafted pointer could make our git load the agent's
/// config and run its commands. Instead this uses the main repository's git
/// dir only, a private index, and plumbing: read-tree, add, write-tree,
/// commit-tree, update-ref. Returns false when there was nothing to commit.
pub fn commit_all(repo: &Path, wt: &Path, branch: &str, message: &str) -> Result<bool> {
    let common = common_dir(repo)?;
    // Build the index next to the worktree's own, under a fresh name, so it
    // can be renamed over it at the end (a rename replaces a planted
    // symlink instead of writing through it).
    let admin = admin_dir(&common, wt);
    let index = match &admin {
        Some(a) => tempfile::NamedTempFile::new_in(a)?,
        None => tempfile::NamedTempFile::new()?,
    }
    // Closed, or git on Windows couldn't replace it.
    .into_temp_path();
    let run = |args: &[&str]| -> Result<String> {
        let mut cmd = Command::new("git");
        cmd.args(HARDENED)
            .args(args)
            .current_dir(wt)
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_COMMON_DIR")
            // For `skipped`.
            .env("LC_ALL", "C")
            .env("GIT_DIR", &common)
            .env("GIT_WORK_TREE", wt)
            .env("GIT_INDEX_FILE", &index);
        let out = mellifer_sys::quiet(&mut cmd).output()?;
        if !out.status.success() {
            return Err(Error::Git {
                args: args.join(" "),
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }
        if let Some(why) = skipped(&String::from_utf8_lossy(&out.stderr)) {
            return Err(Error::Folder {
                path: wt.to_path_buf(),
                why,
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    };
    let r = format!("refs/heads/{branch}");
    let old = run(&["rev-parse", "--verify", &format!("{r}^{{commit}}")])?;
    run(&["read-tree", &old])?;
    run(&["add", "-A", "--", "."])?;
    let tree = run(&["write-tree"])?;
    let changed = tree != run(&["rev-parse", &format!("{old}^{{tree}}")])?;
    if changed {
        let new = run(&["commit-tree", &tree, "-p", &old, "-m", message])?;
        run(&["update-ref", &r, &new, &old])?;
    }
    if let Some(a) = admin {
        // Keep the worktree's view in step with its branch. If this fails,
        // nothing is lost: we never read that index.
        let _ = index.persist(a.join("index"));
    }
    Ok(changed)
}

/// Commit what somebody changed in the finished worktree `wt` since its
/// branch was last committed. True if there was anything. Refused when the
/// folder is no longer `branch`'s worktree (emptied, on another branch): what
/// is in it then would undo the branch.
pub fn commit_edits(repo: &Path, wt: &Path, branch: &str, message: &str) -> Result<bool> {
    check_linked(repo, wt)?;
    let admin = admin_dir(&common_dir(repo)?, wt);
    let head = admin.and_then(|a| std::fs::read_to_string(a.join("HEAD")).ok());
    if head.as_deref().map(str::trim_end) != Some(&format!("ref: refs/heads/{branch}")) {
        return Err(Error::Untrusted(format!(
            "{}: not on the branch {branch} any more",
            wt.display()
        )));
    }
    commit_all(repo, wt, branch, message)
}

/// `git add` leaves out a folder it can't open (no permission, a path that is
/// too long) with a warning only, and still succeeds.
fn skipped(stderr: &str) -> Option<String> {
    stderr
        .lines()
        .filter_map(|l| l.strip_prefix("warning: "))
        // One that is gone again has nothing to save.
        .find(|l| {
            l.starts_with("could not open directory") && !l.ends_with("No such file or directory")
        })
        .map(str::to_string)
}

fn beside(wt: &Path, ending: &str) -> PathBuf {
    let mut name = wt.file_name().unwrap_or_default().to_os_string();
    name.push(ending);
    wt.with_file_name(name)
}

fn there(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// Put the worktree folder `wt` back if [`remove_finished`] was cut off while
/// it was looking for changes.
pub fn restore(wt: &Path) -> Result<()> {
    let checking = beside(wt, ".checking");
    if !there(&checking) {
        return Ok(());
    }
    let failed = |why: String| Error::Folder {
        path: checking.clone(),
        why,
    };
    if there(wt) {
        let why = "this folder may hold changes, and its old place is taken";
        return Err(failed(why.into()));
    }
    move_folder(&checking, wt).map_err(|e| failed(format!("could not be moved back: {e}")))
}

/// Remove the finished worktree `wt`, whose branch stays. False if something
/// was changed there meanwhile: that is on the branch now, and the folder stays.
///
/// Not with `git worktree remove`: it looks for changes and then deletes, and
/// what is saved in between is lost (seconds, in a big folder). So the folder
/// is moved aside first. Nobody finds it there, and what was saved until then
/// is still seen. Its name says how far this got: `.checking` may hold changes
/// (see [`restore`]), `.removing` is all on the branch.
pub fn remove_finished(repo: &Path, wt: &Path, branch: &str, message: &str) -> Result<bool> {
    remove_with(repo, wt, branch, message, |_| {})
}

/// `aside` is called once the folder is moved, for tests.
fn remove_with(
    repo: &Path,
    wt: &Path,
    branch: &str,
    message: &str,
    aside: impl FnOnce(&Path),
) -> Result<bool> {
    restore(wt)?;
    if commit_edits(repo, wt, branch, message)? {
        return Ok(false);
    }
    let tree = git(repo, &["ls-tree", "-r", &format!("refs/heads/{branch}")])?;
    if tree.lines().any(|l| l.starts_with("160000 ")) {
        return Err(Error::Untrusted(format!(
            "{}: has a repository inside, which is not on the branch",
            wt.display()
        )));
    }
    let checking = beside(wt, ".checking");
    move_folder(wt, &checking).map_err(|e| Error::Folder {
        path: wt.to_path_buf(),
        why: format!("could not be moved: {e}"),
    })?;
    aside(&checking);
    let changed = commit_all(repo, &checking, branch, message);
    if !matches!(changed, Ok(false)) {
        restore(wt)?;
        return changed.map(|_| false);
    }
    let removing = beside(wt, ".removing");
    let gone = || -> std::io::Result<()> {
        if there(&removing) {
            std::fs::remove_dir_all(&removing)?;
        }
        move_folder(&checking, &removing)?;
        std::fs::remove_dir_all(&removing)
    };
    if let Err(e) = gone() {
        // Still whole: back where it was.
        restore(wt)?;
        let left = if there(wt) { wt } else { &removing };
        return Err(Error::Folder {
            path: left.to_path_buf(),
            why: format!("all of it is on branch {branch}, but it could not be deleted: {e}"),
        });
    }
    // Only tidies git's list; it does the same by itself later.
    let _ = git(repo, &["worktree", "prune"]);
    Ok(true)
}

/// On Windows a folder can't be renamed while anything in it is open. A virus
/// scanner lets go in a moment; an editor or a terminal doesn't.
fn move_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && tries < 10 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            done => return done,
        }
    }
}

/// The admin dir of the linked worktree `wt`: the entry under
/// `<common>/worktrees/` whose `gitdir` file names it. That file is the
/// one the agent sandbox protects, unlike the worktree's `.git`.
fn admin_dir(common: &Path, wt: &Path) -> Option<PathBuf> {
    let wt = std::fs::canonicalize(wt).ok()?;
    for entry in std::fs::read_dir(common.join("worktrees")).ok()?.flatten() {
        let Ok(text) = std::fs::read_to_string(entry.path().join("gitdir")) else {
            continue;
        };
        let named = PathBuf::from(text.trim_end());
        if named
            .parent()
            .and_then(|p| std::fs::canonicalize(p).ok())
            .as_deref()
            == Some(&wt)
        {
            let meta = std::fs::symlink_metadata(entry.path()).ok()?;
            return meta.file_type().is_dir().then(|| entry.path());
        }
    }
    None
}

/// Check that `wt` is either the repository `repo` itself or one of its
/// linked worktrees whose git pointers were not changed by an agent: the
/// worktree's `.git` must be a plain file naming the admin dir that
/// `<common>/worktrees/` assigns to `wt`, and that admin dir's `commondir`
/// must lead back to `repo`'s real common dir. A tampered pointer could
/// make any git run inside `wt` (a shell prompt, an editor) load a config the
/// agent wrote. Agents can still edit these files later; this only catches
/// what is there when the caller is about to start something in `wt`.
pub fn check_linked(repo: &Path, wt: &Path) -> Result<()> {
    let bad = |why: &str| Error::Untrusted(format!("{}: {why}", wt.display()));
    let canon = |p: &Path| std::fs::canonicalize(p).map_err(|e| bad(&e.to_string()));
    if canon(wt)? == canon(repo)? {
        return Ok(());
    }
    let common = canon(&common_dir(repo)?)?;
    let admin = admin_dir(&common, wt).ok_or_else(|| bad("not a worktree of this repository"))?;
    let dot_git = wt.join(".git");
    let meta = std::fs::symlink_metadata(&dot_git).map_err(|e| bad(&e.to_string()))?;
    if !meta.file_type().is_file() {
        return Err(bad(".git is not a plain file"));
    }
    let text = std::fs::read_to_string(&dot_git).map_err(|e| bad(&e.to_string()))?;
    let named = text
        .trim_end()
        .strip_prefix("gitdir: ")
        .map(|p| wt.join(p))
        .ok_or_else(|| bad(".git has no gitdir line"))?;
    if canon(&named)? != canon(&admin)? {
        return Err(bad(".git points somewhere else"));
    }
    let cd = admin.join("commondir");
    let meta = std::fs::symlink_metadata(&cd).map_err(|e| bad(&e.to_string()))?;
    if !meta.file_type().is_file() {
        return Err(bad("commondir is not a plain file"));
    }
    let to = std::fs::read_to_string(&cd).map_err(|e| bad(&e.to_string()))?;
    if canon(&admin.join(to.trim_end()))? != common {
        return Err(bad("commondir points somewhere else"));
    }
    if std::fs::symlink_metadata(admin.join("config.worktree")).is_ok() {
        return Err(bad("has a config.worktree"));
    }
    Ok(())
}

/// How many paths [`uncommitted`] names; the counts cover every file.
pub const UNCOMMITTED_SAMPLE: usize = 20;

/// Work in a checkout that is not in its last commit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Uncommitted {
    /// Tracked files that differ from HEAD, staged or not. A rename counts once.
    pub changed: usize,
    /// Files git doesn't track and doesn't ignore.
    pub untracked: usize,
    /// The first [`UNCOMMITTED_SAMPLE`] of them, tracked files first.
    pub sample: Vec<UncommittedPath>,
}

/// A path relative to the top of the repository, exactly as named on disk
/// (invalid UTF-8 replaced). It may hold any character, newlines included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncommittedPath {
    pub path: String,
    /// The name in HEAD, when git sees a rename (or copy).
    pub renamed_from: Option<String>,
}

impl Uncommitted {
    pub fn is_clean(&self) -> bool {
        self.changed + self.untracked == 0
    }
}

/// Whether HEAD names a commit. Without one no worktree can be created.
pub fn has_commits(repo: &Path, limit: Duration) -> Result<bool> {
    let args = ["rev-parse", "--verify", "--quiet", "HEAD"];
    let (status, _, stderr) = read_only(repo, &args, limit, |mut out| {
        std::io::copy(&mut out, &mut std::io::sink())
    })?;
    match status.code() {
        Some(0) => Ok(true),
        // `--quiet` exits 1 when there is no such commit, 128 on real errors.
        Some(1) => Ok(false),
        _ => Err(Error::Git {
            args: args.join(" "),
            stderr,
        }),
    }
}

/// What in the checkout `repo` is not in its last commit. Only reads: no
/// index refresh is written back, and no hooks or fsmonitor run. Gives up
/// with [`Error::Timeout`] after `limit`.
pub fn uncommitted(repo: &Path, limit: Duration) -> Result<Uncommitted> {
    // `--untracked-files=all` counts files rather than folders, and overrides
    // a `status.showUntrackedFiles=no` in the user's config.
    let args = ["status", "--porcelain=v1", "-z", "--untracked-files=all"];
    let (status, found, stderr) = read_only(repo, &args, limit, |out| {
        parse_status(&mut BufReader::new(out))
    })?;
    if !status.success() {
        return Err(Error::Git {
            args: args.join(" "),
            stderr,
        });
    }
    Ok(found)
}

/// Parse `git status --porcelain=v1 -z`: `XY <path>\0`, and for a rename or
/// copy one more field with the old name. Nothing is quoted. Reads as a
/// stream so a huge listing is never held in memory.
fn parse_status(out: &mut impl BufRead) -> std::io::Result<Uncommitted> {
    let mut found = Uncommitted::default();
    let mut fields = out.split(0);
    while let Some(entry) = fields.next().transpose()? {
        let Some((xy, path)) = entry.split_at_checked(3) else {
            continue;
        };
        let renamed_from = if xy[..2].iter().any(|c| matches!(c, b'R' | b'C')) {
            fields.next().transpose()?
        } else {
            None
        };
        match &xy[..2] {
            b"!!" => continue,
            b"??" => found.untracked += 1,
            _ => found.changed += 1,
        }
        if found.sample.len() < UNCOMMITTED_SAMPLE {
            found.sample.push(UncommittedPath {
                path: String::from_utf8_lossy(path).into_owned(),
                renamed_from: renamed_from.map(|p| String::from_utf8_lossy(&p).into_owned()),
            });
        }
    }
    Ok(found)
}

/// Run a git command that must not change anything, for at most `limit`.
/// `read` consumes stdout on its own thread. Returns the exit status, what
/// `read` made of the output, and stderr.
fn read_only<T: Send + 'static>(
    repo: &Path,
    args: &[&str],
    limit: Duration,
    read: impl FnOnce(ChildStdout) -> std::io::Result<T> + Send + 'static,
) -> Result<(ExitStatus, T, String)> {
    let deadline = Instant::now() + limit;
    let mut cmd = Command::new("git");
    cmd.args(HARDENED)
        .arg("-C")
        .arg(repo)
        .args(args)
        // Don't take index.lock to save refreshed stat data.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Look at `repo`, whatever the caller's environment points git at.
    for var in [
        "GIT_CONFIG_PARAMETERS",
        "GIT_COMMON_DIR",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
    ] {
        cmd.env_remove(var);
    }
    let mut child = mellifer_sys::quiet(&mut cmd).spawn()?;
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    if let Some(out) = child.stdout.take() {
        std::thread::spawn(move || out_tx.send(read(out)));
    }
    if let Some(mut err) = child.stderr.take() {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = err.read_to_end(&mut buf);
            err_tx.send(String::from_utf8_lossy(&buf).trim().to_string())
        });
    }
    let left = || deadline.saturating_duration_since(Instant::now());
    let mut finish = || {
        let out = out_rx.recv_timeout(left()).ok()?;
        let stderr = err_rx.recv_timeout(left()).ok()?;
        // Both pipes are closed, so git is exiting.
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Some(Ok((status, out, stderr))),
                Ok(None) if left().is_zero() => return None,
                Ok(None) => std::thread::sleep(Duration::from_millis(2)),
                Err(e) => return Some(Err(e)),
            }
        }
    };
    match finish() {
        Some(r) => {
            let (status, out, stderr) = r?;
            Ok((status, out?, stderr))
        }
        None => {
            // It holds no locks, so killing it leaves nothing behind. Reap it
            // elsewhere: a process stuck on a dead disk may not exit at once.
            let _ = child.kill();
            std::thread::spawn(move || child.wait());
            Err(Error::Timeout {
                args: args.join(" "),
                limit,
            })
        }
    }
}

/// The commit `rev` names. Asked in the main checkout, like everything below.
pub fn commit_of(repo: &Path, rev: &str) -> Result<String> {
    git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{rev}^{{commit}}"),
        ],
    )
}

/// The tree (the files, without history) of the commit `rev`.
pub fn tree_of(repo: &Path, rev: &str) -> Result<String> {
    git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{rev}^{{tree}}"),
        ],
    )
}

/// A commit with the files of `tree` and exactly these `parents` (doubles are
/// left out). It touches no branch and no checkout.
pub fn commit_tree(repo: &Path, tree: &str, parents: &[String], message: &str) -> Result<String> {
    let mut args = vec!["commit-tree", tree];
    let mut seen: Vec<&str> = Vec::new();
    for p in parents {
        if !seen.contains(&p.as_str()) {
            seen.push(p);
            args.extend(["-p", p]);
        }
    }
    args.extend(["-m", message]);
    git(repo, &args)
}

/// The files in commit `rev` with conflict markers that none of the commits
/// in `known` has: a file about git may well contain some of its own.
pub fn conflict_markers(repo: &Path, rev: &str, known: &[String]) -> Result<Vec<String>> {
    let known = known
        .iter()
        .map(|k| marker_lines(repo, k))
        .collect::<Result<Vec<_>>>()?;
    let mut files: Vec<String> = Vec::new();
    for (path, line) in marker_lines(repo, rev)? {
        let old = known
            .iter()
            .any(|k| k.iter().any(|(p, l)| *p == path && *l == line));
        if !old && files.last() != Some(&path) {
            files.push(path);
        }
    }
    Ok(files)
}

fn marker_lines(repo: &Path, rev: &str) -> Result<Vec<(String, String)>> {
    let rev = commit_of(repo, rev)?;
    let args = [
        "grep",
        "--no-color",
        "--no-line-number",
        "--no-column",
        "--full-name",
        "-I",
        "-z",
        "-E",
        "-e",
        "^(<{7,}|>{7,}|\\|{7,})( |$)",
        "-e",
        "^={7}[[:space:]]*$",
        &rev,
        "--",
        ":/",
    ];
    let out = mellifer_sys::quiet(Command::new("git").arg("-C").arg(repo).args(args)).output()?;
    // 1 is "found nothing"; a git without `--no-column` or a bad tree is 128.
    if !out.status.success() && out.status.code() != Some(1) {
        return Err(Error::Git {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        });
    }
    let prefix = format!("{rev}:");
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let (path, line) = l.split_once('\0')?;
            let path = path.strip_prefix(&prefix).unwrap_or(path);
            Some((path.to_string(), line.trim_end().to_string()))
        })
        .collect())
}

/// Run git in `dir` and return stdout (for callers that need more than the helpers here).
pub fn run_git(dir: &Path, args: &[&str]) -> Result<String> {
    git(dir, args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_repo() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("demo");
        std::fs::create_dir(&repo).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@example.com"],
            &["config", "user.name", "t"],
            // A commit starts it in the background, where it changes .git
            // while a test looks.
            &["config", "maintenance.auto", "false"],
        ] {
            git(&repo, args).unwrap();
        }
        std::fs::write(repo.join("a.txt"), "hi\n").unwrap();
        git(&repo, &["add", "."]).unwrap();
        git(&repo, &["commit", "-qm", "init"]).unwrap();
        (dir, mellifer_sys::canonicalize(&repo).unwrap())
    }

    #[test]
    fn slugs() {
        assert_eq!(slugify("Fix the Login bug!"), "fix-the-login-bug");
        assert_eq!(slugify("  ??? "), "task");
        assert!(slugify(&"x".repeat(100)).len() <= 40);
    }

    #[test]
    fn default_root_is_beside_repo() {
        assert_eq!(
            default_root(Path::new("/src/web")),
            PathBuf::from("/src/.mellifer-worktrees/web")
        );
    }

    #[test]
    fn create_list_remove() {
        let (_dir, repo) = temp_repo();
        let wt = create(&repo, "mellifer/1-fix", None).unwrap();
        assert!(wt.path.join("a.txt").exists());
        assert!(
            wt.path
                .starts_with(mellifer_sys::canonicalize(&default_root(&repo)).unwrap())
        );
        assert_eq!(wt.status().unwrap(), "");

        std::fs::write(wt.path.join("b.txt"), "x").unwrap();
        git(&wt.path, &["add", "."]).unwrap();
        git(&wt.path, &["commit", "-qm", "add b"]).unwrap();
        let commits = wt.commits_since("main").unwrap();
        assert_eq!(commits.len(), 1);
        assert!(commits[0].ends_with("add b"));

        let all = list(&repo).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].branch.as_deref(), Some("main"));
        assert_eq!(all[1].branch.as_deref(), Some("mellifer/1-fix"));

        std::fs::write(wt.path.join("c.txt"), "y").unwrap();
        assert!(commit_all(&repo, &wt.path, &wt.branch, "add c").unwrap());
        assert!(!commit_all(&repo, &wt.path, &wt.branch, "nothing").unwrap());
        assert_eq!(wt.commits_since("main").unwrap().len(), 2);

        wt.remove(false).unwrap();
        assert!(!wt.path.exists());
        assert_eq!(list(&repo).unwrap().len(), 1);
        wt.delete_branch().unwrap();
    }

    #[test]
    fn not_a_repo() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            create(dir.path(), "b", None),
            Err(Error::NotARepo(_))
        ));
    }

    #[test]
    fn commit_ignores_tampered_pointers() {
        let (d, repo) = temp_repo();
        let wt = create(&repo, "mellifer/t2", None).unwrap();
        // A crafted git dir whose config would run a command.
        let evil = d.path().join("evil");
        git(d.path(), &["init", "-q", evil.to_str().unwrap()]).unwrap();
        let marker = d.path().join("pwned");
        let evil_git = evil.join(".git");
        std::fs::write(
            evil_git.join("config"),
            format!("[core]\n\tfsmonitor = touch {}\n", marker.display()),
        )
        .unwrap();
        // Point the .git file and the admin dir's commondir at it.
        let admin = common_dir(&repo)
            .unwrap()
            .join("worktrees")
            .join(wt.path.file_name().unwrap());
        std::fs::write(
            wt.path.join(".git"),
            format!("gitdir: {}\n", evil_git.display()),
        )
        .unwrap();
        std::fs::write(admin.join("commondir"), format!("{}\n", evil_git.display())).unwrap();

        std::fs::write(wt.path.join("c.txt"), "c").unwrap();
        assert!(commit_all(&repo, &wt.path, &wt.branch, "add c").unwrap());
        assert!(!marker.exists(), "the crafted config ran");
        assert_eq!(
            git(&repo, &["log", "-1", "--format=%s", "mellifer/t2"]).unwrap(),
            "add c"
        );
        let files = git(&repo, &["ls-tree", "--name-only", "mellifer/t2"]).unwrap();
        assert!(files.lines().any(|f| f == "c.txt"), "{files}");
        assert!(!files.lines().any(|f| f == ".git"), "{files}");
    }

    #[test]
    fn check_linked_catches_changed_pointers() {
        let (d, repo) = temp_repo();
        let wt = create(&repo, "mellifer/t3", None).unwrap();
        check_linked(&repo, &repo).unwrap();
        check_linked(&repo, &wt.path).unwrap();
        let admin = common_dir(&repo)
            .unwrap()
            .join("worktrees")
            .join(wt.path.file_name().unwrap());
        let evil = d.path().join("evil");
        git(d.path(), &["init", "-q", evil.to_str().unwrap()]).unwrap();
        let evil_git = evil.join(".git");

        let good = std::fs::read_to_string(admin.join("commondir")).unwrap();
        std::fs::write(admin.join("commondir"), format!("{}\n", evil_git.display())).unwrap();
        assert!(check_linked(&repo, &wt.path).is_err());
        std::fs::write(admin.join("commondir"), good).unwrap();
        check_linked(&repo, &wt.path).unwrap();

        std::fs::write(admin.join("config.worktree"), "[core]\n").unwrap();
        assert!(check_linked(&repo, &wt.path).is_err());
        std::fs::remove_file(admin.join("config.worktree")).unwrap();

        std::fs::write(
            wt.path.join(".git"),
            format!("gitdir: {}\n", evil_git.display()),
        )
        .unwrap();
        assert!(check_linked(&repo, &wt.path).is_err());
        let other = d.path().join("other");
        std::fs::create_dir(&other).unwrap();
        assert!(check_linked(&repo, &other).is_err());
    }

    #[test]
    fn finds_conflict_markers_but_not_the_ones_that_were_there() {
        let (_d, repo) = temp_repo();
        let commit = |files: &[(&str, &str)], msg: &str| {
            for (f, t) in files {
                std::fs::write(repo.join(f), t).unwrap();
            }
            git(&repo, &["add", "-A"]).unwrap();
            git(&repo, &["commit", "-qm", msg]).unwrap();
            commit_of(&repo, "HEAD").unwrap()
        };
        let own = "a\n<<<<<<< HEAD\n=======\n>>>>>>> x\n";
        let base = commit(&[("about git.md", own)], "docs");
        let known = [base.clone()];
        assert!(conflict_markers(&repo, &base, &known).unwrap().is_empty());
        assert_eq!(
            conflict_markers(&repo, &base, &[]).unwrap(),
            ["about git.md"]
        );
        let left = "<<<<<<< HEAD\r\n1\r\n=======\r\n2\r\n>>>>>>> mellifer/2-a\r\n";
        let bad = commit(&[("b.txt", left), ("c.txt", "Title\n========\n")], "bad");
        assert_eq!(conflict_markers(&repo, &bad, &known).unwrap(), ["b.txt"]);
        // Half cleaned up is not clean.
        let half = commit(&[("b.txt", "1\n=======\n2\n")], "half");
        assert_eq!(conflict_markers(&repo, &half, &known).unwrap(), ["b.txt"]);
        assert!(conflict_markers(&repo, "nope", &known).is_err());
    }

    #[test]
    fn edits_are_committed_and_never_removed() {
        let (_d, repo) = temp_repo();
        let wt = create(&repo, "mellifer/1-a", None).unwrap();
        let edits = || commit_edits(&repo, &wt.path, &wt.branch, "edits");
        let remove = || remove_finished(&repo, &wt.path, &wt.branch, "edits");
        assert!(!edits().unwrap());
        std::fs::write(wt.path.join("mine.txt"), "mine\n").unwrap();
        assert!(!remove().unwrap());
        assert!(wt.path.join("mine.txt").exists());
        let mine = git(&repo, &["show", "mellifer/1-a:mine.txt"]).unwrap();
        assert_eq!(mine.trim(), "mine");

        // On another branch, its files say nothing about this one.
        git(&wt.path, &["checkout", "-q", "--detach"]).unwrap();
        assert!(edits().is_err());
        git(&wt.path, &["checkout", "-q", "mellifer/1-a"]).unwrap();
        // An emptied folder doesn't delete the work from the branch.
        let link = std::fs::read(wt.path.join(".git")).unwrap();
        for f in [".git", "a.txt", "mine.txt"] {
            std::fs::remove_file(wt.path.join(f)).unwrap();
        }
        assert!(edits().is_err());
        assert!(remove().is_err());
        std::fs::write(wt.path.join(".git"), link).unwrap();
        git(&wt.path, &["checkout", "-q", "."]).unwrap();
        assert!(remove().unwrap());
        assert!(!wt.path.exists());
        assert_eq!(list(&repo).unwrap().len(), 1);
    }

    #[test]
    fn a_repository_inside_keeps_the_folder() {
        let (_d, repo) = temp_repo();
        let wt = create(&repo, "mellifer/1-a", None).unwrap();
        let sub = wt.path.join("sub");
        for args in [
            &["init", "-q", "sub"][..],
            &["-C", "sub", "config", "user.email", "t@example.com"],
            &["-C", "sub", "config", "user.name", "t"],
            &["-C", "sub", "commit", "-q", "--allow-empty", "-m", "x"],
        ] {
            git(&wt.path, args).unwrap();
        }
        let remove = || remove_finished(&repo, &wt.path, &wt.branch, "edits");
        assert!(!remove().unwrap());
        assert!(remove().is_err());
        assert!(sub.join(".git").exists());
    }

    /// Makes every commit on `branch` fail while it is there.
    fn lock(repo: &Path, branch: &str) -> PathBuf {
        let l = repo.join(format!(".git/refs/heads/{branch}.lock"));
        std::fs::write(&l, "").unwrap();
        l
    }

    #[test]
    fn a_failed_commit_keeps_the_folder_at_every_step() {
        let (_d, repo) = temp_repo();
        let wt = create(&repo, "mellifer/1-a", None).unwrap();
        let w = &wt.path;
        let late = w.join("late.txt");
        let remove = |f: &dyn Fn(&Path)| remove_with(&repo, w, &wt.branch, "edits", f);
        let on_branch = |f: &str| git(&repo, &["show", &format!("mellifer/1-a:{f}")]).is_ok();

        // The first look.
        std::fs::write(&late, "late\n").unwrap();
        let l = lock(&repo, &wt.branch);
        assert!(commit_edits(&repo, w, &wt.branch, "edits").is_err());
        assert!(remove(&|_| panic!("moved")).is_err());
        assert!(late.exists() && !on_branch("late.txt"));
        std::fs::remove_file(l).unwrap();
        assert!(!remove(&|_| {}).unwrap());
        assert!(on_branch("late.txt"));

        // The second look, at the folder moved aside.
        let failed = remove(&|p| {
            std::fs::write(p.join("later.txt"), "later\n").unwrap();
            lock(&repo, &wt.branch);
        });
        assert!(failed.is_err());
        assert!(w.join("later.txt").exists() && !on_branch("later.txt"));
        std::fs::remove_file(repo.join(".git/refs/heads/mellifer/1-a.lock")).unwrap();
        assert!(!remove(&|_| {}).unwrap());
        assert!(on_branch("later.txt"));

        // It can't go back, as its place was taken.
        let failed = remove(&|p| {
            std::fs::write(p.join("last.txt"), "last\n").unwrap();
            std::fs::create_dir(w).unwrap();
            std::fs::write(w.join("x"), "x").unwrap();
        });
        let checking = beside(w, ".checking");
        let why = failed.unwrap_err().to_string();
        assert!(why.contains(&*checking.to_string_lossy()), "{why}");
        assert!(remove(&|_| {}).is_err());
        assert!(checking.join("last.txt").exists() && on_branch("last.txt"));
        std::fs::remove_dir_all(w).unwrap();
        restore(w).unwrap();
        assert!(w.join("last.txt").exists());

        // Somebody's git holds the folder's own index. We don't use that one.
        let admin = admin_dir(&common_dir(&repo).unwrap(), w).unwrap();
        std::fs::write(admin.join("index.lock"), "").unwrap();
        std::fs::write(w.join("locked.txt"), "x\n").unwrap();
        assert!(!remove(&|_| {}).unwrap());
        assert!(on_branch("locked.txt"));
        assert!(remove(&|_| {}).unwrap());
        assert!(!w.exists() && !checking.exists());
    }

    /// The same size and time stamp as the committed file.
    #[test]
    fn an_edit_that_looks_unchanged_is_seen() {
        let (_d, repo) = temp_repo();
        let wt = create(&repo, "mellifer/1-a", None).unwrap();
        let file = wt.path.join("same.txt");
        std::fs::write(&file, "one\n").unwrap();
        let commit = || commit_edits(&repo, &wt.path, &wt.branch, "edits").unwrap();
        assert!(commit());
        let time = std::fs::metadata(&file).unwrap().modified().unwrap();
        std::fs::write(&file, "two\n").unwrap();
        let f = std::fs::File::options().write(true).open(&file).unwrap();
        f.set_modified(time).unwrap();
        drop(f);
        assert!(commit());
        assert_eq!(
            git(&repo, &["show", "mellifer/1-a:same.txt"]).unwrap(),
            "two"
        );
    }

    #[test]
    fn a_folder_git_skips_is_an_error() {
        let no = "warning: could not open directory 'sub/': Permission denied";
        assert!(skipped(&format!("warning: x\n{no}\n")).is_some());
        assert!(
            skipped("warning: could not open directory 'a/': No such file or directory").is_none()
        );
        assert!(
            skipped("warning: in the working copy of 'a', LF will be replaced by CRLF").is_none()
        );
    }

    /// The real thing, where a folder can be closed to us (not as root).
    #[cfg(unix)]
    #[test]
    fn a_closed_folder_is_not_forgotten() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, repo) = temp_repo();
        let wt = create(&repo, "mellifer/1-a", None).unwrap();
        let sub = wt.path.join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("mine.txt"), "mine\n").unwrap();
        let mode = |m| std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o000);
        let root = std::fs::read_dir(&sub).is_ok();
        let removed = remove_finished(&repo, &wt.path, &wt.branch, "edits");
        if !root {
            let why = removed.unwrap_err().to_string();
            assert!(why.contains("could not open directory"), "{why}");
        }
        mode(0o755);
        assert!(sub.join("mine.txt").exists());
    }

    /// Somebody saves files all the time while the folder is removed: each is
    /// on the branch or still there.
    #[test]
    fn no_edit_is_lost_while_a_folder_is_removed() {
        let (_d, repo) = temp_repo();
        for n in 0..8 {
            let wt = create(&repo, &format!("mellifer/{n}-a"), None).unwrap();
            let stop = std::sync::atomic::AtomicBool::new(false);
            let order = std::sync::atomic::Ordering::SeqCst;
            let saved = std::thread::scope(|s| {
                let writer = s.spawn(|| {
                    let mut saved = Vec::new();
                    // A pause of another length each time, to hit every step.
                    std::thread::sleep(Duration::from_millis(n * 12));
                    for i in 0.. {
                        let name = format!("f{i}");
                        if std::fs::File::create(wt.path.join(&name)).is_ok() {
                            saved.push(name);
                        }
                        if stop.load(order) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(3));
                    }
                    saved
                });
                // An error is fine too: then the folder stays.
                let _ = remove_finished(&repo, &wt.path, &wt.branch, "edits");
                stop.store(true, order);
                writer.join().unwrap()
            });
            let files = git(&repo, &["ls-tree", "--name-only", &wt.branch]).unwrap();
            for f in saved {
                assert!(
                    wt.path.join(&f).exists() || files.lines().any(|l| l == f),
                    "{f} of round {n} is lost"
                );
            }
        }
    }

    #[test]
    fn commits_a_tree_with_chosen_parents() {
        let (_d, repo) = temp_repo();
        let base = commit_of(&repo, "main").unwrap();
        let tree = tree_of(&repo, "main").unwrap();
        let one = commit_tree(&repo, &tree, std::slice::from_ref(&base), "one").unwrap();
        let parents = [base.clone(), one.clone(), base.clone()];
        let two = commit_tree(&repo, &tree, &parents, "two").unwrap();
        let line = git(&repo, &["rev-list", "--parents", "-n1", &two]).unwrap();
        assert_eq!(line, format!("{two} {base} {one}"));
        assert_eq!(tree_of(&repo, &two).unwrap(), tree);
    }

    const LIMIT: Duration = Duration::from_secs(60);

    fn plain(paths: &[&str]) -> Vec<UncommittedPath> {
        paths
            .iter()
            .map(|p| UncommittedPath {
                path: p.to_string(),
                renamed_from: None,
            })
            .collect()
    }

    /// Every file under `dir` with its contents, `.git` included.
    fn snapshot(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        let mut dirs = vec![dir.to_path_buf()];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                if e.file_type().unwrap().is_dir() {
                    dirs.push(e.path());
                } else {
                    files.insert(e.path(), std::fs::read(e.path()).unwrap());
                }
            }
        }
        files
    }

    /// [`uncommitted`], checking that it changed no file in the checkout,
    /// the index or the rest of `.git`.
    fn check(repo: &Path) -> Uncommitted {
        let before = snapshot(repo);
        let found = uncommitted(repo, LIMIT).unwrap();
        let after = snapshot(repo);
        let changed: Vec<_> = before
            .keys()
            .chain(after.keys())
            .filter(|f| before.get(*f) != after.get(*f))
            .collect();
        assert!(changed.is_empty(), "the check changed {changed:?}");
        found
    }

    #[test]
    fn uncommitted_clean_and_ignored() {
        let (_d, repo) = temp_repo();
        assert!(has_commits(&repo, LIMIT).unwrap());
        assert_eq!(check(&repo), Uncommitted::default());

        std::fs::write(repo.join(".gitignore"), "*.log\nout/\n").unwrap();
        git(&repo, &["add", "."]).unwrap();
        git(&repo, &["commit", "-qm", "ignore"]).unwrap();
        std::fs::write(repo.join("x.log"), "x").unwrap();
        std::fs::create_dir(repo.join("out")).unwrap();
        std::fs::write(repo.join("out/y"), "y").unwrap();
        // Same content, new mtime: git would like to refresh the index here.
        std::fs::write(repo.join("a.txt"), "hi\n").unwrap();
        assert!(check(&repo).is_clean());
    }

    #[test]
    fn uncommitted_modified_staged_deleted_untracked() {
        let (_d, repo) = temp_repo();
        for f in ["b.txt", "c.txt"] {
            std::fs::write(repo.join(f), f).unwrap();
        }
        git(&repo, &["add", "."]).unwrap();
        git(&repo, &["commit", "-qm", "more"]).unwrap();

        std::fs::write(repo.join("a.txt"), "modified\n").unwrap();
        let u = check(&repo);
        assert_eq!((u.changed, u.untracked), (1, 0));
        assert_eq!(u.sample, plain(&["a.txt"]));

        std::fs::write(repo.join("b.txt"), "staged\n").unwrap();
        git(&repo, &["add", "b.txt"]).unwrap();
        assert_eq!(check(&repo).sample, plain(&["a.txt", "b.txt"]));
        // Staged and then edited again still counts once.
        std::fs::write(repo.join("b.txt"), "staged, then edited\n").unwrap();
        std::fs::remove_file(repo.join("c.txt")).unwrap();
        std::fs::create_dir(repo.join("new")).unwrap();
        std::fs::write(repo.join("new/1"), "1").unwrap();
        std::fs::write(repo.join("new/2"), "2").unwrap();
        // The user's config must not hide untracked files.
        git(&repo, &["config", "status.showUntrackedFiles", "no"]).unwrap();
        let u = check(&repo);
        assert_eq!((u.changed, u.untracked), (3, 2));
        assert_eq!(
            u.sample,
            plain(&["a.txt", "b.txt", "c.txt", "new/1", "new/2"])
        );
    }

    #[test]
    fn uncommitted_renames_and_odd_names() {
        let (_d, repo) = temp_repo();
        git(&repo, &["mv", "a.txt", "a new name.txt"]).unwrap();
        std::fs::write(repo.join("été 日本.txt"), "x").unwrap();
        let u = check(&repo);
        assert_eq!((u.changed, u.untracked), (1, 1));
        assert_eq!(
            u.sample,
            [
                UncommittedPath {
                    path: "a new name.txt".into(),
                    renamed_from: Some("a.txt".into()),
                },
                plain(&["été 日本.txt"]).remove(0),
            ]
        );
    }

    #[test]
    fn uncommitted_sample_is_bounded() {
        let (_d, repo) = temp_repo();
        for i in 0..UNCOMMITTED_SAMPLE + 5 {
            std::fs::write(repo.join(format!("n{i}")), "").unwrap();
        }
        let u = check(&repo);
        assert_eq!(u.untracked, UNCOMMITTED_SAMPLE + 5);
        assert_eq!(u.sample.len(), UNCOMMITTED_SAMPLE);
    }

    #[test]
    fn uncommitted_without_commits() {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q"]).unwrap();
        std::fs::write(dir.path().join("a"), "a").unwrap();
        assert!(!has_commits(dir.path(), LIMIT).unwrap());
        assert_eq!(check(dir.path()).untracked, 1);
    }

    #[test]
    fn uncommitted_reports_failure_and_timeout() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            uncommitted(dir.path(), LIMIT),
            Err(Error::Git { .. })
        ));
        // Not a repository is an error, not "no commits".
        assert!(has_commits(dir.path(), LIMIT).is_err());
        let (_d, repo) = temp_repo();
        assert!(matches!(
            uncommitted(&repo, Duration::ZERO),
            Err(Error::Timeout { .. })
        ));
    }

    #[test]
    fn uncommitted_runs_no_fsmonitor() {
        let (d, repo) = temp_repo();
        let marker = d.path().join("ran");
        let path = marker.display().to_string().replace('\\', "/");
        let cmd = format!("touch '{path}' #");
        git(&repo, &["config", "core.fsmonitor", &cmd]).unwrap();
        assert!(check(&repo).is_clean());
        assert!(!marker.exists());
        // The same config does run without the hardening.
        let _ = git(&repo, &["status"]);
        assert!(marker.exists());
    }

    #[test]
    fn status_parser() {
        // An old name that looks like an entry, a newline, a worktree-side
        // rename, an ignored entry and a conflict.
        let raw: &[u8] = b" R to\0?? from\0?? a\nb\0!! skip\0UU both\0";
        let u = parse_status(&mut &raw[..]).unwrap();
        assert_eq!((u.changed, u.untracked), (2, 1));
        assert_eq!(u.sample[0].path, "to");
        assert_eq!(u.sample[0].renamed_from.as_deref(), Some("?? from"));
        assert_eq!(u.sample[1..], plain(&["a\nb", "both"]));
        assert!(parse_status(&mut &b""[..]).unwrap().is_clean());
    }
}
