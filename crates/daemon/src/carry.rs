//! "Send this chat to a box", and back: the folder's work goes along,
//! committed or not (see [`mellifer_keep::carry`]), and the agent there hears
//! what was said so far.
//!
//! An answer being written is stopped first and goes on over there. What the
//! user sends meanwhile waits, like it does during an answer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use mellifer_core::{AgentInfo, BoxHost, How, Id, Project, Session};
use mellifer_keep::carry::{self, Landed, Look, Packed};
use mellifer_keep::link::{self, Stop, Trouble};
use mellifer_keep::room::Room;
use mellifer_keep::starts::Starts;
use mellifer_keep::staying::{self, Stays};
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
    /// Where snapshots are here.
    shelf: PathBuf,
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
            shelf: crate::snapshots::shelf(d),
        }
    }

    fn call(&self, args: &[&str], stdin: Option<&Path>, stdout: Option<&Path>) -> Step<String> {
        let args = [&["carry"], args].concat();
        link::call(&self.helpers, &self.ssh, &args, stdin, stdout)
            .map_err(|e| mellifer_core::remote::printable(&e, 500))
    }

    fn look(&self, dir: &str) -> Step<Look> {
        match self.name {
            None => Ok(carry::look(&carry::expand(dir), &self.shelf)),
            Some(_) => Ok(Look::parse(&self.call(&["look", dir], None, None)?)),
        }
    }

    fn knows(&self, dir: &str, commit: &str) -> bool {
        match self.name {
            None => carry::knows(Path::new(dir), &self.shelf, commit),
            Some(_) => self
                .call(&["knows", dir, commit], None, None)
                .is_ok_and(|t| t.trim() == "true"),
        }
    }

    /// What wouldn't go along, for the user.
    fn stays(&self, dir: &str) -> Step<Option<String>> {
        let s = match self.name {
            None => staying::stays(Path::new(dir))?,
            Some(_) => Stays::parse(&self.call(&["stays", dir], None, None)?),
        };
        let s = s.sentence();
        Ok(s.map(|s| mellifer_core::remote::printable(&s, 1500)))
    }

    /// For the folder `there` on the other end.
    fn pack(&self, dir: &str, file: &Path, there: &Look) -> Step<Packed> {
        if self.name.is_none() {
            let to = &self.shelf;
            return carry::pack(Path::new(dir), to, file, &there.has, there.large);
        }
        let large = if there.large { "lfs" } else { "" };
        let mut args = vec!["carry", "pack", dir, large];
        args.extend(there.has.iter().map(String::as_str));
        // A box could send without end.
        let r = link::talk(
            &self.helpers,
            &self.ssh,
            &args,
            &Stop::default(),
            |_, from| match Room::default().receive(from, file) {
                Ok(true) => Ok(()),
                Ok(false) => Err(std::io::ErrorKind::UnexpectedEof.into()),
                Err(e) => Err(std::io::Error::other(e)),
            },
        );
        r.map_err(|t| {
            let (Trouble::Cut(e) | Trouble::Said(e) | Trouble::NoHelper(e)) = t;
            let e = e.trim_start_matches("mellifer-box: ");
            mellifer_core::remote::printable(e, 500)
        })?;
        carry::head_of(file)
    }

    /// `yes`: which files that start programs the user allowed here.
    fn unpack(&self, dir: &str, from: &str, file: &Path, yes: &str) -> Step<Landed> {
        if self.name.is_none() {
            let f = std::fs::File::open(file).map_err(|e| e.to_string())?;
            return carry::unpack_asking(&carry::expand(dir), &self.shelf, from, f, yes);
        }
        let out = self.call(&["unpack", dir, from], Some(file), None)?;
        Landed::parse(&out).ok_or_else(|| "the box gave no answer".into())
    }

    /// What a move that was cut off left there. An older box doesn't know.
    fn told(&self, dir: &str) -> Vec<String> {
        let all = match self.name {
            None => carry::told(&carry::expand(dir), &self.shelf),
            Some(_) => {
                let t = self.call(&["told", dir], None, None).unwrap_or_default();
                t.lines().map(String::from).collect()
            }
        };
        let all = all.iter().filter(|t| !t.trim().is_empty()).take(5);
        all.map(|t| mellifer_core::remote::printable(t, 1500))
            .collect()
    }

    fn mark(&self, dir: &str, snapshot: &str) -> Step<()> {
        match self.name {
            None => carry::mark(Path::new(dir), &self.shelf, snapshot),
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
    if !session.kind.is_chat() {
        return Err(Error::Invalid("a terminal stays where it is".into()));
    }
    if session.copy.as_ref().is_some_and(|c| c.is_ready()) {
        return Err(Error::Invalid(
            "This chat works in its own copy. Bring its work into the folder and delete the copy, \
             or keep it as a branch; then the chat can move."
                .into(),
        ));
    }
    let agent = crate::agents::of_chat(d, session.kind)?;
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
    tell(d, id);
    let was_answering = chats::hold_for_move(d, id, &place)?;
    // Good for one move, whatever becomes of it.
    let asked = asked().remove(&(d.inner.cfg.home.clone(), id));
    let yes = match asked {
        None => String::new(),
        a => d
            .db(|s| s.session_events(id, 0, u32::MAX))
            .map(|all| allowed(a, &project, all.iter().map(|e| e.json.as_str())))
            .unwrap_or_default(),
    };
    let under_way = UnderWay::new(d, id, to);
    let d = d.clone();
    tokio::spawn(async move {
        let r = go(&d, &session, &project, agent, (from, dest), yes).await;
        chats::end_move(&d, id, project, r, was_answering.then_some(chats::GO_ON));
        drop(under_way);
    });
    Ok(())
}

/// The moves of this service. One that isn't in here was cut off.
static UNDER_WAY: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn under_way() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    UNDER_WAY.lock().unwrap_or_else(|e| e.into_inner())
}

