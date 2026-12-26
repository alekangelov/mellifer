//! Commits somebody else made on a goal's branch. Mellifer builds that branch
//! again for every retry and repair, so it remembers what it wrote there
//! itself: anything on top is brought onto the new branch, or saved under a
//! branch of its own when that doesn't go cleanly.
//!
//! Between finding the commits and a goal that is done there can be many
//! rebuilds, some of which stop before the commits are back on the branch. So
//! they are listed in the goal's `own` column, and a ref under
//! `refs/mellifer/` keeps git from collecting them.

use std::path::Path;

use mellifer_core::{Author, Goal};
use mellifer_worktree::{commit_of, run_git};
use serde::{Deserialize, Serialize};

use crate::{Daemon, Error, Result};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Own {
    /// The goal branch as Mellifer left it.
    written: Option<String>,
    /// The commits to bring along, oldest first.
    theirs: Vec<String>,
}

fn load(d: &Daemon, goal: &Goal) -> Result<Own> {
    let json = d.db(|s| s.goal_own(goal.id))?;
    Ok(json
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default())
}

fn save(d: &Daemon, goal: &Goal, own: &Own) -> Result<()> {
    let json = serde_json::to_string(own).unwrap_or_default();
    d.db(|s| s.set_goal_own(goal.id, Some(&json)))
}

fn git(repo: &Path, args: &[&str]) -> Result<String> {
    run_git(repo, args).map_err(|e| Error::Invalid(e.to_string()))
}

/// Also false when git doesn't know: then nothing is taken for ours.
fn contains(repo: &Path, tip: &str, commit: &str) -> bool {
    run_git(repo, &["merge-base", "--is-ancestor", commit, tip]).is_ok()
}

fn commits(repo: &Path, range: &[&str]) -> Result<Vec<String>> {
    let mut args = vec!["rev-list", "--reverse", "--topo-order"];
    args.extend(range);
    Ok(git(repo, &args)?.lines().map(str::to_string).collect())
}

fn keep_ref(goal: &Goal, commit: &str) -> String {
    format!("refs/mellifer/goal-{}/{commit}", goal.id)
}

/// Drop the refs of commits that are no longer listed.
fn tidy_refs(repo: &Path, goal: &Goal, theirs: &[String]) {
    let under = format!("refs/mellifer/goal-{}/", goal.id);
    let all = run_git(repo, &["for-each-ref", "--format=%(refname)", &under]);
    for r in all.unwrap_or_default().lines() {
        if !theirs.iter().any(|c| keep_ref(goal, c) == r) {
            let _ = run_git(repo, &["update-ref", "-d", r]);
        }
    }
}

/// Put `commit` on a branch of its own next to the goal's.
fn save_branch(repo: &Path, branch: &str, commit: &str) -> Result<String> {
    for n in 1.. {
        let name = match n {
            1 => format!("{branch}-your-commits"),
            n => format!("{branch}-your-commits-{n}"),
        };
        match commit_of(repo, &format!("refs/heads/{name}")) {
            Ok(c) if c == commit => return Ok(name),
            Ok(_) => {}
            Err(_) => {
                git(repo, &["branch", "--no-track", &name, commit])?;
                return Ok(name);
            }
        }
    }
    unreachable!()
}

/// Before the goal branch is built again: remember what others added to it.
/// The branch may be deleted once this returned `Ok`.
pub(crate) fn remember(d: &Daemon, goal: &Goal, repo: &Path, branch: &str) -> Result<()> {
    // Not `commit_of`: git failing must not look like "there is no branch".
    let head = format!("refs/heads/{branch}");
    let tip = git(repo, &["for-each-ref", "--format=%(objectname)", &head])?;
    if tip.is_empty() {
        return Ok(());
    }
    let mut own = load(d, goal)?;
    let on_top = match &own.written {
        // Unchanged, or set back to something older.
        Some(w) if contains(repo, w, &tip) => return Ok(()),
        // A merge can't be repeated elsewhere like an ordinary commit.
        Some(w) if contains(repo, &tip, w) => {
            let range = [tip.as_str(), &format!("^{w}")];
            let merges = commits(repo, &[&["--min-parents=2"], &range[..]].concat())?;
            merges.is_empty().then(|| commits(repo, &range))
        }
        _ => None,
    };
    match on_top.transpose()? {
        Some(new) => {
            for c in new {
                git(repo, &["update-ref", &keep_ref(goal, &c), &c])?;
                if !own.theirs.contains(&c) {
                    own.theirs.push(c);
                }
            }
        }
        None => {
            let name = save_branch(repo, branch, &tip)?;
            let text = format!(
                "The branch {branch} had commits I can't tell from yours. I have to build it \
                 again for goal #{}, so I saved it as {name} first. Those commits are not in the \
                 goal's branch.",
                goal.id
            );
            d.db(|s| s.add_checkin(goal.crew_id, Some(goal.id), Author::Crew, &text))?;
        }
    }
    save(d, goal, &own)
}

