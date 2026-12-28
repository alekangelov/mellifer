//! How a chat's folder was before its messages: a git tree is noted right
//! before each one goes to the agent (see [`mellifer_keep::snap`]).
//!
//! A message never waits long for it, and never fails because of it. Where
//! there is none, the review says why.
//!
//! Each also notes what would run at a commit, for the repository: a script
//! that an agent planted while it worked in one folder of it must not count
//! as an old one when another folder is opened.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mellifer_core::{BoxHost, Id, Project};
use mellifer_keep::shelf::Shelf;
use mellifer_keep::snap::{self, TOO_LONG, Whose};
use mellifer_protocol::USER_MESSAGE;
use mellifer_protocol::review::{ReviewOf, Since};
use mellifer_store::Trees;

use crate::{Daemon, Error, Result, acts, chats};

/// How long a message waits for it here, and on a box, connecting included.
/// Without one it goes out all the same.
const WAIT: Duration = Duration::from_secs(2);
const BOX_WAIT: Duration = Duration::from_secs(4);
/// What took too long twice in a row isn't tried for a while.
const REST: Duration = Duration::from_secs(300);
/// Where the last one was done this soon, a ready agent gets its message
/// meanwhile: it says and does nothing before its model answers, which takes
/// longer.
const QUICK: Duration = Duration::from_millis(350);

const UNKNOWN_TREE: &str = "Nobody noted how the folder was then.";

/// Folders in which it took too long: how often in a row, and when last.
#[derive(Default)]
pub(crate) struct Waits {
    limit: Mutex<Option<Duration>>,
    slow: Mutex<HashMap<String, (u32, Instant)>>,
    /// How long the last one took.
    took: Mutex<HashMap<String, Duration>>,
    /// For tests: whatever it took.
    meanwhile: AtomicBool,
}

const RUNS: u8 = 0;
const TAKEN: u8 = 1;
const LATE: u8 = 2;

/// A snapshot that is taken while the message is on its way.
pub(crate) struct Ahead {
    state: Arc<AtomicU8>,
    job: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Ahead {
    /// The agent may change something from now on: what isn't taken yet would
    /// have that in it, and counts as none.
    pub(crate) fn over(&self) {
        let _ = (self.state).compare_exchange(RUNS, LATE, Ordering::SeqCst, Ordering::SeqCst);
    }

    /// Until it is noted, one way or the other.
    pub(crate) async fn done(&self) {
        if let Some(job) = self.job.lock().await.take() {
            let _ = job.await;
        }
    }
}

impl Waits {
    /// Tests must not depend on how busy the machine is.
    pub(crate) fn set(&self, limit: Duration) {
        *self.limit.lock().unwrap_or_else(|e| e.into_inner()) = Some(limit);
    }

    fn limit(&self, on_box: bool) -> Duration {
        let set = *self.limit.lock().unwrap_or_else(|e| e.into_inner());
        set.unwrap_or(if on_box { BOX_WAIT } else { WAIT })
    }

    pub(crate) fn set_meanwhile(&self) {
        self.meanwhile.store(true, Ordering::Relaxed);
    }

    /// Tests set a limit, and their agents answer at once.
    fn is_quick(&self, place: &str) -> bool {
        let set = self.limit.lock().unwrap_or_else(|e| e.into_inner());
        let took = self.took.lock().unwrap_or_else(|e| e.into_inner());
        let quick = took.get(place).is_some_and(|t| *t <= QUICK);
        self.meanwhile.load(Ordering::Relaxed) || (set.is_none() && quick)
    }

    fn rests(&self, place: &str) -> bool {
        let slow = self.slow.lock().unwrap_or_else(|e| e.into_inner());
        slow.get(place)
            .is_some_and(|(n, at)| *n >= 2 && at.elapsed() < REST)
    }

