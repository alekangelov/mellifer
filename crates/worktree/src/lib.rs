//! git worktree create, list and clean up, per run.
//!
//! Each run gets its own worktree on its own branch, kept outside the repo at
//! `<repo>/../.mellifer-worktrees/<repo-name>/<name>` so agents never see each
//! other's half-finished edits.

use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not run git: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("git {args} failed: {stderr}")]
    Git { args: String, stderr: String },
    #[error("{0} is not inside a git repository")]
    NotARepo(PathBuf),
    #[error("refusing to use the worktree {0}")]
    Untrusted(String),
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
    let out = Command::new("git").arg("-C").arg(dir).args(args).output()?;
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
        path: path.canonicalize()?,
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
    };
    let run = |args: &[&str]| -> Result<String> {
        let out = Command::new("git")
            .args(HARDENED)
            .args(args)
            .current_dir(wt)
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_COMMON_DIR")
            .env("GIT_DIR", &common)
            .env("GIT_WORK_TREE", wt)
            .env("GIT_INDEX_FILE", index.path())
            .output()?;
        if !out.status.success() {
            return Err(Error::Git {
                args: args.join(" "),
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    };
    let r = format!("refs/heads/{branch}");
    let old = run(&["rev-parse", "--verify", &format!("{r}^{{commit}}")])?;
    run(&["read-tree", &old])?;
    run(&["add", "-A", "--", "."])?;
    let tree = run(&["write-tree"])?;
    if tree == run(&["rev-parse", &format!("{old}^{{tree}}")])? {
        return Ok(false);
    }
    let new = run(&["commit-tree", &tree, "-p", &old, "-m", message])?;
    run(&["update-ref", &r, &new, &old])?;
    if let Some(a) = admin {
        // Keep the worktree's view in step with its branch.
        let _ = index.persist(a.join("index"));
    }
    Ok(true)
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
        ] {
            git(&repo, args).unwrap();
        }
        std::fs::write(repo.join("a.txt"), "hi\n").unwrap();
        git(&repo, &["add", "."]).unwrap();
        git(&repo, &["commit", "-qm", "init"]).unwrap();
        (dir, repo.canonicalize().unwrap())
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
                .starts_with(default_root(&repo).canonicalize().unwrap())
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
}
