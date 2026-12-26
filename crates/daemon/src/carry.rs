//! "Send this chat to a box", and back: the folder's work goes along,
//! committed or not (see [`mellifer_keep::carry`]), and the agent there hears
//! what was said so far.
//!
//! An answer being written is stopped first and goes on over there. What the
//! user sends meanwhile waits, like it does during an answer.

use std::path::{Path, PathBuf};
use std::time::Duration;

use mellifer_core::{Agent, BoxHost, Id, Project, Session, SessionKind};
use mellifer_keep::carry::{self, Landed, Look, Packed};
use mellifer_keep::link;
use mellifer_protocol::{MOVED, USER_MESSAGE};

use crate::{Daemon, Error, Result, boxes, chats};

/// Where folders go that have no place on the other computer yet.
const BASE: &str = "~/mellifer";
/// How long a stopped answer may take to end.
const STOP_WAIT: Duration = Duration::from_secs(30);

/// One end: this computer, or a box as `ssh`, its options and destination.
#[derive(Clone)]
struct Place {
    name: Option<String>,
    ssh: Vec<String>,
    helpers: PathBuf,
}

type Step<T> = std::result::Result<T, String>;

impl Place {
    fn new(d: &Daemon, host: Option<&BoxHost>) -> Place {
        let mut ssh = Vec::new();
        if let Some(h) = host {
            ssh.push(d.inner.cfg.ssh_bin.to_string_lossy().into_owned());
            ssh.extend(boxes::opts(d));
            ssh.push(h.destination.clone());
        }
        Place {
            name: host.map(|h| h.name.clone()),
            ssh,
            helpers: link::helper_dir(),
        }
    }

    fn call(&self, args: &[&str], stdin: Option<&Path>, stdout: Option<&Path>) -> Step<String> {
        let args = [&["carry"], args].concat();
        link::call(&self.helpers, &self.ssh, &args, stdin, stdout)
            .map_err(|e| mellifer_core::remote::printable(&e, 500))
    }

    fn look(&self, dir: &str) -> Step<Look> {
        match self.name {
            None => Ok(carry::look(&carry::expand(dir))),
            Some(_) => Ok(Look::parse(&self.call(&["look", dir], None, None)?)),
        }
    }

    fn knows(&self, dir: &str, commit: &str) -> bool {
        match self.name {
            None => carry::knows(Path::new(dir), commit),
            Some(_) => self
                .call(&["knows", dir, commit], None, None)
                .is_ok_and(|t| t.trim() == "true"),
        }
    }

    fn pack(&self, dir: &str, file: &Path, has: &[String]) -> Step<Packed> {
        if self.name.is_none() {
            return carry::pack(Path::new(dir), file, has);
        }
        let mut args = vec!["pack", dir];
        args.extend(has.iter().map(String::as_str));
        self.call(&args, None, Some(file))?;
        carry::head_of(file)
    }

    fn unpack(&self, dir: &str, from: &str, file: &Path) -> Step<Landed> {
        if self.name.is_none() {
            let f = std::fs::File::open(file).map_err(|e| e.to_string())?;
            return carry::unpack(&carry::expand(dir), from, f);
        }
        let out = self.call(&["unpack", dir, from], Some(file), None)?;
        Landed::parse(&out).ok_or_else(|| "the box gave no answer".into())
    }

    fn mark(&self, dir: &str, snapshot: &str) -> Step<()> {
        match self.name {
            None => carry::mark(Path::new(dir), snapshot),
            Some(_) => self.call(&["mark", dir, snapshot], None, None).map(|_| ()),
        }
    }
}

/// Start moving chat `id` to a box, or to this computer. It goes on by
/// itself; the chat tells how it went.
pub fn move_chat(d: &Daemon, id: Id, to: Option<&str>) -> Result<()> {
    let (session, project) = d.db(|s| {
        let x = s.session(id)?;
        let p = s.project(x.project_id)?;
        Ok((x, p))
    })?;
    let agent = match session.kind {
        SessionKind::Claude => Agent::Claude,
        SessionKind::Codex => Agent::Codex,
        SessionKind::Terminal => {
            return Err(Error::Invalid("a terminal stays where it is".into()));
        }
    };
    if project.box_name.as_deref() == to {
        return Err(Error::Invalid("the chat is there already".into()));
    }
    let host = |name: Option<&str>| -> Result<Option<BoxHost>> {
        let Some(n) = name else { return Ok(None) };
        let h = d.db(|s| s.box_named(n))?;
        boxes::checked(&h)?;
        Ok(Some(h))
    };
    let (from, dest) = (host(project.box_name.as_deref())?, host(to)?);
    let (from, dest) = (Place::new(d, from.as_ref()), Place::new(d, dest.as_ref()));
    let place = to.unwrap_or("this computer").to_string();
    let was_answering = chats::hold_for_move(d, id, &place)?;
    let d = d.clone();
    tokio::spawn(async move {
        let r = go(&d, &session, &project, agent, from, dest).await;
        chats::end_move(&d, id, project, r, was_answering.then_some(chats::GO_ON));
    });
    Ok(())
}

