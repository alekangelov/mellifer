//! Looking over what an agent changed: `review.look`, comments, what the user
//! has seen, and sending the comments to the agent.
//!
//! A review is git's diff between two trees (`mellifer_keep::look`), here or
//! on a box, read by `mellifer_core::review`. What belongs to the chat (which
//! step wrote a hunk, what its answer says, comments, what was seen) is laid
//! over it each time. So its version has two parts, `<diff>.<rest>`: only the
//! first says whether the files are as they were.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use mellifer_core::remote::printable;
use mellifer_core::review::{self as read, Chat, Wrote};
use mellifer_core::said::USER_MESSAGE;
use mellifer_core::{BoxHost, Id, Session};
use mellifer_keep::aside::{self, Aside};
use mellifer_keep::link::{Stop, Trouble};
use mellifer_keep::look::{self, Look, MAX_DIFF, MAX_TEXT, Sides};
use mellifer_protocol::review::{
    Claim, CommentParams, DiffLine, FileState, Flag, FlagKind, Found, Hunk, LineKind, Review,
    ReviewComment, ReviewFile, ReviewOf, ReviewParams, SeenParams, SendCommentsParams, Since, Why,
};
use mellifer_store::{Remark, Reviewed};
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use crate::{Daemon, Error, Result, box_files, chats, repair};

/// The longest wait for a change, in seconds.
const MAX_WAIT: u32 = 30;
/// How often what isn't in the files is looked at while waiting.
const PAUSE: Duration = Duration::from_millis(700);
/// Diffs kept, for when only a comment changed.
const KEEP: usize = 6;
/// The longest comment.
const MAX_COMMENT: usize = 20_000;

type Key = (ReviewOf, Since, bool);

/// A diff that was read, and the texts its comments needed.
struct Kept {
    old: String,
    new: String,
    version: String,
    committed: i64,
    files: Vec<read::File>,
    /// What isn't in the files, as sentences.
    missing: Option<String>,
    key: String,
    /// `None`: the file isn't there.
    texts: Mutex<HashMap<String, Option<String>>>,
}

/// The events of a chat, or of the runs of a goal, read so far.
#[derive(Default)]
struct Told {
    /// By run; a chat has one, under 0.
    parts: BTreeMap<Id, Chat>,
    /// When the first and the last message were sent.
    began: i64,
    asked: i64,
}

type MoveKey = (PathBuf, Option<String>, String, String);
type Moves = Option<Arc<Vec<read::File>>>;

