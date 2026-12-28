//! What the user does with an agent's changes: take some back, bring them
//! back again, and commit what was picked.
//!
//! The work on the files is `mellifer_keep::undo` and `mellifer_keep::commit`,
//! here or on the box. This decides whether it may happen: only while no agent
//! is at work in the folder, and only with the changes the user was looking
//! at. A chat that gets a message meanwhile waits for it to end.

use std::io;
use std::path::{Path, PathBuf};
use std::process::ChildStdout;
use std::sync::Mutex;
use std::time::Duration;

use mellifer_core::{BoxHost, GoalStatus, Id, Project};
use mellifer_keep::commit::{self, Made};
use mellifer_keep::edit::{self, Edit, Run};
use mellifer_keep::files::Reply;
use mellifer_keep::link::Trouble;
use mellifer_keep::undo::{self, Outcome};
use mellifer_protocol::review::{
    CommitParams, Committed, FileState, Hunk, LineKind, RedoParams, Review, ReviewFile, ReviewOf,
    Since, UndoParams, Undone,
};
use mellifer_store::{Reviewed, UndoNote};

use crate::review::{Pinned, pinned};
use crate::{Daemon, Error, Result, box_files, boxes, snapshots};

/// A folder somebody writes in right now: the box, the path there, and what
/// is being done.
type Write = (Option<String>, String, &'static str);

#[derive(Default)]
pub(crate) struct Writing(Mutex<Vec<Write>>);

impl Writing {
    pub(crate) fn count(&self) -> usize {
        lock(&self.0).len()
    }
}

/// Nobody else writes there until this is dropped.
pub(crate) struct Guard<'a>(&'a Daemon, Write);

/// What a message waits for, as in "Waiting for …".
const COMMIT: &str = "the commit in this folder and its hooks";
const UNDO: &str = "an undo in this folder";

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let mut all = lock(&self.0.inner.writing.0);
        if let Some(i) = all.iter().position(|w| *w == self.1) {
            all.swap_remove(i);
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The same folder, or one in the other.
pub(crate) fn meet(a: &str, b: &str) -> bool {
    let words = |p: &str| -> Vec<String> {
        let p = if cfg!(windows) {
            p.to_lowercase()
        } else {
            p.into()
        };
        let all = p.split(['/', '\\']).filter(|w| !w.is_empty());
        all.map(String::from).collect()
    };
    let (a, b) = (words(a), words(b));
    let n = a.len().min(b.len());
    a[..n] == b[..n]
}

/// `None` while an agent is at work in the folder, or somebody writes there.
pub(crate) fn begin<'a>(
    d: &'a Daemon,
    box_name: Option<&str>,
    path: &str,
    what: &'static str,
) -> Result<Option<Guard<'a>>> {
    // A message puts its chat in here first and then looks at `writing`.
    let chats = lock(&d.inner.chats);
    for id in chats.keys() {
        let p = d.db(|s| s.workplace(*id))?;
        if p.box_name.as_deref() == box_name && meet(&p.path, path) {
            return Ok(None);
        }
    }
    let mut all = lock(&d.inner.writing.0);
    if all
        .iter()
        .any(|(on, p, _)| on.as_deref() == box_name && meet(p, path))
    {
        return Ok(None);
    }
    let me = (box_name.map(String::from), path.to_string(), what);
    all.push(me.clone());
    Ok(Some(Guard(d, me)))
}

/// Before an agent starts in the folder of `p`: let what is being written
/// there end. `each` hears what that is, and ends the wait with `false`; that
/// is the answer then too.
pub(crate) async fn wait_for(d: &Daemon, p: &Project, each: impl Fn(&'static str) -> bool) -> bool {
    let busy = || {
        let all = lock(&d.inner.writing.0);
        let mut all = all.iter();
        all.find(|(on, path, _)| *on == p.box_name && meet(path, &p.path))
            .map(|w| w.2)
    };
    while let Some(what) = busy() {
        if !each(what) {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    true
}

/// Ask the helper on `host`: `review …`, see [`mellifer_keep::review`].
pub(crate) async fn on_box<T: Send + 'static>(
    d: &Daemon,
    host: &BoxHost,
    args: Vec<String>,
    input: Vec<u8>,
    read: impl Fn(&mut Reply<ChildStdout>) -> io::Result<T> + Send + 'static,
) -> std::result::Result<T, Trouble> {
    box_files::call(d, host, "review", args, input, Default::default(), read).await
}

pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> std::result::Result<T, String> + Send + 'static,
) -> std::result::Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
}

