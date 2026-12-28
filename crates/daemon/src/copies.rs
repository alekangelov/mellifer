//! A chat in its own copy of the project: made with its first message, brought
//! back into the folder, kept as a branch, deleted.
//!
//! The work on the files is [`mellifer_keep::copy`], here or on the box. This
//! decides whether it may happen now, and keeps the chat and its copy
//! together: [`mellifer_store::Store::workplace`] is the folder a chat works
//! in.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mellifer_core::remote::printable;
use mellifer_core::session::ChatCopy;
use mellifer_core::{BoxHost, Id, Project, Session};
use mellifer_keep::copy::{self, Ask, Found, Made};
use mellifer_keep::link::Trouble;
use mellifer_keep::undo::Outcome;
use mellifer_protocol::copies as p;
use mellifer_protocol::copies::{Brought, CopyView, Deleted, Kept, Left, NewCopy, Wanted};
use mellifer_protocol::{IdParams, MOVED};
use mellifer_store::Reviewed;
use serde_json::Value;

use crate::api::{R, ok, params};
use crate::{Daemon, Error, Result, acts, box_files, boxes, chats, copy_ports, snapshots};

const BRING: &str = "work that is being brought into this folder";
const END: &str = "its copy of the project to be put away";
/// What a chat shows while its copy is made, after "Waiting for".
const MAKING: &str = "its own copy of the project";
/// How long the user waits for a box to stop making a copy. On a busy disk it
/// is stuck in a sync for longer, and stops by itself after that.
const BOX_STOPS: Duration = Duration::from_secs(4);
/// Of what a box answers.
const MAX: u64 = 4 << 20;

pub(crate) async fn handle(d: &Daemon, m: &str, v: &Value) -> Option<R> {
    let v = v.clone();
    Some(match m {
        p::WANTED => run(v, |x: p::WantedParams| wanted(d, x.project_id)).await,
        p::CHOOSE => {
            run(
                v,
                |x: p::ChooseParams| async move { choose(d, x.id, x.copy) },
            )
            .await
        }
        p::LOOK => run(v, |x: IdParams| look(d, x.id)).await,
        p::LIST => run(v, |x: IdParams| list(d, x.id)).await,
        p::BRING => run(v, |x: IdParams| bring(d, x.id)).await,
        p::KEEP => run(v, |x| keep(d, x)).await,
        p::DELETE => run(v, |x| delete(d, x)).await,
        p::RESTORE => run(v, |x| restore(d, x)).await,
        p::LEAVE => run(v, |x| let_be(d, x)).await,
        p::PORT => run(v, |x: IdParams| copy_ports::view(d, x.id)).await,
        _ => return None,
    })
}

async fn run<P, T, F>(v: Value, f: impl FnOnce(P) -> F) -> R
where
    P: serde::de::DeserializeOwned,
    T: serde::Serialize,
    F: Future<Output = Result<T>>,
{
    ok(f(params(v)?).await?)
}

fn invalid(why: impl Into<String>) -> Error {
    Error::Invalid(why.into())
}

/// Do something with copies, here or on `host`.
async fn at<T: Send + 'static, const N: usize>(
    d: &Daemon,
    host: Option<&BoxHost>,
    args: [&str; N],
    input: Option<&str>,
    here: impl FnOnce(&Path) -> std::result::Result<T, String> + Send + 'static,
    read: impl Fn(&str) -> Option<T> + Send + 'static,
) -> std::result::Result<T, Trouble> {
    let Some(h) = host else {
        let shelf = snapshots::shelf(d);
        let r = acts::blocking(move || here(&shelf)).await;
        return r.map_err(Trouble::Said);
    };
    let mut all = vec!["copy".to_string()];
    all.extend(args.iter().map(|a| a.to_string()));
    let input = input.map(mellifer_keep::review::asked).unwrap_or_default();
    acts::on_box(d, h, all, input, move |r| {
        let t = r.rest(MAX)?;
        read(&String::from_utf8_lossy(&t))
            .ok_or_else(|| std::io::Error::other("the box gave no sensible answer"))
    })
    .await
}