    fn was(&self, place: &str, late: bool) {
        let mut slow = self.slow.lock().unwrap_or_else(|e| e.into_inner());
        if late {
            let n = slow.get(place).map_or(0, |s| s.0);
            slow.insert(place.into(), (n + 1, Instant::now()));
        } else {
            slow.remove(place);
        }
    }
}

/// How the folder was, as a tree. `None`: the review is since the last
/// commit. An error is a sentence for the user that says why nobody knows.
pub(crate) fn at(d: &Daemon, of: ReviewOf, since: Since) -> Result<Option<String>> {
    let id = match (of, since) {
        (_, Since::Base) | (ReviewOf::Goal(_), _) => return Ok(None),
        (ReviewOf::Session(id), _) => id,
    };
    let (session, trees) = d.db(|s| Ok((s.session(id)?, s.trees(id)?)))?;
    let no = |why: &str| Err(Error::Invalid(why.into()));
    let trees = match trees {
        Some(t) if t.project_id == session.project_id => t,
        Some(_) => return no("The chat was moved here since."),
        None => return no("Nobody noted how the folder was then."),
    };
    let (tree, why) = match since {
        Since::Answer => (trees.last, trees.why),
        _ => (trees.first, None),
    };
    match tree {
        Some(t) => Ok(Some(t)),
        None => no(&why.unwrap_or_else(|| "Nobody noted how the folder was then.".into())),
    }
}

/// Equal to nothing that a commit can run: the user is asked.
const UNKNOWN: &str = "?";

/// Where snapshots are here. Those of a box are there.
pub(crate) fn shelf(d: &Daemon) -> PathBuf {
    d.inner.cfg.home.join("snapshots")
}

/// The repository `project` is in.
async fn whose(d: &Daemon, project: &Project, host: Option<&BoxHost>) -> Result<Whose> {
    let path = project.path.clone();
    let r = match host {
        None => acts::blocking(move || snap::whose(&PathBuf::from(path))).await,
        Some(h) => {
            let r = acts::on_box(d, h, vec!["whose".into(), path], Vec::new(), |r| {
                let rest = r.rest(1 << 16)?;
                let rest = String::from_utf8_lossy(&rest).into_owned();
                let (repo, top) = rest.split_once('\0').unwrap_or_default();
                Ok(Whose {
                    repo: repo.into(),
                    top: top.into(),
                })
            });
            r.await.map_err(|t| crate::box_files::words(h, t))
        }
    };
    r.map_err(|e| Error::Invalid(mellifer_core::remote::printable(&e, 400)))
}

/// Where a commit's scripts are noted for.
fn place(project: &Project, repo: &str) -> String {
    let on = project.box_name.as_deref().unwrap_or_default();
    format!("{on}\n{repo}")
}

/// What was noted of the scripts that a commit in `project` runs, and where.
pub(crate) async fn runs(
    d: &Daemon,
    project: &Project,
    host: Option<&BoxHost>,
) -> Result<(String, Option<String>)> {
    let at = place(project, &whose(d, project, host).await?.repo);
    let runs = d.db(|s| s.runs_before(&at))?;
    Ok((at, runs))
}

/// The start of the notes that say which repository a folder was in.
fn tops(project: &Project) -> String {
    let on = project.box_name.as_deref().unwrap_or_default();
    format!("top\n{on}\n")
}

/// Note what runs at a commit before the agent begins. In a repository that
/// is new to Mellifer that is what was there first, unless an agent has worked
/// around it: then the user is asked.
fn note_runs(d: &Daemon, project: &Project, w: &Whose, runs: &str) -> Result<()> {
    let start = tops(project);
    let key = format!("{start}{}", w.top);
    d.db(|s| {
        let trusted = match s.runs_before(&key)? {
            Some(repo) => repo == w.repo,
            None => !s
                .runs_places(&start)?
                .iter()
                .any(|t| acts::meet(t, &w.top) || acts::meet(t, &project.path)),
        };
        s.note_runs(&key, &w.repo)?;
        s.note_runs(
            &place(project, &w.repo),
            if trusted { runs } else { UNKNOWN },
        )
    })
}

/// Let go of what chat `id` kept of the folder of `project`, here or there.
/// One that only `moved` away may come back.
pub(crate) fn forget(d: &Daemon, id: Id, project: Project, moved: bool) {
    let d = d.clone();
    tokio::spawn(async move {
        // A box may be away. Later is better than never, and the next message
        // to it clears up too.
        for wait in [0, 60, 600, 3600] {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            match let_go(&d, id, &project, moved).await {
                Ok(()) => return,
                Err(e) => eprintln!("melliferd: chat {id}: its snapshots are still there: {e}"),
            }
        }
    });
}

async fn let_go(d: &Daemon, id: Id, project: &Project, moved: bool) -> Result<()> {
    let (mine, alone, host) = d.db(|s| {
        let here = |p: &Project| p.path == project.path && p.box_name == project.box_name;
        let projects: Vec<Id> = s
            .projects()?
            .iter()
            .filter(|p| here(p))
            .map(|p| p.id)
            .collect();
        let left = s.sessions()?;
        let alone = !moved
            && !left
                .iter()
                .any(|x| projects.contains(&x.project_id) && x.kind.is_chat());
        // A box that was removed is nobody's any more.
        let host = project.box_name.as_ref().map(|n| s.box_named(n).ok());
        Ok((s.review_home()?, alone, host))
    })?;
    let (chat, path) = (format!("s{id}"), project.path.clone());
    match host {
        Some(None) => Ok(()),
        None => {
            let shelf = Shelf::new(&shelf(d));
            let r = acts::blocking(move || {
                shelf.forget(&mine, &chat)?;
                if alone {
                    shelf.forget_folder(&PathBuf::from(path));
                }
                Ok(())
            });
            r.await.map_err(Error::Invalid)
        }
        Some(Some(h)) => {
            let path = if alone { path } else { "-".into() };
            let args = vec!["forget".into(), mine, chat, path];
            let r = acts::on_box(d, &h, args, Vec::new(), |r| r.rest(0).map(|_| ()));
            r.await
                .map_err(|t| Error::Invalid(crate::box_files::words(&h, t)))
        }
    }
}

/// When the service starts: what chats that are gone left here goes, and what
/// a version that was never released put into the user's repositories.
pub(crate) fn tidy(d: &Daemon) {
    let known = d.db(|s| Ok((s.review_home()?, s.chats_with_trees(None)?, s.projects()?)));
    let Ok((mine, live, projects)) = known else {
        return;
    };
    let live: Vec<String> = live.iter().map(|n| format!("s{n}")).collect();
    if let Err(e) = Shelf::new(&shelf(d)).tidy(&mine, |c| live.iter().any(|l| l == c)) {
        eprintln!("melliferd: old snapshots: {e}");
    }
    if live.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for p in projects.iter().filter(|p| p.box_name.is_none()) {
            let _ = snap::clear(&PathBuf::from(&p.path));
        }
    });
}