#[derive(Default)]
pub(crate) struct Reviews {
    /// The one used last at the end.
    kept: Mutex<Vec<(Key, Arc<Kept>)>>,
    told: Mutex<Vec<(ReviewOf, Arc<Mutex<Told>>)>>,
    /// Which files other chats in the folder wrote.
    wrote: Mutex<HashMap<Id, Arc<Mutex<Wrote>>>>,
    /// What changed between the old sides of two reviews; `None` when that
    /// can't be known any more.
    moves: Mutex<Vec<(MoveKey, Moves)>>,
    /// Goes up with every comment and mark.
    changes: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

pub(crate) fn hash(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
        h.update([0]);
    }
    h.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn reviewed(of: ReviewOf) -> Reviewed {
    match of {
        ReviewOf::Session(id) => Reviewed { goal: false, id },
        ReviewOf::Goal(id) => Reviewed { goal: true, id },
    }
}

/// The part of [`Review::version`] that says how the files are.
fn of_files(version: &str) -> &str {
    version.split('.').next().unwrap_or_default()
}

// ---------------------------------------------------------- reading the diff

/// Where the files are, and what is compared.
#[derive(Clone)]
struct Place {
    dir: PathBuf,
    host: Option<BoxHost>,
    /// Trees; empty: the last commit, and the folder as it is.
    old: String,
    new: String,
    /// What the user has to know about it.
    note: Option<String>,
}

/// Why there is nothing to show.
enum Nothing {
    /// A sentence to show in its place.
    Note(String),
    Failed(Error),
}

impl From<Error> for Nothing {
    fn from(e: Error) -> Nothing {
        Nothing::Failed(e)
    }
}

fn place(d: &Daemon, of: ReviewOf, since: Since) -> std::result::Result<Place, Nothing> {
    let id = match of {
        ReviewOf::Session(id) => id,
        ReviewOf::Goal(id) => return goal_place(d, id, since),
    };
    let (session, project) = d.db(|s| {
        let x = s.session(id)?;
        let p = s.workplace(id)?;
        Ok((x, p))
    })?;
    if !session.kind.is_chat() {
        return Err(Error::Invalid("a terminal has no changes of its own".into()).into());
    }
    let host = match &project.box_name {
        Some(name) => {
            let host = d.db(|s| s.box_named(name))?;
            crate::boxes::checked(&host)?;
            Some(host)
        }
        None => None,
    };
    let (old, note) = match crate::snapshots::at(d, of, since) {
        Ok(tree) => (tree.unwrap_or_default(), None),
        Err(why) => (
            String::new(),
            Some(format!(
                "{why} So this is everything since the last commit."
            )),
        ),
    };
    Ok(Place {
        dir: project.path.into(),
        host,
        old,
        new: String::new(),
        note,
    })
}

/// A goal's branch in the project's own checkout, which its agents can't
/// change the settings of.
fn goal_place(d: &Daemon, id: Id, since: Since) -> std::result::Result<Place, Nothing> {
    let (goal, crew) = d.db(|s| {
        let g = s.goal(id)?;
        let c = s.crew(g.crew_id)?;
        Ok((g, c))
    })?;
    let branch = goal.branch.clone();
    let branch = branch.unwrap_or_else(|| mellifer_core::goal_branch(goal.id, &goal.text));
    let commit = |rev: &str| mellifer_worktree::commit_of(&crew.repo, rev).ok();
    let Some(tip) = commit(&format!("refs/heads/{branch}")) else {
        let text = match goal.status.is_open() {
            true => "The changes arrive here when the goal's tasks are put together.",
            false => "The branch of this goal isn't there any more.",
        };
        return Err(Nothing::Note(text.into()));
    };
    let common = |a: &str| {
        let r = mellifer_worktree::run_git(&crew.repo, &["merge-base", a, &tip]);
        r.ok().map(|b| b.trim().to_string())
    };
    // Where it began was noted when it was repaired. Otherwise it is where it
    // left the branch that is checked out.
    let noted = repair::load(d, id)?
        .map(|r| r.base)
        .filter(|b| !b.is_empty());
    let base = noted
        .filter(|b| common(b).as_ref() == Some(b))
        .or_else(|| common("HEAD"));
    let Some(base) = base else {
        return Err(Nothing::Note(
            "This branch has nothing in common with the project's.".into(),
        ));
    };
    if base == tip {
        return Err(Nothing::Note(
            "All of this goal's work is in the project's branch already.".into(),
        ));
    }
    let note = (since == Since::Answer)
        .then(|| "A goal has no messages in between, so this is all of it.".to_string());
    Ok(Place {
        dir: crew.repo,
        host: None,
        old: base,
        new: tip,
        note,
    })
}

/// Ends what is still waiting when nobody listens any more.
struct Ends(Arc<Stop>);

impl Drop for Ends {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// The diff, or `None` when it still is `known` after `wait`.
async fn fetch(
    d: &Daemon,
    p: &Place,
    space: bool,
    known: String,
    wait: Duration,
) -> std::result::Result<Option<Look>, Nothing> {
    let stop = Arc::new(Stop::default());
    let _ends = Ends(stop.clone());
    let Some(host) = &p.host else {
        let p = p.clone();
        let shelf = crate::snapshots::shelf(d);
        let job = tokio::task::spawn_blocking(move || {
            let sides = Sides {
                old: &p.old,
                new: &p.new,
                ignore_space: space,
            };
            look::look(&p.dir, &shelf, sides, &known, wait, &|| stop.asked())
        });
        return match job.await {
            Ok(r) => r.map_err(Nothing::Note),
            Err(e) => Err(Error::Invalid(e.to_string()).into()),
        };
    };
    let given = |t: &str| if t.is_empty() { "-" } else { t }.to_string();
    let args = vec![
        "look".into(),
        p.dir.to_string_lossy().into_owned(),
        given(&p.old),
        given(&p.new),
        if space { "space" } else { "-" }.into(),
        given(&known),
        wait.as_secs().to_string(),
    ];
    let r = box_files::ask_until(d, host, args, Vec::new(), stop, |r| {
        let mut diff = r.rest(MAX_DIFF as u64 + (4 << 20))?;
        Ok((r.word(0) != "same").then(|| Look {
            old: r.word(1).into(),
            new: r.word(2).into(),
            committed: r.word(3).parse().unwrap_or(0),
            whole: r.word(4) == "whole",
            key: r.word(5).into(),
            aside: aside::unpack(&diff[..split_at(r.word(6), diff.len())]),
            diff: diff.split_off(split_at(r.word(6), diff.len())),
        }))
    });
    r.await.map_err(|t| match t {
        Trouble::Said(why) => Nothing::Note(printable(&why, 300)),
        t => Error::Invalid(box_files::words(host, t)).into(),
    })
}

fn split_at(word: &str, all: usize) -> usize {
    word.parse().unwrap_or(0).min(all)
}

fn kept(d: &Daemon, key: Key) -> Option<Arc<Kept>> {
    let mut all = lock(&d.inner.reviews.kept);
    let i = all.iter().position(|(k, _)| *k == key)?;
    let k = all.remove(i);
    all.push(k);
    all.last().map(|(_, k)| k.clone())
}

/// Read a diff and keep it.
async fn keep(d: &Daemon, key: Key, l: Look) -> Result<Arc<Kept>> {
    let space = if key.2 { "space" } else { "" };
    let aside = String::from_utf8_lossy(&aside::pack(&l.aside)).into_owned();
    let version = hash(&[&l.old, &l.new, space, &aside]);
    let job = tokio::task::spawn_blocking(move || {
        let there = l.aside.iter().filter_map(|a| match a.kind {
            aside::Kind::Kept => Some((a.path.clone(), false)),
            aside::Kind::KeptChanged => Some((a.path.clone(), true)),
            _ => None,
        });
        let mut files = read::read_with(&l.diff, l.whole, &there.collect());
        let hidden = l.aside.iter().filter(|a| a.kind == aside::Kind::Hidden);
        let hidden: HashSet<&str> = hidden.map(|a| a.path.as_str()).collect();
        for f in &mut files {
            if hidden.contains(f.path.as_str()) {
                f.hidden = true;
                let text = "Git was told to ignore changes in this file. They are shown anyway.";
                f.note = Some(match f.note.take() {
                    Some(n) => format!("{n} {text}"),
                    None => text.into(),
                });
            }
            // Lines have numbers in one tree only.
            for h in &mut f.hunks {
                h.id = format!("{}.{}", h.id, l.old);
            }
        }
        Kept {
            files,
            missing: missing(&l.aside),
            old: l.old,
            new: l.new,
            version,
            key: l.key,
            committed: l.committed,
            texts: Mutex::default(),
        }
    });
    let k = Arc::new(job.await.map_err(|e| Error::Invalid(e.to_string()))?);
    let mut all = lock(&d.inner.reviews.kept);
    all.retain(|(k, _)| *k != key);
    all.push((key, k.clone()));
    if all.len() > KEEP {
        all.remove(0);
    }
    Ok(k)
}

/// Read the changes of a chat right after its answer, so they are there when
/// the user opens them.
pub(crate) fn ahead(d: &Daemon, id: Id) {
    let d = d.clone();
    tokio::spawn(async move {
        let of = ReviewOf::Session(id);
        // Whatever goes wrong is said when the user looks.
        if let Ok(at) = place(&d, of, Since::Base) {
            let _ = current(&d, (of, Since::Base, false), &at).await;
        }
    });
}

/// What the files don't show.
fn missing(all: &[Aside]) -> Option<String> {
    let names = |kind| {
        let all: Vec<_> = all.iter().filter(|a| a.kind == kind).collect();
        let mut names: Vec<String> = all
            .iter()
            .take(5)
            .map(|a| printable(&a.path, 200))
            .collect();
        if all.len() > 5 {
            names.push(format!("{} more", all.len() - 5));
        }
        (!names.is_empty()).then(|| names.join(", "))
    };
    let mut out = Vec::new();
    if let Some(n) = names(aside::Kind::Inside) {
        out.push(format!(
            "Not shown: changes in {n}. A repository of its own is in there."
        ));
    }
    if let Some(n) = names(aside::Kind::New) {
        out.push(format!(
            "Not shown: what is in {n}. It is a repository of its own that this one doesn't track."
        ));
    }
    if let Some(n) = names(aside::Kind::Cut) {
        out.push(format!(
            "An undo was cut off, and the folder was changed since, so it stays as it is. As they \
             were before the undo: {n}."
        ));
    }
    let moved = all.iter().filter(|a| a.kind == aside::Kind::Moved);
    out.extend(moved.take(5).map(|a| printable(&a.path, 1500)));
    (!out.is_empty()).then(|| out.join(" "))
}

/// The files as they are now.
async fn current(d: &Daemon, key: Key, p: &Place) -> std::result::Result<Arc<Kept>, Nothing> {
    let old = kept(d, key);
    let known = old.as_ref().map(|k| k.key.clone()).unwrap_or_default();
    match (fetch(d, p, key.2, known, Duration::ZERO).await?, old) {
        (Some(l), _) => Ok(keep(d, key, l).await?),
        (None, Some(k)) => Ok(k),
        (None, None) => Err(Error::Invalid("git said nothing".into()).into()),
    }
}

// ------------------------------------------------- what the chat has to say

/// The events of `of`, read up to now.
fn told(d: &Daemon, of: ReviewOf) -> Result<Arc<Mutex<Told>>> {
    let t = {
        let mut all = lock(&d.inner.reviews.told);
        let i = all.iter().position(|(o, _)| *o == of);
        let t = i.map(|i| all.remove(i).1).unwrap_or_default();
        all.push((of, t.clone()));
        if all.len() > KEEP {
            all.remove(0);
        }
        t
    };
    let mut now = lock(&t);
    let now = &mut *now;
    match of {
        ReviewOf::Session(id) => {
            let root = d.db(|s| Ok(s.workplace(id)?.path))?;
            let c = now.parts.entry(0).or_insert_with(|| Chat::new(&root));
            for e in d.db(|s| s.session_events(id, c.seq, u32::MAX))? {
                let v = serde_json::from_str(&e.json).unwrap_or_default();
                c.see(e.seq, &v);
                if v["type"] == USER_MESSAGE {
                    now.asked = e.at;
                }
                if now.began == 0 {
                    now.began = e.at;
                }
            }
        }
        ReviewOf::Goal(id) => {
            for r in d.db(|s| s.runs_for_goal(id))? {
                let Some(dir) = &r.worktree else { continue };
                let c = now.parts.entry(r.id).or_insert_with(|| {
                    let mut c = Chat::new(&dir.to_string_lossy());
                    c.task(&r.title);
                    c
                });
                for e in d.db(|s| s.events(r.id, c.seq, u32::MAX))? {
                    let v = serde_json::from_str(&e.json).unwrap_or_default();
                    c.see(e.seq, &v);
                }
            }
        }
    }
    Ok(t.clone())
}

fn working(d: &Daemon, id: Id) -> bool {
    lock(&d.inner.chats).contains_key(&id)
}

/// What a review shows besides the files.
#[derive(Default)]
struct Over {
    whys: HashMap<String, Why>,
    seen: HashSet<String>,
    comments: Vec<ReviewComment>,
    claims: Vec<Claim>,
    shared: bool,
    note: Option<String>,
}

impl Over {
    fn version(&self) -> String {
        let mut whys: Vec<_> = self.whys.iter().map(|(h, w)| (h, w.run, w.event)).collect();
        whys.sort_unstable();
        let mut seen: Vec<_> = self.seen.iter().collect();
        seen.sort_unstable();
        let rest = (
            whys,
            seen,
            &self.comments,
            &self.claims,
            self.shared,
            &self.note,
        );
        hash(&[&serde_json::to_string(&rest).unwrap_or_default()])
    }
}

fn why(t: &Told, path: &str, h: &read::Hunk) -> Option<Why> {
    let mut found = t
        .parts
        .iter()
        .filter_map(|(run, c)| Some((*run, c.why(path, h)?)));
    let (run, w) = found.next()?;
    // Two of a goal's agents wrote the same: nobody knows whose this is.
    found.next().is_none().then_some(Why {
        event: w.event,
        said: w.said,
        asked: w.asked,
        run: (run != 0).then_some(run),
    })
}

/// A path to compare with others on the same computer.
fn plain(path: &str) -> String {
    let p = path.replace('\\', "/");
    let p = p.trim_end_matches('/');
    // `C:/`: a drive's names are the same in capitals.
    match p.as_bytes().get(1) {
        Some(b':') => p.to_lowercase(),
        _ => p.to_string(),
    }
}

/// `file`, which may be relative to `root`.
fn joined(root: &str, file: &str) -> String {
    let file = plain(file);
    if file.starts_with(['/', '~']) || file.as_bytes().get(1) == Some(&b':') {
        return file;
    }
    plain(&format!("{root}/{file}"))
}

fn within(inner: &str, outer: &str) -> bool {
    let rest = inner.strip_prefix(outer);
    rest.is_some_and(|r| r.is_empty() || r.starts_with('/') || outer.is_empty())
}

/// Whether somebody else changed the same files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Others {
    No,
    /// One ran commands, and nobody knows what they changed.
    Maybe,
    Yes,
}

/// What the chat `id`, in the folder `root`, wrote so far.
fn wrote(d: &Daemon, id: Id, root: &str) -> Result<Arc<Mutex<Wrote>>> {
    let w = lock(&d.inner.reviews.wrote)
        .entry(id)
        .or_insert_with(|| Arc::new(Mutex::new(Wrote::new(root))))
        .clone();
    let mut now = lock(&w);
    loop {
        // Not all at once: a long chat would keep the others from the store.
        let events = d.db(|s| s.session_events(id, now.seq, 2000))?;
        for e in &events {
            let v = serde_json::from_str(&e.json).unwrap_or_default();
            now.see(e.seq, e.at, &v);
        }
        if events.len() < 2000 {
            break;
        }
    }
    drop(now);
    Ok(w)
}

/// Whether other chats worked on `files` since `from`: those in this folder,
/// in one around it or in one inside, also when they have ended since.
fn others(d: &Daemon, id: Id, files: &[read::File], from: i64) -> Result<Others> {
    let (root, others) = d.db(|s| {
        let mine = s.workplace(id)?;
        let near: HashMap<Id, String> = s
            .projects()?
            .into_iter()
            .filter(|p| p.box_name == mine.box_name)
            .map(|p| (p.id, p.path))
            .collect();
        let others: HashMap<Id, String> = s
            .sessions()?
            .into_iter()
            .filter(|x| x.id != id && x.kind.is_chat())
            .filter_map(|x| {
                let at = near.get(&x.project_id)?;
                let own = x.copy.filter(|c| c.is_ready()).map(|c| c.path);
                Some((x.id, own.unwrap_or_else(|| at.clone())))
            })
            .collect();
        Ok((plain(&mine.path), others))
    })?;
    if others.is_empty() || files.is_empty() {
        return Ok(Others::No);
    }
    let near = |other: &str| {
        let other = plain(other);
        within(&other, &root) || within(&root, &other)
    };
    if others.iter().any(|(o, at)| near(at) && working(d, *o)) {
        return Ok(Others::Yes);
    }
    let names = files.iter().flat_map(|f| [Some(&f.path), f.was.as_ref()]);
    let paths: HashSet<String> = names.flatten().map(|f| joined(&root, f)).collect();
    let ends = d.db(|s| s.all_chat_ends(from))?;
    let ended = ends.iter().any(|e| {
        others.get(&e.session_id).is_some_and(|at| {
            // Of a long answer not all files are noted.
            (near(at) && e.files.len() >= mellifer_core::ends::MAX_FILES)
                || e.files
                    .iter()
                    .any(|f| paths.contains(&joined(&plain(at), f)))
        })
    });
    if ended {
        return Ok(Others::Yes);
    }
    let mut found = Others::No;
    for (o, at) in others.iter().filter(|(_, at)| near(at)) {
        // Its last event says cheaply whether it did anything since.
        let last = d.db(|s| s.session_events(*o, s.last_session_seq(*o)? - 1, 1))?;
        if last.last().is_none_or(|e| e.at < from) {
            continue;
        }
        let w = wrote(d, *o, at)?;
        let w = lock(&w);
        if w.files(from)
            .any(|f| paths.contains(&joined(&plain(at), f)))
        {
            return Ok(Others::Yes);
        }
        if w.unsure(from) {
            found = Others::Maybe;
        }
    }
    Ok(found)
}

/// What changed from the tree `old` to the one `k` starts from.
async fn moves(d: &Daemon, p: &Place, k: &Kept, old: &str) -> Moves {
    let host = p.host.as_ref().map(|h| h.name.clone());
    let key = (p.dir.clone(), host, old.to_string(), k.old.clone());
    if let Some((_, m)) = lock(&d.inner.reviews.moves).iter().find(|(o, _)| *o == key) {
        return m.clone();
    }
    let between = Place {
        old: old.into(),
        new: k.old.clone(),
        note: None,
        ..p.clone()
    };
    let found = match fetch(d, &between, false, String::new(), Duration::ZERO).await {
        Ok(Some(l)) if l.whole => Some(Arc::new(read::parse(&l.diff, true))),
        // The tree is gone.
        Ok(_) | Err(Nothing::Note(_)) => None,
        Err(Nothing::Failed(_)) => return None,
    };
    let mut all = lock(&d.inner.reviews.moves);
    all.push((key, found.clone()));
    if all.len() > 4 * KEEP {
        all.remove(0);
    }
    found
}

/// Whether the lines that `h` was in are at one place only in the file `path`,
/// now and in the tree `before`. With two of them git's diff picks one, and
/// that may be the wrong one.
async fn only_there(
    d: &Daemon,
    p: &Place,
    k: &Kept,
    moves: &[read::File],
    before: &str,
    path: &str,
    h: &read::Hunk,
) -> bool {
    let old: Vec<&read::Line> = h.lines.iter().filter(|l| l.old.is_some()).collect();
    let Some(f) = moves.iter().find(|f| f.path == path) else {
        return true;
    };
    if old.is_empty() {
        return true;
    }
    if old.iter().any(|l| l.cut > 0) {
        return false;
    }
    let text: Vec<&str> = old.iter().map(|l| l.text.as_str()).collect();
    let text = text.join("\n");
    let was = f.was.as_deref().unwrap_or(path);
    for (tree, path) in [(k.old.as_str(), path), (before, was)] {
        match text_of(d, p, k, tree, path).await {
            Some(Some(t)) if places(numbered(&t), &text).len() == 1 => {}
            _ => return false,
        }
    }
    true
}

/// The hunks of `k` the user has seen. The id of one that was seen is of the
/// place where it was then. In another tree that place has another number, and
/// the same change elsewhere is another change: only when nothing but the
/// number changed it is the one that was seen.
async fn seen_in(d: &Daemon, of: ReviewOf, p: &Place, k: &Kept) -> Result<HashSet<String>> {
    let marks = d.db(|s| s.seen_hunks(reviewed(of)))?;
    let marks: HashSet<&str> = marks.iter().map(String::as_str).collect();
    // `<hash>@<line>.<tree>`
    let split = |id: &str| -> Option<(String, u32, String)> {
        let (hash, rest) = id.split_once('@')?;
        let (line, tree) = rest.split_once('.')?;
        Some((hash.into(), line.parse().ok()?, tree.into()))
    };
    let mut places: HashMap<String, Vec<(u32, String)>> = HashMap::new();
    for (hash, line, tree) in marks.iter().filter_map(|m| split(m)) {
        places.entry(hash).or_default().push((line, tree));
    }
    let (mut out, mut again) = (HashSet::new(), Vec::new());
    for f in &k.files {
        for h in &f.hunks {
            if marks.contains(h.id.as_str()) {
                out.insert(h.id.clone());
                continue;
            }
            let Some((hash, _, here)) = split(&h.id) else {
                continue;
            };
            let lines = h.lines.iter().filter(|l| l.old.is_some()).count() as u32;
            for (line, tree) in places.get(&hash).into_iter().flatten() {
                if *tree == here {
                    continue;
                }
                let Some(m) = moves(d, p, k, tree).await else {
                    continue;
                };
                let was = f.was.as_ref().unwrap_or(&f.path);
                if read::line_before(&m, was, h.old_start, lines) == Some(*line)
                    && only_there(d, p, k, &m, tree, was, h).await
                {
                    out.insert(h.id.clone());
                    again.push(h.id.clone());
                    break;
                }
            }
        }
    }
    // The other tree may be gone the next time.
    if !again.is_empty() {
        d.db(|s| s.see_hunks(reviewed(of), &again, true))?;
    }
    Ok(out)
}

/// Everything that is laid over the files.
async fn over(d: &Daemon, key: Key, p: &Place, k: &Kept) -> Result<Over> {
    let (of, since, _) = key;
    let comments = comments(d, of, p, k).await?;
    let seen = seen_in(d, of, p, k).await?;
    let t = told(d, of)?;
    let t = lock(&t);
    let hunks = k.files.iter().filter(|f| !f.generated);
    let hunks = hunks.flat_map(|f| f.hunks.iter().map(move |h| (f, h)));
    let whys = hunks
        .filter_map(|(f, h)| Some((h.id.clone(), why(&t, &f.path, h)?)))
        .collect();
    let mut o = Over {
        whys,
        seen,
        comments,
        note: match (&p.note, &k.missing) {
            (Some(a), Some(b)) => Some(format!("{a} {b}")),
            (a, b) => a.as_ref().or(b.as_ref()).cloned(),
        },
        ..Over::default()
    };
    if let ReviewOf::Session(id) = of {
        // While it answers, it hasn't said its last word.
        if !working(d, id)
            && let Some(c) = t.parts.get(&0)
        {
            o.claims = c.claims().into_iter().map(claim).collect();
        }
        let from = match since {
            Since::Base => k.committed,
            Since::Chat => t.began,
            Since::Answer => t.asked,
        };
        let all = others(d, id, &k.files, from)?;
        o.shared = all == Others::Yes;
        // Where this chat wrote everything itself, there is nothing to doubt.
        let own = |f: &read::File| match f.hunks.is_empty() || f.generated {
            true => t.parts.values().any(|c| c.touched(&f.path)),
            false => f.hunks.iter().all(|h| o.whys.contains_key(&h.id)),
        };
        if all == Others::Maybe && !k.files.iter().all(own) {
            let may = "This may be shared: another chat ran commands in this folder too, and \
                       nobody knows which files they changed.";
            o.note = Some(match o.note {
                Some(n) => format!("{n} {may}"),
                None => may.into(),
            });
        }
    }
    let part = k.files.iter().filter(|f| f.left_out > 0).count();
    if part > 0 {
        let files = if part == 1 {
            "1 file".into()
        } else {
            format!("{part} files")
        };
        let more = format!("There is too much to show all of it: {files} are not complete here.");
        o.note = Some(match o.note {
            Some(n) => format!("{n} {more}"),
            None => more.replace("1 file are", "1 file is"),
        });
    }
    Ok(o)
}

fn review(k: &Kept, o: Over) -> Review {
    let version = format!("{}.{}", k.version, o.version());
    let mut files: Vec<ReviewFile> = k.files.iter().map(file).collect();
    let mut whys = o.whys;
    for h in files.iter_mut().flat_map(|f| &mut f.hunks) {
        h.seen = o.seen.contains(&h.id);
        h.why = whys.remove(&h.id);
    }
    Review {
        version,
        same: false,
        files,
        comments: o.comments,
        claims: o.claims,
        shared: o.shared,
        note: o.note,
    }
}

/// What can change besides the files, cheap to ask for.
fn pulse(d: &Daemon, of: ReviewOf) -> Result<(u64, i64, bool)> {
    let changes = d.inner.reviews.changes.load(Ordering::SeqCst);
    let (n, on) = match of {
        ReviewOf::Session(id) => (d.db(|s| s.last_session_seq(id))?, working(d, id)),
        ReviewOf::Goal(id) => (d.db(|s| s.goal(id))?.updated_at, false),
    };
    Ok((changes, n, on))
}

fn same(version: &str) -> Review {
    Review {
        version: version.into(),
        same: true,
        ..Review::default()
    }
}

/// What changed. With `seen` and `wait` it answers when there is something
/// else to show.
pub async fn look(d: &Daemon, p: ReviewParams) -> Result<Review> {
    let until = Instant::now() + Duration::from_secs(p.wait.min(MAX_WAIT).into());
    let key = (p.of, p.since, p.ignore_space);
    let seen = p.seen.as_deref().unwrap_or_default();
    // What was shown last is still at hand: only wait for the next.
    let mut have = kept(d, key).filter(|k| p.wait > 0 && k.version == of_files(seen));
    loop {
        let before = pulse(d, p.of)?;
        let now = async {
            let at = place(d, p.of, p.since)?;
            let k = match have.take().filter(|k| at.old.is_empty() || k.old_is(&at)) {
                Some(k) => k,
                None => current(d, key, &at).await?,
            };
            Ok::<_, Nothing>((at, k))
        };
        let wait = match now.await {
            Err(Nothing::Failed(e)) => return Err(e),
            Err(Nothing::Note(note)) => {
                let version = format!("0.{}", hash(&[&note]));
                if version != seen {
                    return Ok(Review {
                        version,
                        note: Some(note),
                        ..Review::default()
                    });
                }
                None
            }
            Ok((at, k)) => {
                let o = over(d, key, &at, &k).await?;
                if format!("{}.{}", k.version, o.version()) != seen {
                    return Ok(review(&k, o));
                }
                Some((at, k))
            }
        };
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(same(seen));
        }
        let other = async {
            loop {
                tokio::time::sleep(PAUSE).await;
                if pulse(d, p.of)? != before {
                    return Ok::<_, Error>(());
                }
            }
        };
        match wait {
            // A box and a folder can be waited for; a branch is asked again.
            Some((at, k)) if at.new.is_empty() => {
                let files = fetch(d, &at, p.ignore_space, k.key.clone(), left);
                tokio::select! {
                    r = files => match r {
                        Ok(Some(l)) => have = Some(keep(d, key, l).await?),
                        Ok(None) => return Ok(same(seen)),
                        // The next round says why.
                        Err(_) => {}
                    },
                    r = other => {
                        r?;
                        have = Some(k);
                    }
                }
            }
            _ => {
                let nap = Duration::from_secs(3).min(left);
                tokio::select! {
                    r = other => r?,
                    () = tokio::time::sleep(nap) => {}
                }
            }
        }
    }
}