/// Does the work. Returns the chat's new project and a line for the chat.
async fn go(
    d: &Daemon,
    session: &Session,
    project: &Project,
    agent: Agent,
    from: Place,
    to: Place,
) -> Result<(Project, String)> {
    chats::wait_stopped(d, session.id, STOP_WAIT).await?;
    if let Some(name) = &to.name {
        // Now, not when it was last looked at.
        let c = boxes::check(d, name).await?.check.unwrap_or_default();
        let found = match agent {
            // Also without the sandbox that crews want: chats don't use it.
            Agent::Claude => c.claude_found.is_some() || c.claude.is_some(),
            Agent::Codex => c.codex.is_some(),
        };
        if !c.reachable || c.git.is_none() || !found {
            let why = match (c.reachable, &c.git) {
                (false, _) => "can't be reached".to_string(),
                (_, None) => "has no git".to_string(),
                _ => format!("has no {}", agent.as_str()),
            };
            return Err(Error::Invalid(format!("not moved: {name} {why}")));
        }
    }
    let known: Vec<String> = d
        .db(|s| s.projects())?
        .into_iter()
        .filter(|p| p.box_name == to.name)
        .map(|p| p.path)
        .collect();
    let dir = project.path.clone();
    let folder = project.name.clone();
    let to_name = to.name.clone();
    let moved = tokio::task::spawn_blocking(move || carry_over(&dir, &folder, &from, &to, &known))
        .await
        .map_err(|e| Error::Invalid(e.to_string()))?
        .map_err(Error::Invalid)?;
    let path = moved.dir.to_string_lossy().into_owned();
    let path = match to_name {
        None => mellifer_sys::canonicalize(Path::new(&path))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or(path),
        Some(_) => path,
    };
    let p = d.db(|s| s.add_project(&project.name, &path, to_name.as_deref()))?;
    let place = to_name.as_deref().unwrap_or("this computer");
    let files = match moved.changed {
        0 => String::new(),
        1 => ", with 1 uncommitted file".into(),
        n => format!(", with {n} uncommitted files"),
    };
    Ok((
        p,
        format!("Moved to {place}{files}. Files that git ignores stayed behind."),
    ))
}

struct Moved {
    dir: PathBuf,
    changed: usize,
}

fn carry_over(dir: &str, folder: &str, from: &Place, to: &Place, known: &[String]) -> Step<Moved> {
    let here = from.look(dir)?;
    if !here.repo {
        return Err(format!(
            "{folder} has no git yet. Run `git init` and make a first commit, then send it"
        ));
    }
    let (target, there) = find_place(to, folder, &here, known)?;
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let file = tmp.path().join("work");
    let packed = from.pack(dir, &file, &there.has)?;
    let name = from.name.clone().unwrap_or_else(|| "pc".into());
    let landed = to.unpack(&target, &name, &file)?;
    if let Some(branch) = landed.aside {
        let place = to.name.as_deref().unwrap_or("this computer");
        return Err(format!(
            "not moved: {} on {place} has changes of its own. They are untouched, and this \
             chat's work is there on the branch {branch}",
            landed.dir.display()
        ));
    }
    // Without it the way back only gets more careful.
    let _ = from.mark(dir, &packed.snapshot);
    Ok(Moved {
        dir: landed.dir,
        changed: packed.changed,
    })
}

/// The folder the work goes to: where it was before, or a new one.
fn find_place(to: &Place, folder: &str, here: &Look, known: &[String]) -> Step<(String, Look)> {
    let home = |d: &str, l: &Look, to: &Place| {
        let shared = here.synced.as_ref().is_some_and(|s| to.knows(d, s));
        shared || l.synced.as_ref().is_some_and(|s| here.has.contains(s))
    };
    if here.synced.is_some() {
        for d in known {
            let l = to.look(d)?;
            if l.repo && home(d, &l, to) {
                return Ok((d.clone(), l));
            }
        }
    }
    let name = mellifer_worktree::slugify(folder);
    for n in 1..50 {
        let d = match n {
            1 => format!("{BASE}/{name}"),
            n => format!("{BASE}/{name}-{n}"),
        };
        let l = to.look(&d)?;
        if l.free || (l.repo && home(&d, &l, to)) {
            return Ok((d, l));
        }
    }
    Err(format!("there is no free folder for it in {BASE}"))
}

/// The event that tells of a move, and what the agent hears of it.
pub(crate) fn event(text: &str) -> String {
    serde_json::json!({"type": MOVED, "text": text}).to_string()
}

/// Has the chat moved since the user's last answered message?
pub(crate) fn just_moved(events: &[serde_json::Value]) -> bool {
    let users = |e: &&serde_json::Value| e["type"] == USER_MESSAGE;
    let last = events.iter().rposition(|e| users(&e));
    let before = last.and_then(|l| events[..l].iter().rposition(|e| users(&e)));
    events[before.unwrap_or(0)..]
        .iter()
        .any(|e| e["type"] == MOVED)
}