/// The error of [`at`] as a sentence. What git, a box or a setup command said
/// is cleaned.
fn words(host: Option<&BoxHost>, t: Trouble) -> Error {
    match (host, t) {
        (_, Trouble::Said(s)) => invalid(acts::shown(&s, 2000).trim()),
        (Some(h), t) => invalid(box_files::words(h, t)),
        (None, _) => invalid("That didn't work."),
    }
}

fn host_of(d: &Daemon, name: Option<&str>) -> Result<Option<BoxHost>> {
    let Some(n) = name else { return Ok(None) };
    let h = d.db(|s| s.box_named(n))?;
    boxes::checked(&h)?;
    Ok(Some(h))
}

/// A chat, to the copies: its id alone may be given out again.
fn name_of(s: &Session) -> String {
    format!("{}-{}", s.id, s.created_at)
}

/// The chat that a copy says it is of, if there still is one.
fn chat_of(d: &Daemon, name: &str) -> Option<Session> {
    let id = name.split_once('-')?.0.parse().ok()?;
    let s = d.db(|s| s.session(id)).ok()?;
    (name_of(&s) == name).then_some(s)
}

// --------------------------------------------------------------- to begin one

/// What a copy of the project could need. Asked before the first one.
async fn wanted(d: &Daemon, project: Id) -> Result<Wanted> {
    let (p, set) = d.db(|s| Ok((s.project(project)?, s.project_settings(project)?)))?;
    let host = host_of(d, p.box_name.as_deref())?;
    let dir = PathBuf::from(&p.path);
    let r = at(
        d,
        host.as_ref(),
        ["wanted", &p.path],
        None,
        move |_| copy::wanted(&dir),
        |t| Some(copy::read_wanted(t)),
    );
    let asked = set.copy_files.is_some();
    Ok(match r.await {
        Ok(files) => Wanted {
            asked,
            files: files.iter().map(|f| printable(f, 400)).collect(),
            refused: None,
        },
        Err(t) => Wanted {
            asked,
            refused: Some(words(host.as_ref(), t).to_string()),
            ..Wanted::default()
        },
    })
}

fn choose(d: &Daemon, id: Id, new: Option<NewCopy>) -> Result<Session> {
    let s = d.db(|s| s.session(id))?;
    if !s.kind.is_chat() {
        return Err(invalid("A terminal works in the folder."));
    }
    if s.copy.is_some_and(|c| c.is_ready()) {
        return Err(invalid(
            "The chat has its own copy already. Keep its work as a branch or delete it first.",
        ));
    }
    if chats::live(d).contains_key(&id) {
        return Err(invalid("The chat is answering. Stop it first."));
    }
    let new = new.map(pending);
    let s = d.db(|s| {
        s.set_copy(id, new.as_ref())?;
        s.session(id)
    })?;
    d.wake();
    Ok(s)
}

/// The copy that chat `id` works in, for a terminal beside it. One that isn't
/// made yet is none.
pub(crate) fn beside(d: &Daemon, project: Id, id: Id) -> Result<Option<ChatCopy>> {
    let s = d.db(|s| s.session(id))?;
    if s.project_id != project {
        return Err(invalid("That chat is in another project."));
    }
    Ok(s.copy.filter(ChatCopy::is_ready))
}

pub(crate) fn pending(new: NewCopy) -> ChatCopy {
    ChatCopy {
        changes: new.changes,
        ..ChatCopy::default()
    }
}