/// Text of git, hooks or tests, with its lines, safe to show.
pub(crate) fn shown(text: &str, max: usize) -> String {
    let mut out = String::new();
    for l in text.lines() {
        // The last of what a line that is written over and over says.
        let l = l.trim_end_matches('\r');
        let l = l.rsplit('\r').next().unwrap_or(l);
        out.push_str(&mellifer_core::remote::printable(
            &l.replace('\t', "    "),
            max,
        ));
        out.push('\n');
    }
    let from = out.chars().count().saturating_sub(max);
    out.chars().skip(from).collect()
}

/// A line in the answer a box or this computer gave.
fn bad(why: String) -> Error {
    Error::Invalid(shown(&why, 4000).trim().to_string())
}

/// The project a chat works in, and its box. `path` is the chat's own copy of
/// the project if it has one (see `copies.rs`): ask this, not the project.
pub(crate) fn project_of(d: &Daemon, session: Id) -> Result<(Project, Option<BoxHost>)> {
    let (p, host) = d.db(|s| {
        let p = s.workplace(session)?;
        let h = p.box_name.as_deref().map(|n| s.box_named(n)).transpose()?;
        Ok((p, h))
    })?;
    if let Some(h) = &host {
        boxes::checked(h)?;
    }
    Ok((p, host))
}

// ------------------------------------------------------- what was picked

/// The lines a hunk changes, as groups that belong together.
pub(crate) fn runs(h: &Hunk) -> Vec<Run> {
    let first = |f: fn(&mellifer_protocol::review::DiffLine) -> Option<u32>, start: u32| {
        // A side without lines names the one before.
        h.lines.iter().find_map(f).unwrap_or(start + 1)
    };
    let (mut old, mut new) = (first(|l| l.old, h.old_start), first(|l| l.new, h.new_start));
    let mut all: Vec<Run> = Vec::new();
    let mut open = false;
    for l in &h.lines {
        if l.kind == LineKind::Same {
            (old, new, open) = (old + 1, new + 1, false);
            continue;
        }
        if !open {
            all.push(Run {
                old: (old, 0),
                new: (new, 0),
            });
            open = true;
        }
        if let Some(r) = all.last_mut() {
            match l.kind {
                LineKind::Removed => (r.old.1, old) = (r.old.1 + 1, old + 1),
                _ => (r.new.1, new) = (r.new.1 + 1, new + 1),
            }
        }
    }
    all
}

/// Everything of a file, or these hunks of it.
fn edit(f: &ReviewFile, hunks: Option<&[&Hunk]>) -> Edit {
    let runs = hunks.map(|all| {
        let mut runs: Vec<Run> = all.iter().flat_map(|h| runs(h)).collect();
        runs.sort_by_key(|r| (r.new, r.old));
        runs
    });
    Edit {
        path: f.path.clone(),
        was: f.was.clone().filter(|_| f.state == FileState::Moved),
        runs,
    }
}

/// What the user picked. `None` if the review has no such thing.
pub(crate) fn picked(r: &Review, hunks: &[String], files: &[String]) -> Option<Vec<Edit>> {
    let mut left: Vec<&String> = hunks.iter().collect();
    left.sort();
    left.dedup();
    let mut out = Vec::new();
    for f in &r.files {
        let mine: Vec<&Hunk> = f.hunks.iter().filter(|h| hunks.contains(&h.id)).collect();
        left.retain(|id| !mine.iter().any(|h| h.id == **id));
        if files.contains(&f.path) {
            out.push(edit(f, None));
        } else if !mine.is_empty() {
            // All that there is, so the file itself goes or comes too.
            let all = mine.len() == f.hunks.len()
                && f.left_out == 0
                && matches!(f.state, FileState::New | FileState::Deleted);
            out.push(edit(f, (!all).then_some(&mine[..])));
        }
    }
    let there = |p: &String| r.files.iter().any(|f| f.path == *p);
    (left.is_empty() && files.iter().all(there)).then_some(out)
}