/// The goal branch is now as Mellifer made it, at `tip`.
pub(crate) fn wrote(d: &Daemon, goal: &Goal, tip: &str) -> Result<()> {
    let mut own = load(d, goal)?;
    own.written = Some(tip.to_string());
    save(d, goal, &own)
}

/// Bring the remembered commits onto the goal branch in its fresh worktree
/// `wt`, in which nothing else ran yet. The new tip, if any were missing there.
pub(crate) fn bring(
    d: &Daemon,
    goal: &Goal,
    repo: &Path,
    branch: &str,
    wt: &Path,
) -> Result<Option<String>> {
    let head = format!("refs/heads/{branch}");
    let before = git(repo, &["rev-parse", &head])?;
    let mut own = load(d, goal)?;
    let (there, missing): (Vec<_>, Vec<_>) = own
        .theirs
        .into_iter()
        .partition(|c| contains(repo, &before, c));
    own.theirs = there;
    if missing.is_empty() {
        return Ok(None);
    }
    let mut pick: Vec<&str> = mellifer_worktree::HARDENED.to_vec();
    pick.extend(["-c", "commit.gpgSign=false", "cherry-pick"]);
    pick.push("--keep-redundant-commits");
    pick.extend(missing.iter().map(String::as_str));
    let picked = run_git(wt, &pick);
    let mut text;
    let tip = if picked.is_ok() {
        let tip = git(repo, &["rev-parse", &head])?;
        // From here on the copies count, should the branch be built again.
        own.theirs
            .extend(commits(repo, &[&tip, &format!("^{before}")])?);
        for c in &own.theirs {
            git(repo, &["update-ref", &keep_ref(goal, c), c])?;
        }
        let n = missing.len();
        text = format!("I built {branch} again and brought your {n} commit(s) onto it.");
        own.written = Some(tip.clone());
        Some(tip)
    } else {
        // Saved before anything else can go wrong.
        let mut find = vec!["merge-base", "--independent"];
        find.extend(missing.iter().map(String::as_str));
        let mut saved = Vec::new();
        for c in git(repo, &find)?.lines() {
            saved.push(save_branch(repo, branch, c)?);
        }
        let mut reset: Vec<&str> = mellifer_worktree::HARDENED.to_vec();
        reset.extend(["reset", "-q", "--hard", &before]);
        let _ = run_git(wt, &["cherry-pick", "--quit"]);
        git(wt, &reset)?;
        text = format!(
            "I built {branch} again, but your {} commit(s) on it don't fit the new version. They \
             are not in the goal's branch. I saved them on {}.",
            missing.len(),
            saved.join(" and ")
        );
        let see = format!(
            "\nTo add them yourself: git cherry-pick {}",
            missing.join(" ")
        );
        text.push_str(&see);
        None
    };
    save(d, goal, &own)?;
    tidy_refs(repo, goal, &own.theirs);
    d.db(|s| s.add_checkin(goal.crew_id, Some(goal.id), Author::Crew, &text))?;
    Ok(tip)
}

/// The goal is done: its branch has everything and is not built again.
pub(crate) fn done(d: &Daemon, goal: &Goal, repo: &Path) -> Result<()> {
    d.db(|s| s.set_goal_own(goal.id, None))?;
    tidy_refs(repo, goal, &[]);
    Ok(())
}