/// Before a message goes out: wait until nobody puts anything into the chat's
/// folder, and make its copy if it is to have one. `project` is where it works
/// then. False: the user stopped it before it began.
pub(crate) async fn before(d: &Daemon, id: Id, project: &mut Project) -> Result<bool> {
    let each = |what: &'static str| chats::waits(d, id, what);
    loop {
        if !acts::wait_for(d, project, each).await {
            return Ok(false);
        }
        // It may have been sent home meanwhile.
        let now = d.db(|s| s.workplace(id))?;
        let same = now.path == project.path;
        *project = now;
        if same {
            break;
        }
    }
    let s = d.db(|s| s.session(id))?;
    let Some(c) = s.copy.clone() else {
        return Ok(true);
    };
    if c.is_ready() {
        if project.box_name.is_none() && !Path::new(&c.path).is_dir() {
            return Err(invalid(
                "The copy this chat works in isn't there any more. Delete the copy to go on in \
                 the project's folder.",
            ));
        }
        copy_ports::check(d, id).await?;
        return Ok(true);
    }
    if !each(MAKING) {
        return Ok(false);
    }
    let Some(made) = make(d, &s, &c, project).await? else {
        return Ok(false);
    };
    let ready = ChatCopy {
        id: made.id,
        path: made.path,
        branch: printable(&made.branch, 200),
        changes: c.changes,
        note: made.note.map(|n| acts::shown(&n, 1500).trim().to_string()),
    };
    let old = project.clone();
    project.path.clone_from(&ready.path);
    d.db(|st| {
        st.set_copy(id, Some(&ready))?;
        if st.session_events(id, 0, u32::MAX)?.len() > 1 {
            let t = format!(
                "Works in its own copy from here on, on the branch {}.",
                ready.branch
            );
            st.append_session_event(id, &event(&t), 0.0)?;
        }
        Ok(())
    })?;
    // Not before the chat has the copy: nobody could tell whose it is.
    copy_ports::settle(d, &name_of(&s), &ready.id, made.port)?;
    crate::warm::forget(d, id);
    // They are of the other folder.
    snapshots::forget(d, id, old, true);
    d.wake();
    // Stopped too late for the copy. The agent must not begin all the same.
    Ok(each(MAKING))
}

/// `None` if the user stopped it.
async fn make(d: &Daemon, s: &Session, c: &ChatCopy, p: &Project) -> Result<Option<Made>> {
    let (mine, set) = d.db(|st| Ok((st.review_home()?, st.project_settings(p.id)?)))?;
    let ask = Ask {
        name: mellifer_core::library::slug(&s.title),
        mine,
        chat: name_of(s),
        changes: c.changes,
        files: set.copy_files.unwrap_or_default(),
        setup: set.setup,
        ports: copy_ports::offer(d, &name_of(s))?,
    };
    let host = host_of(d, p.box_name.as_deref())?;
    let stop = Arc::new(AtomicBool::new(false));
    let (dir, its, a) = (PathBuf::from(&p.path), stop.clone(), ask.clone());
    let text = ask.text(&p.path);
    let work = at(
        d,
        host.as_ref(),
        ["make"],
        Some(&text),
        move |shelf| copy::make(&dir, shelf, &a, &its),
        Made::parse,
    );
    tokio::pin!(work);
    let mut asked = None::<Instant>;
    let r = loop {
        tokio::select! {
            r = &mut work => break r,
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if chats::waits(d, s.id, MAKING) {
                    continue;
                }
                stop.store(true, Ordering::Relaxed);
                let Some(h) = &host else { continue };
                // A box that can't be reached goes on by itself, and the next
                // message finds the copy.
                let since = *asked.get_or_insert_with(Instant::now);
                if since.elapsed() > BOX_STOPS {
                    return Ok(None);
                }
                let args = ["stop", &ask.mine, &ask.chat];
                let said = at(d, Some(h), args, None, |_| Ok(()), |_| Some(()));
                tokio::select! {
                    r = &mut work => break r,
                    _ = tokio::time::timeout(BOX_STOPS, said) => {}
                }
                // It may have asked before the box began.
                tokio::select! {
                    r = &mut work => break r,
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
            }
        }
    };
    match r {
        Ok(m) => Ok(Some(m)),
        Err(_) if stop.load(Ordering::Relaxed) => Ok(None),
        Err(t) => {
            let why = words(host.as_ref(), t);
            Err(invalid(format!("Its own copy can't be made. {why}")))
        }
    }
}

/// Tells of a change of folder, in the chat and to its agent.
fn event(text: &str) -> String {
    marked(text, "folder")
}

/// A line in the chat that its agent need not hear of.
fn note(text: &str) -> String {
    marked(text, "quiet")
}

fn marked(text: &str, how: &str) -> String {
    serde_json::json!({"type": MOVED, "text": text, how: true}).to_string()
}