// ------------------------------------------------------------------- undo

pub(crate) fn store(d: &Daemon) -> PathBuf {
    d.inner.cfg.home.join("undo")
}

/// The name of an undo's copy: other services may use the same box.
pub(crate) fn key(d: &Daemon, id: Id) -> Result<String> {
    Ok(format!("{}-{id}", d.db(|s| s.review_home())?))
}

fn outcome(r: &mut Reply<ChildStdout>) -> io::Result<Outcome> {
    r.rest(0)?;
    match r.word(0) {
        "done" => Ok(Outcome::Done),
        "changed" => Ok(Outcome::Changed),
        _ => Err(io::Error::other("the box gave no sensible answer")),
    }
}

/// The answer got lost: ask what became of it.
pub(crate) async fn ask_again(
    d: &Daemon,
    host: &BoxHost,
    key: &str,
) -> std::result::Result<Outcome, Trouble> {
    let mut last = Trouble::Cut(String::new());
    for wait in [1, 3, 8] {
        tokio::time::sleep(Duration::from_secs(wait)).await;
        let args = vec!["is-done".into(), key.to_string()];
        let r = on_box(d, host, args, Vec::new(), |r| {
            r.rest(0)?;
            Ok(r.word(0) == "true")
        });
        match r.await {
            Ok(true) => return Ok(Outcome::Done),
            Ok(false) => {
                return Err(Trouble::Said(
                    "The connection was lost before anything was done. Try again.".into(),
                ));
            }
            Err(t) => last = t,
        }
    }
    Err(last)
}

/// Do it, with a note before and after: one that ends in between is found
/// again by [`recover`].
async fn noted(
    d: &Daemon,
    of: Reviewed,
    host: Option<&BoxHost>,
    path: &str,
    args: impl FnOnce(&str) -> (Vec<String>, Vec<u8>),
    here: impl FnOnce(&Path, &str) -> std::result::Result<Outcome, String> + Send + 'static,
) -> Result<Undone> {
    let id = d.db(|s| s.add_undo(of, host.map(|h| &h.name[..]), path))?;
    let key = key(d, id)?;
    let done = match host {
        None => {
            let store = store(d);
            blocking(move || here(&store, &key)).await.map_err(bad)
        }
        Some(h) => {
            let (args, input) = args(&key);
            let mut r = on_box(d, h, args, input, outcome).await;
            if let Err(Trouble::Cut(_)) = r {
                r = ask_again(d, h, &key).await;
            }
            if let Err(Trouble::Cut(e)) = r {
                // The note stays open: nobody knows.
                let why = box_files::words(h, Trouble::Cut(e));
                return Err(Error::Invalid(format!(
                    "{why}. Look at the changes again before you go on: it may be done or not."
                )));
            }
            r.map_err(|t| Error::Invalid(box_files::words(h, t)))
        }
    };
    match done {
        Ok(Outcome::Done) => {
            d.db(|s| s.undo_done(id, None))?;
            Ok(Undone::Done { id })
        }
        Ok(Outcome::Changed) => {
            d.db(|s| s.drop_undo(id))?;
            Ok(Undone::Changed)
        }
        Err(e) => {
            d.db(|s| s.drop_undo(id))?;
            Err(e)
        }
    }
}

const NOTHING: &str = "Nothing is picked.";