impl Kept {
    /// It is compared with what `p` says.
    fn old_is(&self, p: &Place) -> bool {
        self.old == p.old && p.new.is_empty()
    }
}

/// A review with the trees it is between.
pub(crate) struct Pinned {
    pub review: Review,
    pub old: String,
    pub new: String,
}

/// The review the user was looking at, if the files are still the same.
pub(crate) async fn pinned(
    d: &Daemon,
    of: ReviewOf,
    since: Since,
    ignore_space: bool,
    version: &str,
) -> Result<Option<Pinned>> {
    let key = (of, since, ignore_space);
    let now = async {
        let at = place(d, of, since)?;
        let k = current(d, key, &at).await?;
        Ok::<_, Nothing>((at, k))
    };
    let (at, k) = match now.await {
        Ok(x) => x,
        Err(Nothing::Failed(e)) => return Err(e),
        Err(Nothing::Note(why)) => return Err(Error::Invalid(why)),
    };
    if k.version != of_files(version) {
        return Ok(None);
    }
    let o = over(d, key, &at, &k).await?;
    Ok(Some(Pinned {
        review: review(&k, o),
        old: k.old.clone(),
        new: k.new.clone(),
    }))
}

// ----------------------------------------------------------- as it is shown

fn file(f: &read::File) -> ReviewFile {
    ReviewFile {
        path: f.path.clone(),
        was: f.was.clone(),
        state: match f.state {
            read::State::Changed => FileState::Changed,
            read::State::New => FileState::New,
            read::State::Deleted => FileState::Deleted,
            read::State::Moved => FileState::Moved,
        },
        added: f.added,
        removed: f.removed,
        binary: f.binary,
        generated: f.generated,
        flags: f.flags.iter().map(flag).collect(),
        hunks: f.hunks.iter().map(hunk).collect(),
        left_out: f.left_out,
        untracked: f.untracked,
        hidden: f.hidden,
        note: f.note.clone(),
    }
}