/// A file that is there while a chat moves; it holds the name of the box it
/// goes to.
struct UnderWay(PathBuf);

impl UnderWay {
    fn new(d: &Daemon, id: Id, to: Option<&str>) -> UnderWay {
        let dir = crate::snapshots::shelf(d).join("moving");
        let file = dir.join(id.to_string());
        under_way().push(file.clone());
        // Without it nobody hears of a move that was cut off, and that is all.
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(&file, to.unwrap_or_default());
        UnderWay(file)
    }
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        under_way().retain(|f| *f != self.0);
    }
}

/// Every chat whose move was cut off says so.
pub(crate) fn tell_all(d: &Daemon) {
    let dir = crate::snapshots::shelf(d).join("moving");
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if let Ok(id) = e.file_name().to_string_lossy().parse() {
            tell(d, id);
        }
    }
}

/// Chat `id` says it if its last move was cut off.
fn tell(d: &Daemon, id: Id) {
    let file = crate::snapshots::shelf(d)
        .join("moving")
        .join(id.to_string());
    let busy = under_way();
    if busy.contains(&file) {
        return;
    }
    let Ok(to) = std::fs::read_to_string(&file) else {
        return;
    };
    let to = Some(to).filter(|t| !t.is_empty());
    let _ = d.db(|s| {
        let is = s.project(s.session(id)?.project_id)?.box_name;
        // It may have been through but for the last step.
        if is != to {
            let text = cut_text(is.as_deref(), to.as_deref());
            s.append_session_event(id, &event(&text), 0.0)?;
        }
        Ok(())
    });
    let _ = std::fs::remove_file(file);
}

fn cut_text(is: Option<&str>, to: Option<&str>) -> String {
    let name = |n: Option<&str>| n.unwrap_or("this computer").to_string();
    let (is, to) = (name(is), name(to));
    format!(
        "Not moved: Mellifer stopped in the middle of it. The chat and its work are still on {is}. \
         Move it to {to} again; what has arrived there is used."
    )
}