/// Take back what was picked.
pub async fn undo(d: &Daemon, p: UndoParams) -> Result<Undone> {
    if p.hunks.is_empty() && p.files.is_empty() {
        return Err(Error::Invalid(NOTHING.into()));
    }
    let id = match p.review {
        ReviewOf::Session(id) => id,
        ReviewOf::Goal(id) => return undo_goal(d, id, p).await,
    };
    let (project, host) = project_of(d, id)?;
    let Some(_guard) = begin(d, project.box_name.as_deref(), &project.path, UNDO)? else {
        return Ok(Undone::Busy);
    };
    let Some(now) = pinned(d, p.review, p.since, p.ignore_space, &p.version).await? else {
        return Ok(Undone::Changed);
    };
    let Some(edits) = picked(&now.review, &p.hunks, &p.files) else {
        return Ok(Undone::Changed);
    };
    let wish = undo::Wish {
        old: now.old,
        new: now.new,
        edits,
        fit: p.ignore_space,
    };
    let of = Reviewed { goal: false, id };
    let (w, path) = (wish.clone(), project.path.clone());
    let args = |key: &str| {
        let fit = if w.fit { "1" } else { "0" };
        let args = ["undo", &path, key, fit, &w.old, &w.new];
        let input = mellifer_keep::review::asked(&edit::text(&w.edits));
        (args.map(String::from).to_vec(), input)
    };
    let dir = PathBuf::from(&project.path);
    noted(
        d,
        of,
        host.as_ref(),
        &project.path,
        args,
        move |store, key| undo::undo(&dir, store, key, &wish),
    )
    .await
}

/// Bring back what an undo took away.
pub async fn redo(d: &Daemon, p: RedoParams) -> Result<Undone> {
    let u = d.db(|s| s.undo_note(p.id))?;
    if !u.done {
        return Err(Error::Invalid(
            "Nobody knows how this undo ended, so it can't be brought back.".into(),
        ));
    }
    if u.of.goal {
        return redo_goal(d, u).await;
    }
    let host = match &u.box_name {
        Some(n) => {
            let h = d.db(|s| s.box_named(n))?;
            boxes::checked(&h)?;
            Some(h)
        }
        None => None,
    };
    let Some(_guard) = begin(d, u.box_name.as_deref(), &u.path, UNDO)? else {
        return Ok(Undone::Busy);
    };
    let old = key(d, u.id)?;
    let o = old.clone();
    let args = |key: &str| (vec!["redo".into(), o, key.into()], Vec::new());
    let r = noted(d, u.of, host.as_ref(), &u.path, args, move |store, key| {
        undo::redo(store, &old, key)
    });
    let r = r.await?;
    if matches!(r, Undone::Done { .. }) {
        d.db(|s| s.drop_undo(u.id))?;
    }
    Ok(r)
}

/// What is staged is older than the last commit, and it isn't certain why.
const UNTIDY: &str = "What git has staged here is older than the last commit, and Mellifer left it \
                      as it is, because something else happened at the same time. If “git status” \
                      shows changes to be committed that you didn’t stage, “git reset” takes them \
                      out of there. Your files stay as they are.";

/// The chat says it, its agent needn't hear of it.
pub(crate) fn tell(d: &Daemon, id: Id, text: &str) {
    let e = serde_json::json!({"type": mellifer_protocol::MOVED, "text": text, "quiet": true});
    if let Err(e) = d.db(|s| s.append_session_event(id, &e.to_string(), 0.0)) {
        eprintln!("could not write into a chat: {e}");
    }
}

pub(crate) fn tell_untidy(d: &Daemon, id: Id) {
    tell(d, id, UNTIDY);
}

/// The newest chat in that folder says it.
fn tell_untidy_in(d: &Daemon, folder: &Path) {
    let known = d.db(|s| Ok((s.projects()?, s.sessions()?)));
    let (projects, sessions) = known.unwrap_or_default();
    let here = |s: &&mellifer_core::Session| {
        let own = projects.iter().find(|p| p.id == s.project_id);
        let own = own.filter(|p| p.box_name.is_none());
        let copy = s.copy.as_ref().map(|c| &c.path).filter(|p| !p.is_empty());
        own.is_some_and(|p| Path::new(copy.unwrap_or(&p.path)) == folder)
    };
    if let Some(s) = sessions.iter().filter(here).max_by_key(|s| s.id) {
        tell_untidy(d, s.id);
    }
}