fn hunk(h: &read::Hunk) -> Hunk {
    let line = |l: &read::Line| DiffLine {
        kind: match l.kind {
            read::Kind::Same => LineKind::Same,
            read::Kind::Added => LineKind::Added,
            read::Kind::Removed => LineKind::Removed,
        },
        old: l.old,
        new: l.new,
        text: l.text.clone(),
        changed: l.changed.clone(),
        moved: l.moved,
        cr: l.cr,
        no_end: l.no_end,
        cut: l.cut,
    };
    Hunk {
        id: h.id.clone(),
        old_start: h.old_start,
        new_start: h.new_start,
        within: h.within.clone(),
        lines: h.lines.iter().map(line).collect(),
        flags: h.flags.iter().map(flag).collect(),
        seen: false,
        why: None,
    }
}

fn flag(f: &read::Flag) -> Flag {
    use read::FlagKind as K;
    Flag {
        kind: match f.kind {
            K::Secret => FlagKind::Secret,
            K::TestRemoved => FlagKind::TestRemoved,
            K::TestSkipped => FlagKind::TestSkipped,
            K::TestWeaker => FlagKind::TestWeaker,
            K::CheckOff => FlagKind::CheckOff,
            K::ErrorHidden => FlagKind::ErrorHidden,
            K::Pipeline => FlagKind::Pipeline,
            K::Database => FlagKind::Database,
            K::Dependency => FlagKind::Dependency,
            K::Unfinished => FlagKind::Unfinished,
        },
        text: f.text.clone(),
        line: f.line,
    }
}