/// For an agent that starts anew, after [`crate::carry::just_moved`]. `None`
/// if the chat came from another computer.
pub(crate) fn other_folder(events: &[Value], project: &Project) -> Option<String> {
    let last = events
        .iter()
        .rfind(|e| e["type"] == MOVED && e["quiet"] != true)?;
    (last["folder"] == true).then(|| {
        format!(
            "This conversation works in another folder of the same project now: {}. Paths \
             mentioned before are of the old one, and its files may be different.\n\n",
            project.path
        )
    })
}

/// For the agent, with the first message in a copy: what is missing there.
pub(crate) fn told(s: &Session) -> Option<String> {
    let c = s.copy.as_ref().filter(|c| c.is_ready())?;
    let note = c.note.as_ref()?;
    Some(format!(
        "(You work in a copy of the project, a git worktree on the branch {}. About it: \
         {note})\n\n",
        c.branch
    ))
}

// -------------------------------------------------------------------- to look

fn view(d: &Daemon, f: Found, host: Option<&BoxHost>) -> CopyView {
    let mine = |s: &Session| s.copy.as_ref().is_some_and(|c| c.id == f.id);
    // Another chat can have gone on from the one it was made for.
    let chat = chat_of(d, &f.chat).filter(mine);
    let chat = chat.or_else(|| users(d, &f.id).ok()?.into_iter().find(|s| s.kind.is_chat()));
    let clean = |t: &str| printable(t, 400);
    CopyView {
        session_id: chat.map(|s| s.id),
        box_name: host.map(|h| h.name.clone()),
        path: clean(&f.path),
        branch: clean(match &f.stand.branch[..] {
            "" => &f.branch,
            b => b,
        }),
        made: f.made,
        gone: f.gone,
        bytes: f.bytes,
        changed: f.stand.changed as u32,
        commits: f.stand.commits as u32,
        inside: f.stand.inside.iter().map(|i| clean(i)).collect(),
        trouble: f.stand.trouble.as_deref().map(clean),
        ignored: f.stand.ignored.iter().map(|i| clean(i)).collect(),
        id: f.id,
    }
}

async fn stand(
    d: &Daemon,
    host: Option<&BoxHost>,
    id: &str,
) -> std::result::Result<copy::Stand, Trouble> {
    let i = id.to_string();
    at(
        d,
        host,
        ["stand", id],
        None,
        move |shelf| copy::stand(shelf, &i),
        copy::Stand::parse,
    )
    .await
}

async fn look(d: &Daemon, id: Id) -> Result<CopyView> {
    let (_, c, host) = of_chat(d, id)?;
    let stand = stand(d, host.as_ref(), &c.id).await;
    let f = Found {
        stand: stand.map_err(|t| words(host.as_ref(), t))?,
        id: c.id,
        path: c.path,
        branch: c.branch,
        ..Found::default()
    };
    Ok(CopyView {
        session_id: Some(id),
        ..view(d, f, host.as_ref())
    })
}

async fn all(d: &Daemon, host: Option<&BoxHost>, sizes: bool) -> Result<Vec<Found>> {
    let mine = d.db(|s| s.review_home())?;
    let m = mine.clone();
    let how = if sizes { "y" } else { "n" };
    let all = at(
        d,
        host,
        ["list", &mine, how],
        None,
        move |shelf| Ok(copy::list(shelf, &m, sizes)),
        |t| Some(Found::parse_all(t)),
    );
    all.await.map_err(|t| words(host, t))
}

/// All copies of the project, the newest first.
async fn list(d: &Daemon, project: Id) -> Result<Vec<CopyView>> {
    let p = d.db(|s| s.project(project))?;
    let host = host_of(d, p.box_name.as_deref())?;
    let mut all = all(d, host.as_ref(), true).await?;
    let dir = match &p.box_name {
        Some(_) => p.path.clone(),
        None => mellifer_sys::canonicalize(Path::new(&p.path))
            .map_or(p.path.clone(), |d| d.to_string_lossy().into_owned()),
    };
    all.retain(|f| f.dir == dir || f.dir == p.path);
    all.reverse();
    let view = |f| view(d, f, host.as_ref());
    Ok(all.into_iter().map(view).collect())
}