/// Does the work. Returns the chat's new project and a line for the chat.
async fn go(
    d: &Daemon,
    session: &Session,
    project: &Project,
    agent: AgentInfo,
    (from, to): (Place, Place),
    yes: String,
) -> Result<(Project, String)> {
    chats::wait_stopped(d, session.id, STOP_WAIT).await?;
    crate::acts::wait_for(d, project, |_| true).await;
    let (at, dir) = (from.clone(), project.path.clone());
    let stays = tokio::task::spawn_blocking(move || match at.look(&dir)?.repo {
        true => at.stays(&dir),
        // That is told of below.
        false => Ok(None),
    });
    let stays = stays.await.map_err(|e| Error::Invalid(e.to_string()))?;
    let stays = stays.map_err(Error::Invalid)?;
    if let Some(s) = &stays {
        let text = stay_text(s, to.name.as_deref());
        let events = d.db(|s| s.session_events(session.id, 0, u32::MAX))?;
        if !was_told(events.iter().map(|e| e.json.as_str()), &text) {
            return Err(Error::Invalid(text));
        }
    }
    if let Some(name) = &to.name {
        // Now, not when it was last looked at.
        let c = boxes::check(d, name).await?.check.unwrap_or_default();
        let found = match agent.how {
            // Also without the sandbox that crews want: chats don't use it.
            How::Claude => c.claude_found.is_some() || c.claude.is_some(),
            How::Codex => c.codex.is_some(),
            _ if !c.reachable => false,
            _ => {
                let host = d.db(|s| s.box_named(name))?;
                crate::agents::is_on(d, &host, &agent).await?
            }
        };
        if !c.reachable || c.git.is_none() || !found {
            let why = match (c.reachable, &c.git) {
                (false, _) => "can't be reached".to_string(),
                (_, None) => "has no git".to_string(),
                _ => format!(
                    "has no {}",
                    agent.command.first().map_or("", String::as_str)
                ),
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
    let moved = tokio::task::spawn_blocking(move || {
        let mut ask = None;
        let r = carry_over(&dir, &folder, (&from, &to), &known, &yes, &mut ask);
        (r, ask)
    });
    let (moved, ask) = moved.await.map_err(|e| Error::Invalid(e.to_string()))?;
    if let Some(print) = ask {
        let a = Asked {
            project: project.id,
            box_name: project.box_name.clone(),
            print,
            at: Instant::now(),
        };
        asked().insert((d.inner.cfg.home.clone(), session.id), a);
    }
    let moved = moved.map_err(Error::Invalid)?;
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
        match stays {
            None => format!("Moved to {place}{files}. Files that git ignores stayed behind."),
            Some(s) => format!(
                "Moved to {place}{files}. Files that git ignores stayed behind, and so did {s}."
            ),
        },
    ))
}

/// Before the move, so the user can still do something about it.
fn stay_text(s: &str, to: Option<&str>) -> String {
    let to = to.unwrap_or("this computer");
    format!("Not moved yet. This would stay behind: {s}. Move it to {to} again to go on without.")
}

/// What a chat asked before it came here.
#[derive(Debug, Clone, PartialEq)]
struct Asked {
    project: Id,
    box_name: Option<String>,
    /// [`Starts::print`]
    print: String,
    at: Instant,
}

/// Of each chat, by the service's folder. After a restart it asks again.
fn asked() -> std::sync::MutexGuard<'static, HashMap<(PathBuf, Id), Asked>> {
    static ASKED: LazyLock<Mutex<HashMap<(PathBuf, Id), Asked>>> = LazyLock::new(Mutex::default);
    ASKED.lock().unwrap_or_else(|e| e.into_inner())
}

/// A click this soon after the question was meant for something else.
const TOO_SOON: Duration = Duration::from_secs(2);

/// Which files the user allows by moving the chat once more: those that it
/// asked about, from the same place, if the question is the last that it said
/// about moving.
fn allowed<'a>(
    asked: Option<Asked>,
    project: &Project,
    events: impl DoubleEndedIterator<Item = &'a str>,
) -> String {
    let same = |a: &Asked| {
        a.project == project.id && a.box_name == project.box_name && a.at.elapsed() >= TOO_SOON
    };
    let read = |j: &str| serde_json::from_str::<serde_json::Value>(j).ok();
    let last = events.rev().filter_map(read).find(|e| e["type"] == MOVED);
    let last = last.is_some_and(|e| e["text"].as_str().is_some_and(|t| t.starts_with(STARTS)));
    let yes = asked.filter(|a| last && same(a));
    yes.map(|a| a.print).unwrap_or_default()
}