/// The folders on this computer that chats work in.
fn folders(d: &Daemon) -> Vec<PathBuf> {
    let known = d.db(|s| Ok((s.projects()?, s.sessions()?)));
    let (projects, sessions) = known.unwrap_or_default();
    let here = |id| projects.iter().any(|p| p.id == id && p.box_name.is_none());
    let copies = sessions.iter().filter(|s| here(s.project_id));
    let copies = copies.filter_map(|s| Some(s.copy.as_ref()?.path.clone()));
    let own = projects.iter().filter(|p| p.box_name.is_none());
    let own = own.map(|p| p.path.clone()).chain(copies);
    own.filter(|p| !p.is_empty()).map(PathBuf::from).collect()
}

/// When the service starts: what the last one left half done here is put back
/// as it was, before any agent runs. What is known of boxes is asked later.
pub(crate) fn recover(d: &Daemon) {
    if let Err(e) = undo::recover(&store(d)) {
        eprintln!("melliferd: an undo that was cut off: {e}");
    }
    let shelf = snapshots::shelf(d);
    tokio::task::spawn_blocking(move || mellifer_keep::carry::recover(&shelf));
    // A commit that was cut off, before the user makes one of their own. Git
    // and its hooks can be at it still, for ten minutes at most.
    let (mut open, own) = (folders(d), d.clone());
    tokio::spawn(async move {
        for _ in 0..11 * 60 {
            let look = move || {
                let look = |f: PathBuf| (commit::mend(&f), commit::left(&f), f);
                open.into_iter().map(look).collect::<Vec<_>>()
            };
            let all = tokio::task::spawn_blocking(look).await.unwrap_or_default();
            for (_, _, f) in all.iter().filter(|(_, left, _)| *left) {
                tell_untidy_in(&own, f);
            }
            let all = all.into_iter().filter(|(open, _, _)| *open);
            open = all.map(|(_, _, f)| f).collect();
            if open.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    });
    crate::carry::tell_all(d);
    if !d.inner.restored {
        // Chats this database doesn't know may come back with the other one.
        crate::copies::recover(d);
        snapshots::tidy(d);
    }
    let open = d.db(|s| s.open_undos()).unwrap_or_default();
    for u in open {
        let Ok(key) = key(d, u.id) else { continue };
        let (d, id) = (d.clone(), u.id);
        let end = move |d: &Daemon, done: bool| {
            let _ = d.db(|s| match done {
                true => s.undo_done(id, None),
                false => s.drop_undo(id),
            });
        };
        let Some(name) = u.box_name else {
            // A goal's is one step of git, and its commit can be seen.
            end(
                &d,
                !u.of.goal && undo::is_done(&store(&d), &key).unwrap_or(false),
            );
            continue;
        };
        tokio::spawn(async move {
            let Ok(h) = d.db(|s| s.box_named(&name)) else {
                return;
            };
            match ask_again(&d, &h, &key).await {
                Ok(o) => end(&d, o == Outcome::Done),
                Err(Trouble::Said(_)) => end(&d, false),
                Err(_) => {}
            }
        });
    }
}

// ---------------------------------------------------------- a goal's branch

/// Nobody builds the goal's branch meanwhile.
struct Branch<'a>(&'a Daemon, Id);

impl Drop for Branch<'_> {
    fn drop(&mut self) {
        let again = lock(&self.0.inner.merging).remove(&self.1);
        // Its last task may have ended just now, and was turned away.
        if let Err(e) = crate::lifecycle::maybe_merge(self.0, self.1, again.unwrap_or(false)) {
            eprintln!("melliferd: goal #{}: {e}", self.1);
        }
        self.0.wake();
    }
}

fn branch_guard(d: &Daemon, id: Id) -> Option<Branch<'_>> {
    let mut all = lock(&d.inner.merging);
    if all.contains_key(&id) {
        return None;
    }
    all.insert(id, false);
    Some(Branch(d, id))
}