/// The chat's project, its copy and its box.
fn of_chat(d: &Daemon, id: Id) -> Result<(Project, ChatCopy, Option<BoxHost>)> {
    let (s, p) = d.db(|s| {
        let x = s.session(id)?;
        let p = s.project(x.project_id)?;
        Ok((x, p))
    })?;
    let c = s.copy.filter(ChatCopy::is_ready);
    let c = c.ok_or_else(|| invalid("This chat works in the project's folder."))?;
    let host = host_of(d, p.box_name.as_deref())?;
    Ok((p, c, host))
}

// ------------------------------------------------------------------- to end it

/// The work of chat `id` is in the folder, and `undo` takes it back.
fn brought(d: &Daemon, id: Id, undo: Id, files: usize, links: Vec<String>) -> Result<Brought> {
    let text = note("The work of this copy is in the project's folder now.");
    d.db(|s| {
        s.undo_done(undo, None)?;
        s.append_session_event(id, &text, 0.0)
    })?;
    d.wake();
    Ok(Brought::Done {
        files: files as u32,
        undo,
        links,
    })
}

async fn bring(d: &Daemon, id: Id) -> Result<Brought> {
    let (project, c, host) = of_chat(d, id)?;
    let on = project.box_name.as_deref();
    let Some(_copy) = acts::begin(d, on, &c.path, BRING)? else {
        return Ok(Brought::Busy { copy: true });
    };
    let Some(_folder) = acts::begin(d, on, &project.path, BRING)? else {
        return Ok(Brought::Busy { copy: false });
    };
    // Like an undo, with a note before and after.
    let of = Reviewed { goal: false, id };
    let undo = d.db(|s| s.add_undo(of, on, &project.path))?;
    let key = acts::key(d, undo)?;
    let (i, store, k) = (c.id.clone(), acts::store(d), key.clone());
    let r = at(
        d,
        host.as_ref(),
        ["bring", &c.id, &key],
        None,
        move |shelf| copy::bring(shelf, &i, (&store, &k)),
        copy::Brought::parse,
    );
    let r = match (r.await, &host) {
        (Err(Trouble::Cut(e)), Some(h)) => match acts::ask_again(d, h, &key).await {
            Ok(Outcome::Done) => Ok(copy::Brought::Done(0)),
            Ok(_) => Ok(copy::Brought::Changed),
            Err(Trouble::Cut(_)) => {
                // The note stays open: nobody knows.
                let why = box_files::words(h, Trouble::Cut(e));
                return Err(invalid(format!(
                    "{why}. Look at the folder before you go on: the work may be in it or not."
                )));
            }
            Err(t) => Err(t),
        },
        (r, _) => r,
    };
    let clean = |t: &str| printable(t, 400);
    let (r, links) = match r {
        Ok(copy::Brought::Part(n, l)) => {
            let l = l.iter().map(|l| clean(l)).collect();
            if n == 0 {
                d.db(|s| s.drop_undo(undo))?;
                return Ok(Brought::Links { links: l });
            }
            (Ok(copy::Brought::Done(n)), l)
        }
        r => (r, Vec::new()),
    };
    if let Ok(copy::Brought::Done(n)) = r {
        return brought(d, id, undo, n, links);
    }
    if r.is_err() {
        // Whatever it says: the folder may have been changed before.
        let there = match &host {
            None => {
                let (store, k) = (acts::store(d), key.clone());
                let look = acts::blocking(move || mellifer_keep::undo::is_done(&store, &k));
                look.await.unwrap_or_default()
            }
            Some(h) => matches!(acts::ask_again(d, h, &key).await, Ok(Outcome::Done)),
        };
        if there {
            return brought(d, id, undo, 0, links);
        }
    }
    d.db(|s| s.drop_undo(undo))?;
    Ok(match r.map_err(|t| words(host.as_ref(), t))? {
        copy::Brought::Conflict { files, branch } => Brought::Conflict {
            files: files.iter().map(|f| clean(f)).collect(),
            branch: clean(&branch),
        },
        copy::Brought::Nothing => Brought::Nothing,
        _ => Brought::Changed,
    })
}