/// How [`starts_text`] begins.
const STARTS: &str = "Stopped for your safety, nothing was changed in your files.";

/// What the next move does comes first: a box chooses the names of the files,
/// and there can be many.
fn starts_text(s: &Starts, landed: &Path, branch: Option<&str>) -> String {
    const SHOWN: usize = 12;
    // Also without the characters that turn text around.
    let one = |f: &String| mellifer_core::attention::clean_line(f);
    let files: Vec<String> = s.files.iter().take(SHOWN).map(one).collect();
    let more = match s.files.len().saturating_sub(SHOWN) {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    let look = match branch {
        None => "Look at them on the box first.".into(),
        Some(b) => format!(
            "Look at them first: this work is on the branch {b} in {}.",
            landed.display()
        ),
    };
    let what = match s.files.len() {
        1 => "1 file that is new or different on the box can run commands".to_string(),
        n => format!("{n} files that are new or different on the box can run commands"),
    };
    format!(
        "{STARTS} {what} on this computer, or change what an agent may do here, without asking \
         you. {look} If you move this chat here again, you allow them. The files: {}{more}.",
        files.join(", ")
    )
}

/// Is this the last that the chat said about moving? But for [`STARTS`], which
/// is asked after it.
fn was_told<'a>(events: impl DoubleEndedIterator<Item = &'a str>, text: &str) -> bool {
    let read = |j: &str| serde_json::from_str::<serde_json::Value>(j).ok();
    let mut moves = events.rev().filter_map(read).filter(|e| {
        e["type"] == MOVED && !e["text"].as_str().is_some_and(|t| t.starts_with(STARTS))
    });
    moves.next().is_some_and(|e| e["text"] == text)
}

struct Moved {
    dir: PathBuf,
    changed: usize,
}