/// The goal's branch and its last commit, if a commit can be put on it.
fn tip(d: &Daemon, id: Id) -> Result<(PathBuf, String, String)> {
    let (goal, repo) = d.db(|s| {
        let g = s.goal(id)?;
        let c = s.crew(g.crew_id)?;
        Ok((g, c.repo))
    })?;
    if goal.status == GoalStatus::Merging {
        return Err(Error::Invalid(
            "The goal's work is being put together right now. Try again when that is done.".into(),
        ));
    }
    let branch = goal
        .branch
        .unwrap_or_else(|| mellifer_core::goal_branch(goal.id, &goal.text));
    let git = |e: mellifer_worktree::Error| Error::Invalid(e.to_string());
    let all = mellifer_worktree::list(&repo).map_err(git)?;
    if let Some(w) = all.iter().find(|w| w.branch.as_deref() == Some(&branch)) {
        return Err(Error::Invalid(format!(
            "The branch {branch} is open in {}. Undo it there, or switch that folder to another \
             branch first.",
            w.path.display()
        )));
    }
    let c = mellifer_worktree::commit_of(&repo, &format!("refs/heads/{branch}")).map_err(git)?;
    Ok((repo, branch, c))
}

/// A commit on the branch that makes it `tree`. `None` if the branch moved.
fn put(
    d: &Daemon,
    id: Id,
    (repo, branch, tip): (PathBuf, String, String),
    tree: &str,
    message: &str,
) -> Result<Option<Undone>> {
    let git = |e: mellifer_worktree::Error| Error::Invalid(e.to_string());
    let of = Reviewed { goal: true, id };
    let c = mellifer_worktree::commit_tree(&repo, tree, std::slice::from_ref(&tip), message)
        .map_err(git)?;
    let head = format!("refs/heads/{branch}");
    if mellifer_worktree::run_git(&repo, &["update-ref", &head, &c, &tip]).is_err() {
        return Ok(None);
    }
    let path = repo.to_string_lossy().into_owned();
    let n = d.db(|s| {
        let n = s.add_undo(of, None, &path)?;
        s.undo_done(n, Some(&c))?;
        Ok(n)
    })?;
    Ok(Some(Undone::Done { id: n }))
}

async fn undo_goal(d: &Daemon, id: Id, p: UndoParams) -> Result<Undone> {
    let Some(_guard) = branch_guard(d, id) else {
        return Ok(Undone::Busy);
    };
    let at = tip(d, id)?;
    let Some(now) = pinned(d, p.review, p.since, p.ignore_space, &p.version).await? else {
        return Ok(Undone::Changed);
    };
    let Some(edits) = picked(&now.review, &p.hunks, &p.files) else {
        return Ok(Undone::Changed);
    };
    let repo = at.0.clone();
    if mellifer_worktree::tree_of(&repo, &at.2).ok() != Some(now.new.clone()) {
        return Ok(Undone::Changed);
    }
    let names: Vec<String> = edits.iter().map(|e| format!("  {}", e.path)).collect();
    let tree = blocking(move || mellifer_keep::prove::reversed(&repo, &now.old, &now.new, &edits));
    let Some(tree) = tree.await.map_err(bad)? else {
        return Ok(Undone::Changed);
    };
    let message = format!("Take back part of goal #{id}\n\n{}", names.join("\n"));
    Ok(put(d, id, at, &tree, &message)?.unwrap_or(Undone::Changed))
}

async fn redo_goal(d: &Daemon, u: UndoNote) -> Result<Undone> {
    let id = u.of.id;
    let Some(_guard) = branch_guard(d, id) else {
        return Ok(Undone::Busy);
    };
    let at = tip(d, id)?;
    let Some(c) = u.commit.filter(|c| *c == at.2) else {
        return Ok(Undone::Changed);
    };
    let tree = mellifer_worktree::tree_of(&at.0, &format!("{c}~1"))
        .map_err(|e| Error::Invalid(e.to_string()))?;
    let message = format!("Bring back part of goal #{id}");
    let r = put(d, id, at, &tree, &message)?.unwrap_or(Undone::Changed);
    if matches!(r, Undone::Done { .. }) {
        d.db(|s| s.drop_undo(u.id))?;
    }
    Ok(r)
}

// ----------------------------------------------------------------- commit