/// The chats that work in the copy.
fn users(d: &Daemon, copy: &str) -> Result<Vec<Session>> {
    let mut all = d.db(|s| s.sessions())?;
    all.retain(|s| s.copy.as_ref().is_some_and(|c| c.id == copy));
    Ok(all)
}

/// The chats of a copy that goes. Nobody may work in it meanwhile.
async fn alone<'a>(
    d: &'a Daemon,
    x: &p::CopyParams,
) -> Result<(Vec<Session>, Option<acts::Guard<'a>>)> {
    let all = users(d, &x.copy)?;
    let path = all.iter().find_map(|s| Some(s.copy.as_ref()?.path.clone()));
    let Some(path) = path else {
        return Ok((all, None));
    };
    match acts::begin(d, x.box_name.as_deref(), &path, END)? {
        Some(g) => {
            // An agent that waits for the next message sits in that folder,
            // and Windows moves none that somebody is in.
            for s in &all {
                crate::warm::end_of(d, s.id).await;
            }
            Ok((all, Some(g)))
        }
        None => Err(invalid(
            "An agent is working in this copy. Stop it first, or wait until it is done.",
        )),
    }
}

/// Its chats go on in the project's folder. A terminal has nowhere to go on.
fn leave(d: &Daemon, all: &[Session], text: &str) -> Result<()> {
    let (all, terminals): (Vec<_>, Vec<_>) = all.iter().partition(|s| s.kind.is_chat());
    for t in terminals {
        d.db(|st| st.remove_session(t.id))?;
    }
    for s in all {
        let old = d.db(|st| {
            let old = st.workplace(s.id)?;
            st.set_copy(s.id, None)?;
            st.append_session_event(s.id, &event(text), 0.0)?;
            Ok(old)
        })?;
        crate::warm::forget(d, s.id);
        snapshots::forget(d, s.id, old, true);
    }
    d.wake();
    Ok(())
}

async fn keep(d: &Daemon, x: p::CopyParams) -> Result<Kept> {
    let host = host_of(d, x.box_name.as_deref())?;
    let (all, _guard) = alone(d, &x).await?;
    let chat = all.iter().find(|s| s.kind.is_chat());
    let title = chat.map(|s| s.title.trim()).unwrap_or_default();
    let message = match title {
        "" => "Work from a chat".to_string(),
        t => printable(t, 120),
    };
    let (i, m) = (x.copy.clone(), message.clone());
    let r = at(
        d,
        host.as_ref(),
        ["keep", &x.copy],
        Some(&message),
        move |shelf| copy::keep_branch(shelf, &i, &m),
        copy::read_kept,
    );
    let (branch, ignored) = r.await.map_err(|t| words(host.as_ref(), t))?;
    let branch = printable(&branch, 200);
    let ignored = ignored.iter().map(|i| printable(i, 400)).collect();
    let text = format!("Its work is on the branch {branch}. The chat goes on in the folder.");
    leave(d, &all, &text)?;
    Ok(Kept { branch, ignored })
}

async fn let_be(d: &Daemon, x: p::CopyParams) -> Result<Left> {
    let host = host_of(d, x.box_name.as_deref())?;
    let (all, _guard) = alone(d, &x).await?;
    let i = x.copy.clone();
    let r = at(
        d,
        host.as_ref(),
        ["leave", &x.copy],
        None,
        move |shelf| copy::let_be(shelf, &i),
        |t| Some(t.to_string()),
    );
    let path = printable(&r.await.map_err(|t| words(host.as_ref(), t))?, 1000);
    let text = format!("The files of its copy stay in {path}. The chat goes on in the folder.");
    leave(d, &all, &text)?;
    Ok(Left { path })
}

async fn delete(d: &Daemon, x: p::CopyParams) -> Result<Deleted> {
    let host = host_of(d, x.box_name.as_deref())?;
    let (all, _guard) = alone(d, &x).await?;
    let can_return = match gone(d, host.as_ref(), &x.copy, x.anyway).await {
        Ok(back) => back,
        // Somebody was faster, and the chat must get out of there.
        Err(Trouble::Said(e)) if e.contains(copy::NOT_THERE) => false,
        Err(t) => return Err(words(host.as_ref(), t)),
    };
    let text = "Its copy was deleted. The chat goes on in the project's folder.";
    leave(d, &all, text)?;
    Ok(Deleted { can_return })
}