fn claim(c: read::Claim) -> Claim {
    Claim {
        said: c.said,
        found: match c.found {
            read::Found::Shown => Found::Shown,
            read::Found::Outdated => Found::Outdated,
            read::Found::Failed => Found::Failed,
            read::Found::NotShown => Found::NotShown,
        },
        text: c.text,
        event: c.event,
    }
}

fn comment_of(r: Remark) -> ReviewComment {
    ReviewComment {
        id: r.id,
        path: r.path,
        line: r.line,
        removed: r.removed,
        quote: r.quote,
        text: r.text,
        by_agent: r.by_agent,
        sent: r.sent,
        done: r.done,
    }
}

// ---------------------------------------------------------------- comments

/// Where lines with the words of `quote` are. `lines`: their numbers and
/// words, in order.
fn places<'a>(lines: impl Iterator<Item = (u32, &'a str)>, quote: &str) -> Vec<u32> {
    let lines: Vec<(u32, &str)> = lines.collect();
    let want: Vec<&str> = quote.split('\n').collect();
    lines
        .windows(want.len())
        .filter(|w| {
            let on = w.windows(2).all(|p| p[1].0 == p[0].0 + 1);
            on && w.iter().zip(&want).all(|((_, have), q)| have == q)
        })
        .map(|w| w[0].0)
        .collect()
}