/// Commit what was picked, or everything when nothing is.
pub async fn commit(d: &Daemon, p: CommitParams) -> Result<Committed> {
    let ReviewOf::Session(id) = p.review else {
        return Err(Error::Invalid(
            "A goal's work is committed already, on its own branch.".into(),
        ));
    };
    if p.message.trim().is_empty() {
        return Err(Error::Invalid("A commit needs a message.".into()));
    }
    let (project, host) = project_of(d, id)?;
    let Some(guard) = begin(d, project.box_name.as_deref(), &project.path, COMMIT)? else {
        return Ok(Committed::Busy);
    };
    commit_in(d, &guard, &project, host, p).await
}

/// The same for somebody who has more to do there: nobody else gets in
/// between.
pub(crate) async fn commit_in(
    d: &Daemon,
    _: &Guard<'_>,
    project: &Project,
    host: Option<BoxHost>,
    p: CommitParams,
) -> Result<Committed> {
    // The version says whether spaces were left out when it was looked at.
    let mut now = pinned(d, p.review, Since::Base, false, &p.version).await?;
    if now.is_none() {
        now = pinned(d, p.review, Since::Base, true, &p.version).await?;
    }
    let Some(Pinned { review, old, new }) = now else {
        return Ok(Committed::Changed);
    };
    if review.files.is_empty() {
        return Err(Error::Invalid("There is nothing to commit.".into()));
    }
    let Some(edits) = picked(&review, &p.hunks, &p.files) else {
        return Ok(Committed::Changed);
    };
    let seen = !p.hooks.is_empty();
    let (place, runs) = snapshots::runs(d, project, host.as_ref()).await?;
    let wish = commit::Wish {
        old,
        new,
        edits,
        message: p.message,
        runs,
        seen: p.hooks,
    };
    let made = match &host {
        None => {
            let dir = PathBuf::from(&project.path);
            let shelf = snapshots::shelf(d);
            blocking(move || commit::make(&dir, &shelf, &wish))
                .await
                .map_err(bad)?
        }
        Some(h) => {
            // An argument that is empty gets lost on the way.
            let seen = format!("-{}", wish.seen);
            let args = ["commit", &project.path, &wish.old, &wish.new, &seen];
            let args = args.map(String::from).to_vec();
            let input = mellifer_keep::review::asked(&mellifer_keep::review::commit_text(&wish));
            let r = on_box(d, h, args, input, |r| {
                let rest = r.rest(1 << 20)?;
                Ok(match r.word(0) {
                    "commit" => {
                        let rest = String::from_utf8_lossy(&rest).into_owned();
                        let mut all = rest.split('\0');
                        let mut next = || all.next().unwrap_or_default();
                        let list = |t: &str| t.lines().map(String::from).collect();
                        Made::Commit {
                            id: r.word(1).into(),
                            runs: next().into(),
                            left: list(next()),
                            more: list(next()),
                            lost: list(next()),
                            untidy: next() == "true",
                        }
                    }
                    "changed" => Made::Changed,
                    "look" => {
                        let names = String::from_utf8_lossy(&rest).into_owned();
                        Made::Look(names.lines().map(String::from).collect(), r.word(1).into())
                    }
                    _ => return Err(io::Error::other("the box gave no sensible answer")),
                })
            });
            r.await.map_err(|t| match t {
                // Its lines are what the hook said.
                Trouble::Said(s) => bad(s),
                Trouble::Cut(e) => Error::Invalid(format!(
                    "{}. Look at the changes again: they may be committed or not.",
                    box_files::words(h, Trouble::Cut(e))
                )),
                t => Error::Invalid(box_files::words(h, t)),
            })?
        }
    };
    let shown = |all: Vec<String>| -> Vec<String> {
        let all = all.iter().take(500);
        all.map(|n| mellifer_core::remote::printable(n, 200))
            .collect()
    };
    match made {
        Made::Changed => Ok(Committed::Changed),
        Made::Look(names, print) => Ok(Committed::Hooks {
            names: shown(names),
            print: mellifer_core::remote::printable(&print, 64),
        }),
        Made::Commit {
            id,
            runs,
            left,
            more,
            lost,
            untidy,
        } => {
            if seen {
                d.db(|s| s.accept_runs(&place, &runs, commit::NEXT))?;
            }
            let mut note = String::new();
            if !lost.is_empty() {
                let lost = shown(lost);
                let some = lost.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
                let more = match lost.len().saturating_sub(5) {
                    0 => String::new(),
                    n => format!(" and {n} more"),
                };
                note = format!(
                    "A script of this project committed after you, without your changes in \
                     {some}{more}: the last commit doesn’t have them. They are still in the \
                     folder, so commit them again."
                );
            }
            if untidy {
                note = format!("{note} {UNTIDY}").trim().to_string();
            }
            if !note.is_empty()
                && let ReviewOf::Session(id) = p.review
            {
                tell(d, id, &note);
            }
            Ok(Committed::Done {
                commit: mellifer_core::remote::printable(&id, 64),
                left: shown(left),
                more: shown(more),
                note,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_protocol::review::DiffLine;

    fn hunk(id: &str, old_start: u32, new_start: u32, lines: &str) -> Hunk {
        let (mut old, mut new) = (old_start.max(1), new_start.max(1));
        let mut next = |c: char| {
            let kind = match c {
                '-' => LineKind::Removed,
                '+' => LineKind::Added,
                _ => LineKind::Same,
            };
            let l = DiffLine {
                kind,
                old: (kind != LineKind::Added).then_some(old),
                new: (kind != LineKind::Removed).then_some(new),
                ..DiffLine::default()
            };
            old += u32::from(l.old.is_some());
            new += u32::from(l.new.is_some());
            l
        };
        Hunk {
            id: id.into(),
            old_start,
            new_start,
            lines: lines.chars().map(&mut next).collect(),
            ..Hunk::default()
        }
    }

    fn run(old: (u32, u32), new: (u32, u32)) -> Run {
        Run { old, new }
    }

    #[test]
    fn hunks_are_groups_of_lines() {
        let h = hunk("a", 4, 5, " -+ --   ++ ");
        assert_eq!(
            runs(&h),
            [
                run((5, 1), (6, 1)),
                run((7, 2), (8, 0)),
                run((12, 0), (11, 2))
            ]
        );
        assert_eq!(runs(&hunk("a", 0, 1, "++")), [run((1, 0), (1, 2))]);
        assert_eq!(runs(&hunk("a", 1, 0, "--")), [run((1, 2), (1, 0))]);
    }

    #[test]
    fn what_is_picked_must_be_there() {
        let file = |path: &str, state, ids: &[&str]| ReviewFile {
            path: path.into(),
            state,
            hunks: ids.iter().map(|i| hunk(i, 1, 1, "-+")).collect(),
            ..ReviewFile::default()
        };
        let r = Review {
            files: vec![
                file("a", FileState::Changed, &["1", "2"]),
                file("b", FileState::New, &["3"]),
            ],
            ..Review::default()
        };
        let p = |h: &[&str], f: &[&str]| {
            let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
            picked(&r, &own(h), &own(f))
        };
        assert_eq!(p(&["9"], &[]), None);
        assert_eq!(p(&["1"], &["c"]), None);
        assert_eq!(p(&[], &[]), Some(vec![]));
        let two = p(&["2", "3", "3"], &[]).unwrap();
        assert_eq!(two.len(), 2);
        assert_eq!(two[0].runs.as_ref().unwrap().len(), 1);
        assert_eq!(two[1].runs, None, "a new file goes with its lines");
        assert_eq!(p(&["1"], &["a"]).unwrap()[0].runs, None);
    }

    #[test]
    fn folders_that_meet() {
        assert!(meet("/a/b", "/a/b/"));
        assert!(meet("/a", "/a/b") && meet("/a/b/c", "/a/b"));
        assert!(!meet("/a/b", "/a/bc") && !meet("/a/b", "/a/c"));
        assert_eq!(meet("C:\\A\\b", "c:/a/B"), cfg!(windows));
    }

    #[test]
    fn what_a_hook_says_can_be_shown() {
        assert_eq!(shown("a\x1b[31mb\nc\r\n1%\r2%\n", 100), "a[31mb\nc\n2%\n");
        assert_eq!(shown("abc\ndef", 4), "def\n");
    }
}