async fn gone(
    d: &Daemon,
    host: Option<&BoxHost>,
    id: &str,
    anyway: bool,
) -> std::result::Result<bool, Trouble> {
    let i = id.to_string();
    let how = if anyway { "y" } else { "n" };
    at(
        d,
        host,
        ["delete", id, how],
        None,
        move |shelf| copy::delete(shelf, &i, anyway),
        |t| Some(t == "true"),
    )
    .await
}

async fn restore(d: &Daemon, x: p::CopyParams) -> Result<CopyView> {
    let host = host_of(d, x.box_name.as_deref())?;
    let i = x.copy.clone();
    let r = at(
        d,
        host.as_ref(),
        ["restore", &x.copy],
        None,
        move |shelf| copy::restore(shelf, &i),
        Made::parse,
    );
    let made = r.await.map_err(|t| words(host.as_ref(), t))?;
    let mut all = all(d, host.as_ref(), false).await?;
    all.retain(|f| f.id == made.id);
    let f = all.pop().ok_or_else(|| invalid(copy::NOT_THERE))?;
    // Back to its chat, unless that is busy or has another one by now.
    if let Some(s) = chat_of(d, &f.chat)
        && s.copy.is_none()
        && !chats::live(d).contains_key(&s.id)
    {
        let c = ChatCopy {
            id: made.id,
            path: made.path,
            branch: printable(&made.branch, 200),
            changes: true,
            note: None,
        };
        let old = d.db(|st| {
            let old = st.workplace(s.id)?;
            st.set_copy(s.id, Some(&c))?;
            st.append_session_event(s.id, &event("Works in its own copy again."), 0.0)?;
            Ok(old)
        })?;
        crate::warm::forget(d, s.id);
        snapshots::forget(d, s.id, old, true);
        d.wake();
    }
    Ok(view(d, f, host.as_ref()))
}

/// A chat was removed. Its copy goes too if the folder has all of its work;
/// otherwise it stays in the project's list.
pub(crate) fn left(d: &Daemon, c: ChatCopy, box_name: Option<String>) {
    if !c.is_ready() || users(d, &c.id).is_ok_and(|u| !u.is_empty()) {
        return;
    }
    let d = d.clone();
    tokio::spawn(async move {
        let Ok(host) = host_of(&d, box_name.as_deref()) else {
            return;
        };
        // Something may be busy with it just now, as an agent that is ending.
        for wait in [0, 5, 20, 60] {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            if users(&d, &c.id).is_ok_and(|u| !u.is_empty()) {
                return;
            }
            let Ok(s) = stand(&d, host.as_ref(), &c.id).await else {
                continue;
            };
            if s.trouble.is_some() {
                continue;
            }
            let empty = s.changed == 0 && s.inside.is_empty() && s.ignored.is_empty();
            if !empty || gone(&d, host.as_ref(), &c.id, false).await.is_ok() {
                return;
            }
        }
    });
}

/// When the service starts: end what the last one left half done.
pub(crate) fn recover(d: &Daemon) {
    let Ok(mine) = d.db(|s| s.review_home()) else {
        return;
    };
    let shelf = snapshots::shelf(d);
    tokio::task::spawn_blocking(move || copy::tidy(&shelf, &mine));
}

/// Name and folder of the copies on box `name`, for the ports of what runs in
/// them: `shop-fix-login.localhost`.
pub(crate) fn on(d: &Daemon, name: &str) -> Vec<(String, String)> {
    let known = d.db(|s| Ok((s.projects()?, s.sessions()?)));
    let (projects, sessions) = known.unwrap_or_default();
    let one = |s: Session| {
        let c = s.copy.filter(ChatCopy::is_ready)?;
        let p = projects.iter().find(|p| p.id == s.project_id)?;
        let here = p.box_name.as_deref() == Some(name);
        let end = c.branch.rsplit('/').next().unwrap_or_default();
        here.then(|| (format!("{} {end}", p.name), c.path))
    };
    sessions.into_iter().filter_map(one).collect()
}