/// Which of `found` a comment that was on `line` is on now.
fn nearest(found: &[u32], line: Option<u32>, quote: &str) -> Option<u32> {
    let Some(line) = line else {
        return found.first().copied().filter(|_| found.len() == 1);
    };
    if found.contains(&line) || found.len() == 1 {
        return found.iter().copied().min_by_key(|n| n.abs_diff(line));
    }
    // `}` is everywhere: any of them would be a guess.
    let enough = quote.chars().filter(|c| c.is_alphanumeric()).count() >= 4;
    let near = found.iter().copied().min_by_key(|n| n.abs_diff(line));
    near.filter(|_| enough)
}

/// The comments, each on its line as it is now.
async fn comments(d: &Daemon, of: ReviewOf, p: &Place, k: &Kept) -> Result<Vec<ReviewComment>> {
    let all = d.db(|s| s.remarks(reviewed(of)))?;
    let mut out = Vec::with_capacity(all.len());
    for r in all {
        // One about the whole file has no line to follow.
        if r.line.is_none() && r.quote.is_empty() {
            out.push(comment_of(r));
            continue;
        }
        let file = k.files.iter().find(|f| match r.removed {
            true => f.was.as_ref().unwrap_or(&f.path) == &r.path || f.path == r.path,
            false => f.path == r.path || f.was.as_ref() == Some(&r.path),
        });
        let path = file.map_or(&r.path, |f| &f.path).clone();
        let side = |l: &read::Line| match r.removed {
            true => l.old.filter(|_| l.kind == read::Kind::Removed),
            false => l.new,
        };
        let lines = file.into_iter().flat_map(|f| &f.hunks);
        let lines = lines.flat_map(|h| &h.lines);
        let shown = lines.filter_map(|l| Some((side(l)?, l.text.as_str())));
        let mut line = nearest(&places(shown, &r.quote), r.line, &r.quote);
        if line.is_none() && !r.removed {
            line = match text_of(d, p, k, &k.new, &path).await {
                // Nobody knows. It stays where it was.
                None => r.line,
                Some(None) => None,
                Some(Some(t)) => nearest(&places(numbered(&t), &r.quote), r.line, &r.quote),
            };
        }
        if let Some(n) = line
            && !r.removed
            && (r.line != Some(n) || r.path != path)
        {
            d.db(|s| s.move_remark(r.id, &path, n))?;
        }
        let mut c = comment_of(r);
        (c.line, c.path) = (line, path);
        out.push(c);
    }
    Ok(out)
}