/// Note how the folder is, before a message goes to the agent of chat `id`.
pub(crate) async fn before(
    d: &Daemon,
    id: Id,
    project: &Project,
    host: Option<&BoxHost>,
    text: &str,
) {
    if let Err(e) = note(d, id, project, host, text, None).await {
        eprintln!("melliferd: chat {id}: no snapshot: {e}");
    }
}

/// The same for an agent that is ready here, without waiting for it: see
/// [`QUICK`]. `None`: it has to be waited for.
pub(crate) fn ahead(d: &Daemon, id: Id, project: &Project, text: &str) -> Option<Ahead> {
    // A command can run programs before the model hears of it.
    let plain = !text.trim_start().starts_with(['/', '!', '#']) && text != chats::GO_ON;
    if !plain || project.box_name.is_some() || !d.inner.snapshots.is_quick(&project.path) {
        return None;
    }
    // If the service dies now, the tree of the message before must not pass
    // for this one's.
    let mut had = d.db(|s| s.trees(id)).ok().flatten()?;
    if had.project_id != project.id {
        return None;
    }
    (had.last, had.why) = (None, Some(UNKNOWN_TREE.into()));
    d.db(|s| s.set_trees(id, &had)).ok()?;
    let state = Arc::new(AtomicU8::new(RUNS));
    let (d, project, text, mine) = (d.clone(), project.clone(), text.to_string(), state.clone());
    let job = tokio::spawn(async move {
        if let Err(e) = note(&d, id, &project, None, &text, Some(&mine)).await {
            eprintln!("melliferd: chat {id}: no snapshot: {e}");
        }
    });
    Some(Ahead {
        state,
        job: tokio::sync::Mutex::new(Some(job)),
    })
}