/// `yes`: what the user allowed. `ask`: what they have to allow first.
fn carry_over(
    dir: &str,
    folder: &str,
    (from, to): (&Place, &Place),
    known: &[String],
    yes: &str,
    ask: &mut Option<String>,
) -> Step<Moved> {
    let here = from.look(dir)?;
    if !here.repo {
        return Err(format!(
            "{folder} has no git yet. Run `git init` and make a first commit, then send it"
        ));
    }
    let (target, there) = find_place(to, folder, &here, known)?;
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let file = tmp.path().join("work");
    let packed = from.pack(dir, &file, &there)?;
    let name = from.name.clone().unwrap_or_else(|| "pc".into());
    let landed = to.unpack(&target, &name, &file, yes)?;
    if let Some(s) = landed.starts {
        let text = starts_text(&s, &landed.dir, landed.aside.as_deref());
        *ask = Some(s.print);
        return Err(text);
    }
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

/// How often a box is asked by [`opened`].
const ASK_AGAIN: Duration = Duration::from_secs(600);

/// The user opened a chat: finish what a move that was cut off left in its
/// folder. The chat says it, once, if that can't be done.
pub(crate) fn opened(d: &Daemon, id: Id) {
    static ASKED: Mutex<Vec<(PathBuf, Id, Instant)>> = Mutex::new(Vec::new());
    let Ok((session, project)) = d.db(|s| {
        let x = s.session(id)?;
        let p = s.project(x.project_id)?;
        Ok((x, p))
    }) else {
        return;
    };
    let shelf = crate::snapshots::shelf(d);
    if !session.kind.is_chat() || (project.box_name.is_none() && !shelf.is_dir()) {
        return;
    }
    let host = match &project.box_name {
        None => None,
        Some(name) => {
            let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
            asked.retain(|a| a.2.elapsed() < ASK_AGAIN);
            if asked.iter().any(|a| a.0 == shelf && a.1 == project.id) {
                return;
            }
            asked.push((shelf, project.id, Instant::now()));
            match d.db(|s| s.box_named(name)) {
                Ok(h) => Some(h),
                Err(_) => return,
            }
        }
    };
    let (d, at) = (d.clone(), Place::new(d, host.as_ref()));
    tokio::task::spawn_blocking(move || {
        let all = at.told(&project.path);
        if all.is_empty() {
            return;
        }
        let _ = d.db(|s| {
            let events = s.session_events(id, 0, u32::MAX)?;
            for t in all.iter().map(|t| event(t)) {
                if !events.iter().any(|e| e.json == t) {
                    s.append_session_event(id, &t, 0.0)?;
                }
            }
            Ok(())
        });
    });
}

/// Has the chat moved since the user's last answered message?
pub(crate) fn just_moved(events: &[serde_json::Value]) -> bool {
    let users = |e: &&serde_json::Value| e["type"] == USER_MESSAGE;
    let last = events.iter().rposition(|e| users(&e));
    let before = last.and_then(|l| events[..l].iter().rposition(|e| users(&e)));
    events[before.unwrap_or(0)..]
        .iter()
        .any(|e| e["type"] == MOVED && e["quiet"] != true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_answer_to_the_question_allows_files_that_start_programs() {
        let p: Project = serde_json::from_value(serde_json::json!({
            "id": 1, "name": "p", "path": "/p", "box_name": "b", "created_at": 0
        }))
        .unwrap();
        let s = Starts {
            files: vec![".mcp.json".into()],
            print: "7".into(),
        };
        let text = starts_text(&s, Path::new("x"), None);
        assert!(text.find("you allow them").unwrap() < text.find(".mcp.json").unwrap());
        let (question, moved) = (event(&text), event("Moved to b."));
        let a = Asked {
            project: 1,
            box_name: Some("b".into()),
            print: "7".into(),
            at: Instant::now().checked_sub(TOO_SOON).unwrap(),
        };
        let yes = |a: &Asked, said: &[&str]| allowed(Some(a.clone()), &p, said.iter().copied());
        assert_eq!(yes(&a, &[&moved, &question]), "7");
        // The chat doesn't say it yet, or something else since.
        assert_eq!(yes(&a, &[&moved]), "");
        assert_eq!(yes(&a, &[&question, &moved]), "");
        // Two quick clicks, another box, another project.
        let now = Instant::now();
        assert_eq!(
            yes(
                &Asked {
                    at: now,
                    ..a.clone()
                },
                &[&question]
            ),
            ""
        );
        let other = Some("c".to_string());
        assert_eq!(
            yes(
                &Asked {
                    box_name: other,
                    ..a.clone()
                },
                &[&question]
            ),
            ""
        );
        assert_eq!(yes(&Asked { project: 2, ..a }, &[&question]), "");
    }

    #[test]
    fn what_stays_behind_is_told_before_each_move() {
        let text = stay_text("the edits in a.txt", Some("box"));
        let told = event(&text);
        let moved = event("Moved to box.");
        let said = r#"{"type":"mellifer_user","text":"hi"}"#;
        assert!(!was_told([said].into_iter(), &text));
        assert!(was_told([&told[..], said].into_iter(), &text));
        // The question about programs comes after it, and doesn't undo it.
        let s = Starts {
            files: (0..30)
                .map(|n| format!(".claude/{n}\u{202e}\u{7}"))
                .collect(),
            print: "1".into(),
        };
        let starts = starts_text(&s, Path::new("x"), Some("b"));
        assert!(starts.contains("and 18 more") && !starts.contains(['\u{202e}', '\u{7}']));
        assert!(was_told([&told[..], &event(&starts)].into_iter(), &text));
        // Other files, another place, or a move since: asked again.
        let more = stay_text("the edits in a.txt, b.txt", Some("box"));
        assert!(!was_told([&told[..]].into_iter(), &more));
        assert!(!was_told(
            [&told[..]].into_iter(),
            &stay_text("the edits in a.txt", None)
        ));
        assert!(!was_told([&told[..], &moved].into_iter(), &text));
    }
}