fn numbered(text: &str) -> impl Iterator<Item = (u32, &str)> {
    let lines = text.lines().map(|l| l.strip_suffix('\r').unwrap_or(l));
    (1..).zip(lines)
}

/// A whole file as it is in `tree`. `None`: it couldn't be read;
/// `Some(None)`: it isn't there.
async fn text_of(
    d: &Daemon,
    p: &Place,
    k: &Kept,
    tree: &str,
    path: &str,
) -> Option<Option<String>> {
    let key = format!("{tree}:{path}");
    if let Some(t) = lock(&k.texts).get(&key) {
        return Some(t.clone());
    }
    let text = read_text(d, p, tree, path).await?;
    lock(&k.texts).insert(key, text.clone());
    Some(text)
}

/// Whole files of the trees of a review, one after the other.
pub(crate) struct Texts {
    d: Daemon,
    p: Place,
}

impl Texts {
    pub(crate) fn of(d: &Daemon, of: ReviewOf, since: Since) -> Option<Texts> {
        let p = place(d, of, since).ok()?;
        Some(Texts { d: d.clone(), p })
    }

    /// Like [`text_of`].
    pub(crate) async fn read(&self, tree: &str, path: &str) -> Option<Option<String>> {
        read_text(&self.d, &self.p, tree, path).await
    }
}

async fn read_text(d: &Daemon, p: &Place, tree: &str, path: &str) -> Option<Option<String>> {
    let raw = read_raw(d, p, tree, path).await?;
    Some(raw.map(|b| String::from_utf8_lossy(&b).into_owned()))
}

async fn read_raw(d: &Daemon, p: &Place, tree: &str, path: &str) -> Option<Option<Vec<u8>>> {
    let (dir, new, name) = (p.dir.clone(), tree.to_string(), path.to_string());
    let shelf = crate::snapshots::shelf(d);
    Some(match &p.host {
        None => tokio::task::spawn_blocking(move || look::text(&dir, &shelf, &new, &name))
            .await
            .ok()?
            .ok()?,
        Some(host) => {
            let dir = dir.to_string_lossy().into_owned();
            let args = vec!["show".into(), dir, new, name];
            let r = box_files::ask_until(d, host, args, Vec::new(), Arc::default(), |r| {
                let b = r.rest(MAX_TEXT as u64)?;
                Ok((r.word(0) == "text").then_some(b))
            });
            r.await.ok()?
        }
    })
}

fn changed(d: &Daemon) {
    d.inner.reviews.changes.fetch_add(1, Ordering::SeqCst);
}

fn remark(c: ReviewComment) -> Result<Remark> {
    let bad = |why: &str| Err(Error::Invalid(why.into()));
    if c.text.trim().is_empty() {
        return bad("the comment is empty");
    }
    if c.path.is_empty() {
        return bad("a comment needs a file");
    }
    if c.text.len() > MAX_COMMENT || c.quote.len() > 4 * MAX_COMMENT {
        return bad("the comment is too long");
    }
    Ok(Remark {
        id: c.id,
        path: c.path,
        line: c.line,
        removed: c.removed,
        quote: c.quote.replace('\r', ""),
        text: c.text.trim().into(),
        by_agent: c.by_agent,
        sent: c.sent,
        done: c.done,
    })
}

pub fn comment(d: &Daemon, p: CommentParams) -> Result<ReviewComment> {
    let of = reviewed(p.review);
    let r = match p.remove {
        true => d.db(|s| s.remove_remark(of, p.comment.id))?,
        false => {
            let r = remark(p.comment)?;
            d.db(|s| s.save_remark(of, &r))?
        }
    };
    changed(d);
    Ok(comment_of(r))
}

