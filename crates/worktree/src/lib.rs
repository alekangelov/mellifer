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
    #[error("{0}: .git does not point into the repository's worktrees; refusing to run git there")]
    Tampered(PathBuf),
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

/// Agents can write anywhere in their worktree, including the `.git` file
/// that tells git where the worktree's metadata lives. Pointing it at a
/// crafted git dir would make our own git calls load the agent's config
/// (fsmonitor, filters, pager…) and run its commands. Before running git in
/// a worktree, check that `.git` is a plain file pointing into the main
/// repository's `worktrees/` directory.
pub fn verify_linked(wt: &Path, repo: &Path) -> Result<()> {
    let bad = || Error::Tampered(wt.to_path_buf());
    let dotgit = wt.join(".git");
    let meta = std::fs::symlink_metadata(&dotgit).map_err(|_| bad())?;
    if !meta.file_type().is_file() {
        return Err(bad());
    }
    let text = std::fs::read_to_string(&dotgit).map_err(|_| bad())?;
    let target = text
        .trim_end()
        .strip_prefix("gitdir: ")
        .filter(|t| !t.contains('\n'))
        .ok_or_else(bad)?;
    let target = std::fs::canonicalize(wt.join(target)).map_err(|_| bad())?;
    let common = git(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let common = std::fs::canonicalize(common.trim()).map_err(|_| bad())?;
    if target.parent() != Some(common.join("worktrees").as_path()) {
        return Err(bad());
    }
    Ok(())
}

/// Git options for commands run in a worktree agents have written to: no
/// hooks and no fsmonitor, whatever the repository's config says.
pub const HARDENED: [&str; 4] = [
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
];

/// Stage and commit everything in `dir`. Returns false when there was
/// nothing to commit.
pub fn commit_all(dir: &Path, message: &str) -> Result<bool> {
    let h = |args: &[&str]| -> Vec<String> {
        HARDENED.iter().chain(args).map(|s| s.to_string()).collect()
    };
    let run = |args: Vec<String>| {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        git(dir, &a)
    };
    if run(h(&["status", "--porcelain"]))?.is_empty() {
        return Ok(false);
    }
    run(h(&["add", "-A"]))?;
    run(h(&["commit", "-q", "--no-verify", "-m", message]))?;
    Ok(true)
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
        verify_linked(&wt.path, &repo).unwrap();
        assert!(commit_all(&wt.path, "add c").unwrap());
        assert!(!commit_all(&wt.path, "nothing").unwrap());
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
    fn tampered_gitfile_is_refused() {
        let (_d, repo) = temp_repo();
        let wt = create(&repo, "mellifer/t2", None).unwrap();
        verify_linked(&wt.path, &repo).unwrap();
        // Point .git at a git dir the agent controls.
        let evil = wt.path.join("evil");
        std::fs::create_dir(&evil).unwrap();
        std::fs::write(
            wt.path.join(".git"),
            format!("gitdir: {}\n", evil.display()),
        )
        .unwrap();
        assert!(matches!(
            verify_linked(&wt.path, &repo),
            Err(Error::Tampered(_))
        ));
        std::fs::remove_file(wt.path.join(".git")).unwrap();
        assert!(matches!(
            verify_linked(&wt.path, &repo),
            Err(Error::Tampered(_))
        ));
    }
}