async fn note(
    d: &Daemon,
    id: Id,
    project: &Project,
    host: Option<&BoxHost>,
    text: &str,
    race: Option<&AtomicU8>,
) -> Result<()> {
    let had = d.db(|s| s.trees(id))?;
    let had = had.filter(|t| t.project_id == project.id);
    // An answer that goes on by itself is still the answer to the message
    // before.
    if text == chats::GO_ON && had.as_ref().is_some_and(|t| t.last.is_some()) {
        return Ok(());
    }
    let first = had.is_none() && {
        let said = d.db(|s| s.session_events(id, 0, u32::MAX))?;
        let said = said.iter().filter(|e| {
            let v: serde_json::Value = serde_json::from_str(&e.json).unwrap_or_default();
            v["type"] == USER_MESSAGE
        });
        said.count() == 1
    };
    if had.is_none() {
        // From now on it is one of those whose snapshots stay.
        let t = Trees {
            project_id: project.id,
            why: Some(UNKNOWN_TREE.into()),
            ..Trees::default()
        };
        d.db(|s| s.set_trees(id, &t))?;
    }
    let (mine, live) = d.db(|s| {
        Ok((
            s.review_home()?,
            s.chats_with_trees(host.map(|h| &h.name[..]))?,
        ))
    })?;
    let live: Vec<String> = live.iter().map(|n| format!("s{n}")).collect();
    let (chat, path) = (format!("s{id}"), project.path.clone());
    let wait = d.inner.snapshots.limit(host.is_some());
    let taken = async {
        let Some(h) = host else {
            let shelf = shelf(d);
            let job = tokio::task::spawn_blocking(move || {
                let live: Vec<&str> = live.iter().map(String::as_str).collect();
                let dir = PathBuf::from(path);
                snap::take(&dir, &shelf, &mine, &chat, first, &live, wait)
            });
            return job.await.unwrap_or_else(|e| Err(e.to_string()));
        };
        let first = if first { "1" } else { "0" };
        let ms = wait.as_millis().to_string();
        let args = ["take", &path, &mine, &chat, first, &live.join(","), &ms];
        let args = args.map(String::from).to_vec();
        let r = acts::on_box(d, h, args, Vec::new(), |r| {
            let rest = r.rest(1 << 20)?;
            let rest = String::from_utf8_lossy(&rest);
            mellifer_keep::review::read_taken(r.word(0), &rest)
                .ok_or_else(|| std::io::Error::other("the box gave no sensible answer"))
        });
        r.await.map_err(|t| crate::box_files::words(h, t))
    };
    let at = format!("{}{}", tops(project), project.path);
    let taken = if d.inner.snapshots.rests(&at) {
        Err(TOO_LONG.to_string())
    } else {
        // One that comes later would have the agent's changes in it.
        let begun = Instant::now();
        let taken = tokio::time::timeout(wait, taken).await;
        let taken = taken.unwrap_or_else(|_| Err(TOO_LONG.into()));
        let mut took = d
            .inner
            .snapshots
            .took
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        took.insert(project.path.clone(), begun.elapsed());
        drop(took);
        let won = |s: &AtomicU8| {
            s.compare_exchange(RUNS, TAKEN, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        };
        let taken = match race {
            Some(s) if !won(s) => {
                // The next one is waited for.
                let mut took = d
                    .inner
                    .snapshots
                    .took
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                took.remove(&project.path);
                Err(TOO_LONG.into())
            }
            _ => taken,
        };
        let late = taken.as_ref().is_err_and(|e| e == TOO_LONG);
        d.inner.snapshots.was(&at, late);
        taken
    };
    let mut t = had.unwrap_or(Trees {
        project_id: project.id,
        ..Trees::default()
    });
    match taken {
        Ok(k) if k.tree.bytes().all(|b| b.is_ascii_hexdigit()) && k.tree.len() >= 40 => {
            if first {
                t.first = Some(k.tree.clone());
            }
            (t.last, t.why) = (Some(k.tree), None);
            note_runs(d, project, &k.whose, &k.runs)?;
        }
        r => {
            let why = r.err().unwrap_or_else(|| "The box gave no answer.".into());
            let why = mellifer_core::remote::printable(&why, 400);
            let end = if why.ends_with(['.', '!', '?']) {
                ""
            } else {
                "."
            };
            (t.last, t.why) = (None, Some(format!("{why}{end}")));
            // The agent runs now. A script it leaves for the next commit must
            // not be taken for one that was there before.
            // Nor may its repository count as one that is new.
            d.db(|s| s.note_runs(&at, UNKNOWN))?;
        }
    }
    d.db(|s| s.set_trees(id, &t))
}