/// Remarks of another agent.
pub(crate) fn add_comments(d: &Daemon, of: ReviewOf, all: Vec<ReviewComment>) -> Result<()> {
    let all: Vec<Remark> = all.into_iter().map(remark).collect::<Result<_>>()?;
    d.db(|s| {
        for r in &all {
            s.save_remark(reviewed(of), r)?;
        }
        Ok(())
    })?;
    changed(d);
    Ok(())
}

pub fn seen(d: &Daemon, p: SeenParams) -> Result<bool> {
    d.db(|s| s.see_hunks(reviewed(p.review), &p.hunks, p.seen))?;
    changed(d);
    Ok(true)
}

/// Comments as one message.
fn message(comments: &[ReviewComment]) -> String {
    let mut out = String::from(match comments.len() {
        1 => "I looked at your changes and have a comment:\n",
        _ => "I looked at your changes and have these comments. Please go through all of them:\n",
    });
    for (i, c) in comments.iter().enumerate() {
        let path = printable(&c.path, 1000);
        let more = c.quote.split('\n').count() as u32 - 1;
        let at = match (c.line, c.removed) {
            (None, _) if c.quote.is_empty() => String::new(),
            (None, _) => ", on a line that has changed or gone since".into(),
            (Some(n), removed) => {
                let lines = match more {
                    0 => format!("line {n}"),
                    m => format!("lines {n}-{}", n + m),
                };
                match removed {
                    true => format!(", {lines} before your change, which you removed"),
                    false => format!(", {lines}"),
                }
            }
        };
        let who = if c.by_agent {
            " (from another agent)"
        } else {
            ""
        };
        out += &format!("\n{}. `{path}`{at}{who}:\n", i + 1);
        if !c.quote.is_empty() {
            // One backtick more than any in the quote.
            let runs = c.quote.split(|ch| ch != '`').map(str::len).max();
            let fence = "`".repeat(runs.unwrap_or(0).max(2) + 1);
            out += &format!("{fence}\n{}\n{fence}\n", c.quote);
        }
        out += &format!("{}\n", c.text);
    }
    out
}

/// Send comments to the chat's agent as one message.
pub async fn send(d: &Daemon, p: SendCommentsParams) -> Result<Session> {
    let ReviewOf::Session(id) = p.review else {
        return Err(Error::Invalid(
            "The agents of a goal each had one task and are done with it, so nobody is there to \
             read this. Your comments stay here. To have it changed, open a chat in the project \
             and tell it what to do on the goal's branch."
                .into(),
        ));
    };
    let key = (p.review, Since::Base, false);
    // Where the lines are now, if that can be found out.
    let now = async {
        let at = place(d, p.review, Since::Base)?;
        let k = current(d, key, &at).await?;
        Ok::<_, Nothing>(comments(d, p.review, &at, &k).await?)
    };
    let all = match now.await {
        Ok(all) => all,
        Err(_) => {
            let all = d.db(|s| s.remarks(reviewed(p.review)))?;
            all.into_iter().map(comment_of).collect()
        }
    };
    let mut mine: Vec<ReviewComment> = all
        .into_iter()
        .filter(|c| match p.ids.is_empty() {
            true => !c.sent && !c.done,
            false => p.ids.contains(&c.id),
        })
        .collect();
    // Two clicks send one message.
    if p.ids.is_empty() {
        d.db(|s| {
            let mut left = Vec::new();
            for c in mine.drain(..) {
                if s.send_remark(c.id, true)? {
                    left.push(c);
                }
            }
            mine = left;
            Ok(())
        })?;
    }
    if mine.is_empty() {
        return Err(Error::Invalid("there are no comments to send".into()));
    }
    mine.sort_by(|a, b| (&a.path, a.line, a.id).cmp(&(&b.path, b.line, b.id)));
    let sent = chats::send(d, id, message(&mine).as_str(), false);
    let ok = sent.is_ok();
    d.db(|s| {
        for c in &mine {
            s.send_remark(c.id, ok)?;
        }
        Ok(())
    })?;
    changed(d);
    sent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_comment_finds_its_line() {
        let at = |text: &str, quote: &str| places((1..).zip(text.lines()), quote);
        let text = "a();\n}\nlet total = 1;\n}\nlet total = 1;\nb();";
        assert_eq!(at(text, "let total = 1;"), [3, 5]);
        assert_eq!(at(text, "}\nlet total = 1;"), [2, 4]);
        assert_eq!(nearest(&[3, 5], Some(6), "let total = 1;"), Some(5));
        assert_eq!(nearest(&[3, 5], Some(3), "let total = 1;"), Some(3));
        assert_eq!(nearest(&[2, 4], Some(4), "}"), Some(4));
        assert_eq!(nearest(&[2, 4], Some(9), "}"), None);
        assert_eq!(nearest(&[2], Some(9), "}"), Some(2));
        assert_eq!(nearest(&[], Some(9), "x"), None);
        // Lines that are not next to each other in the file.
        let hunks = [(3, "x"), (90, "y")].into_iter();
        assert_eq!(places(hunks, "x\ny"), [0; 0]);
    }

    #[test]
    fn comments_are_one_clear_message() {
        let c = ReviewComment {
            path: "src/a.rs".into(),
            line: Some(4),
            quote: "let a = `x`;\nb();".into(),
            text: "Why twice?".into(),
            ..ReviewComment::default()
        };
        let m = message(std::slice::from_ref(&c));
        assert_eq!(
            m,
            "I looked at your changes and have a comment:\n\n1. `src/a.rs`, lines 4-5:\n\
             ```\nlet a = `x`;\nb();\n```\nWhy twice?\n"
        );
        let gone = ReviewComment {
            line: None,
            quote: "```".into(),
            ..c.clone()
        };
        let removed = ReviewComment {
            removed: true,
            by_agent: true,
            quote: "x".into(),
            ..c
        };
        let m = message(&[gone, removed]);
        assert!(
            m.contains("1. `src/a.rs`, on a line that has changed or gone since:\n````\n"),
            "{m}"
        );
        assert!(
            m.contains(
                "2. `src/a.rs`, line 4 before your change, which you removed (from another agent):"
            ),
            "{m}"
        );
    }
}
