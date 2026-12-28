//! One answer of an agent that speaks the Agent Client Protocol, and its
//! questions: the chat's mode answers those it was chosen for, everything
//! else waits for the user. There is no other yes.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mellifer_core::asks::{ANSWERED, ASKED, Means, NOTE, Question, Rule, rule};
use mellifer_core::remote::{Remote, printable, shell_quote};
use mellifer_core::session::Media;
use mellifer_core::{AgentInfo, BoxHost, Id, Project, Session, turn_cost};
use mellifer_runner_acp::{Ask, End, Event, Handle, OnSend, RunConfig};
use serde_json::{Value, json};

use crate::chats::{Held, begins, keep, link_event, live, set_stopper, track, write_on};
use crate::{Daemon, Error, Result, Stopper, agents, boxes};

/// The tracker's word for a chat that waits for the user.
pub(crate) const YOU: &str = "your answer";

pub(crate) struct Turn<'a> {
    pub agent: AgentInfo,
    pub session: &'a Session,
    pub project: &'a Project,
    pub text: String,
    pub media: Vec<Media>,
    pub instructions: Option<String>,
    pub remote: Option<Remote>,
    /// Nothing of this answer is stored before this event.
    pub after: i64,
    /// What an earlier daemon stored and sent of it.
    pub stored: HashSet<String>,
    pub sent: Vec<String>,
}

pub(crate) enum Ended {
    Well,
    /// The agent's session isn't there any more. Nothing was sent.
    Gone,
    /// Stopped before the agent got the message.
    NotBegun,
}

fn bad(e: impl ToString) -> Error {
    Error::Invalid(printable(&e.to_string(), 2000))
}

pub(crate) async fn turn(d: &Daemon, mut t: Turn<'_>) -> Result<Ended> {
    let id = t.session.id;
    let on = t.project.box_name.as_deref();
    let host = on.map(|n| d.db(|s| s.box_named(n))).transpose()?;
    let cwd = PathBuf::from(&t.project.path);
    let mut cfg = RunConfig::new(t.agent.id, t.agent.command.clone(), cwd);
    cfg.port = t.session.port;
    cfg.name = t.agent.name.clone();
    cfg.prompt = Some(std::mem::take(&mut t.text));
    cfg.media = std::mem::take(&mut t.media);
    cfg.instructions = t.instructions.take();
    cfg.resume = t.session.agent_session.clone();
    cfg.model = t.session.options.model.clone();
    cfg.effort = t.session.options.effort.clone();
    cfg.mode = t.session.options.mode;
    cfg.tag = t.after.to_string();
    cfg.sent = std::mem::take(&mut t.sent);
    if t.remote.as_ref().is_some_and(|r| r.link.is_some()) {
        let d = d.clone();
        cfg.on_send = Some(OnSend(Arc::new(move |l| note_sent(&d, id, l))));
    }
    cfg.remote = t.remote.take();
    // Questions and answers that were stored before.
    let ids = |of: &str, key: &str| -> HashSet<String> {
        let all = t.stored.iter();
        let all = all.filter_map(|e| serde_json::from_str::<Value>(e).ok());
        all.filter(|e| e["type"] == of)
            .filter_map(|e| e[key].as_str().map(str::to_string))
            .collect()
    };
    let asked = ids(ASKED, "id");

    if !begins(d, id, cfg.remote.as_ref()) {
        return Ok(Ended::NotBegun);
    }
    let mut run = crate::gate::acp(d, &cfg).await?;
    let handle = run.handle();
    set_stopper(d, id, Stopper::Acp(handle.clone()));
    while let Some(ev) = run.next().await.map_err(bad)? {
        match ev {
            Event::Session { id: theirs, .. } => {
                if run.about().goes_on() {
                    d.db(|s| s.set_agent_session(id, &theirs))?;
                }
                agents::note(d, t.agent.id, on, run.about(), false);
            }
            Event::Text(text) => write_on(d, id, &text),
            Event::Doing(v) => track(d, id, &v.to_string()),
            Event::Link(v) => {
                link_event(d, id, &v);
            }
            Event::Keep(v) => {
                let raw = v.to_string();
                track(d, id, &raw);
                let whole = v["type"] == "assistant";
                if t.stored.contains(&raw) {
                    if let Some(l) = live(d).get_mut(&id).filter(|_| whole) {
                        l.partial.clear();
                    }
                    continue;
                }
                let cost = match v["total_cost_usd"].as_f64() {
                    Some(c) => {
                        let theirs = v["session_id"].as_str().unwrap_or_default();
                        turn_cost(c, d.db(|s| s.agent_session_total(id, theirs))?)
                    }
                    None => 0.0,
                };
                keep(d, id, &raw, cost, whole)?;
            }
            Event::Note(text) => {
                let e = json!({"type": NOTE, "text": text}).to_string();
                let before = d.db(|s| s.session_events(id, 0, u32::MAX))?;
                if !before.iter().any(|b| b.json == e) {
                    keep(d, id, &e, 0.0, false)?;
                }
            }
            Event::Ask(ask) => {
                let known = asked.contains(&ask.question.id);
                question(d, &t, host.as_ref(), &handle, *ask, known).await?;
            }
            Event::Settled(q) => settle(d, id, &q)?,
        }
    }
    let out = run.wait().await.map_err(bad)?;
    // Whatever it left behind.
    handle.stop_group();
    agents::note(d, t.agent.id, on, &out.about, out.end == End::Done);
    if out.gone {
        return Ok(Ended::Gone);
    }
    match out.end {
        End::Done => Ok(Ended::Well),
        End::Failed(e) => Err(bad(e)),
        End::Stopped | End::None => Err(bad(format!("{} stopped without an answer", t.agent.name))),
    }
}

/// Before the box gets a line: a later daemon sends the same ones.
pub(crate) fn note_sent(d: &Daemon, id: Id, line: &str) {
    // As `stop` does: nobody else may change it in between.
    let _chats = live(d);
    let r = d.db(|s| {
        let held = s.held_by(id)?;
        let held = held.and_then(|h| serde_json::from_str::<Held>(&h).ok());
        let Some(mut h) = held else { return Ok(()) };
        h.sent.push(line.into());
        s.set_held(id, serde_json::to_string(&h).ok().as_deref())
    });
    if let Err(e) = r {
        eprintln!("melliferd: chat {id}: {e}");
    }
}

pub(crate) fn answered(
    q: &str,
    choice: Option<&str>,
    name: &str,
    means: Means,
    by: &str,
) -> String {
    json!({"type": ANSWERED, "question": q, "choice": choice, "name": name, "means": means,
        "by": by})
    .to_string()
}

async fn question(
    d: &Daemon,
    t: &Turn<'_>,
    host: Option<&BoxHost>,
    handle: &Handle,
    ask: Ask,
    known: bool,
) -> Result<()> {
    let id = t.session.id;
    let mut q = ask.question;
    let safe = match host {
        None => {
            let root = Path::new(&t.project.path);
            ask.paths.iter().all(|p| is_inside(root, p))
        }
        Some(h) => are_inside(d, h, &t.project.path, &ask.paths).await,
    };
    q.outside = !ask.paths.is_empty() && !safe;
    q.session = id;
    q.folder = mellifer_runner_acp::clean::exact(&t.project.path, 4000);
    q.machine = t.project.box_name.clone().unwrap_or_default();
    let inside = ask.plain && safe && !ask.paths.is_empty();
    let rule = rule(t.session.options.mode, q.kind, inside, &q.choices);
    if let Rule::Yes(c) = &rule {
        // The tool call itself is in the feed.
        handle.answer(&q.id, Some(c));
        return Ok(());
    }
    let mut e = serde_json::to_value(&q).unwrap_or_default();
    e["type"] = json!(ASKED);
    if !known {
        keep(d, id, &e.to_string(), 0.0, false)?;
    }
    if let Rule::No(c) = &rule {
        handle.answer(&q.id, c.as_deref());
        let name = q.choices.iter().find(|x| Some(&x.id) == c.as_ref());
        let name = name.map_or("Plan only", |x| x.name.as_str());
        let e = answered(&q.id, c.as_deref(), name, Means::No, "mode");
        return keep(d, id, &e, 0.0, false);
    }
    q.chat = d.db(|s| s.session(id))?.title;
    q.at = mellifer_store::now();
    if let Some(l) = live(d).get_mut(&id) {
        l.questions.push(q);
        l.now.waits(Some(YOU));
    }
    d.wake();
    Ok(())
}

/// Take a question away. Under the lock of the chats, so it has one answer.
fn take(d: &Daemon, id: Id, q: &str, choice: Option<&str>) -> Result<Option<(Question, Handle)>> {
    let mut chats = live(d);
    let Some(l) = chats.get_mut(&id) else {
        return Ok(None);
    };
    let Some(at) = l.questions.iter().position(|x| x.id == q) else {
        return Ok(None);
    };
    let Some(Stopper::Acp(h)) = l.stopper.clone() else {
        return Ok(None);
    };
    if choice.is_some_and(|c| !l.questions[at].takes(c)) {
        return Err(Error::Invalid("the agent didn't offer this answer".into()));
    }
    let q = l.questions.remove(at);
    if l.questions.is_empty() {
        l.now.waits(None);
    }
    Ok(Some((q, h)))
}

/// The user's answer to a question of any agent, without a reason.
pub(crate) fn answer(d: &Daemon, id: Id, question: &str, choice: &str) -> Result<bool> {
    let p = mellifer_protocol::agents::AnswerParams {
        id,
        goal: None,
        question: question.into(),
        choice: choice.into(),
        reason: String::new(),
        by: String::new(),
    };
    crate::asks::answer(d, &p)
}

/// The same for an agent of the protocol; `asks::answer` sorts them out.
pub(crate) fn answer_agent(d: &Daemon, id: Id, question: &str, choice: &str) -> Result<bool> {
    let Some((q, handle)) = take(d, id, question, Some(choice))? else {
        return Err(Error::Invalid(
            "the agent doesn't wait for this answer any more".into(),
        ));
    };
    let c = q.choices.iter().find(|c| c.id == choice);
    let (name, means) = c.map_or(("", Means::Unclear), |c| (c.name.as_str(), c.means));
    let e = answered(&q.id, Some(choice), name, means, "you");
    keep(d, id, &e, 0.0, false)?;
    handle.answer(&q.id, Some(choice));
    d.wake();
    Ok(true)
}

/// It needs no answer any more: stopped, or taken back by the agent.
fn settle(d: &Daemon, id: Id, question: &str) -> Result<()> {
    if let Some((q, _)) = take(d, id, question, None)? {
        let e = answered(&q.id, None, "", Means::Unclear, "stop");
        keep(d, id, &e, 0.0, false)?;
        d.wake();
    }
    Ok(())
}

/// Every question that waits for the user, oldest first.
pub(crate) fn questions(d: &Daemon) -> Vec<Question> {
    let chats = live(d);
    let mut all: Vec<_> = chats.values().flat_map(|l| l.questions.clone()).collect();
    drop(chats);
    all.extend(crate::gate::questions(d));
    all.sort_by_key(|q| (q.at, q.session));
    all
}

/// A name in a path that nothing special is behind: no hidden file (git's
/// own folder, `.env`), no `~` that may mean the home folder, no Windows
/// stream (`a:b`), no name Windows changes.
fn is_plain(name: &str) -> bool {
    !name.starts_with(['.', '~'])
        && !name.contains(|c: char| c == ':' || c.is_control())
        && !name.ends_with(['.', ' '])
}

/// The path's part below `root`, when nothing in it leads elsewhere by name.
fn below(root: &Path, path: &Path) -> Option<PathBuf> {
    let rest = match path.is_absolute() {
        true => path.strip_prefix(root).ok()?,
        false => path,
    };
    let plain = |c: Component| matches!(c, Component::Normal(n) if is_plain(&n.to_string_lossy()));
    (rest.components().next().is_some() && rest.components().all(plain)).then(|| rest.into())
}

/// Whether `path` is a file of the project once every link in it is followed.
pub(crate) fn is_inside(root: &Path, path: &str) -> bool {
    let path = path.strip_prefix("file://").unwrap_or(path);
    let Ok(real) = mellifer_sys::canonicalize(root) else {
        return false;
    };
    let path = Path::new(path);
    let Some(rest) = below(root, path).or_else(|| below(&real, path)) else {
        return false;
    };
    // The nearest part that is there: the rest will be made.
    let full = real.join(rest);
    let there = full.ancestors().find(|p| p.symlink_metadata().is_ok());
    let Some(at) = there.and_then(|p| mellifer_sys::canonicalize(p).ok()) else {
        return false;
    };
    at == real || below(&real, &at).is_some_and(|_| at.starts_with(&real))
}

/// The same on a box, all of them at once. `false` when it can't be told.
pub(crate) async fn are_inside(d: &Daemon, host: &BoxHost, root: &str, paths: &[String]) -> bool {
    let mut script = format!(
        "cd -- {} && printf 'root %s\\n' \"$(pwd -P)\"",
        shell_quote(root)
    );
    let unix = |p: &str| p.split('/').all(|c| c.is_empty() || is_plain(c));
    let rest = |root: &str, p: &str| -> Option<String> {
        let r = match p.starts_with('/') {
            true => p.strip_prefix(root)?.strip_prefix('/')?,
            false => p,
        };
        (!r.is_empty() && unix(r)).then(|| r.to_string())
    };
    if paths.is_empty() || paths.len() > 50 {
        return false;
    }
    for p in paths {
        let p = p.strip_prefix("file://").unwrap_or(p);
        let Some(r) = rest(root.trim_end_matches('/'), p) else {
            return false;
        };
        // The nearest part that is there. A link at the end is followed by
        // nobody: it is asked about.
        script.push_str(&format!(
            "; p=./{}; while [ ! -e \"$p\" ] && [ ! -L \"$p\" ]; do p=$(dirname -- \"$p\"); done; \
             if [ -L \"$p\" ]; then echo link; elif [ -d \"$p\" ]; then \
             printf 'at %s\\n' \"$(cd -- \"$p\" && pwd -P)\"; else \
             printf 'at %s\\n' \"$(cd -- \"$(dirname -- \"$p\")\" && pwd -P)\"; fi",
            shell_quote(&r)
        ));
    }
    let out = boxes::ssh_sh(d, host, &script, Duration::from_secs(10)).await;
    let line = |l: &str, tag: &str| l.strip_prefix(tag).map(str::to_string);
    let real = out.stdout.lines().find_map(|l| line(l, "root "));
    let Some(real) = real.filter(|r| out.ok() && r.starts_with('/')) else {
        return false;
    };
    let at: Vec<_> = out.stdout.lines().filter_map(|l| line(l, "at ")).collect();
    let good = |p: &String| *p == real || rest(&real, p).is_some();
    at.len() == paths.len() && at.iter().all(good)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(to: &Path, at: &Path) -> bool {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(to, at).is_ok();
        // Windows wants a right for links that not everybody has.
        #[cfg(windows)]
        return std::os::windows::fs::symlink_dir(to, at).is_ok();
    }

    #[test]
    fn only_files_of_the_project_are_inside() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("p");
        for dir in ["src", ".git"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("src/a.rs"), "").unwrap();
        std::fs::create_dir(t.path().join("p2")).unwrap();
        let full = |p: &str| root.join(p).to_string_lossy().into_owned();
        for yes in ["src/a.rs", "src/new/b.rs", "c.txt"] {
            assert!(is_inside(&root, yes), "{yes}");
            assert!(is_inside(&root, &full(yes)), "{yes}");
        }
        let out = |p: &str| t.path().join(p).to_string_lossy().into_owned();
        for no in [
            "",
            ".",
            "../x",
            "src/../../x",
            "src/../a",
            ".git/config",
            ".env",
            "src/.npmrc",
            "a.txt:stream",
            "a.",
            "~/x",
            "a\0",
            &full(""),
            &full("../p2/x"),
            &out("p2/x"),
            &out("x"),
        ] {
            assert!(!is_inside(&root, no), "{no:?}");
        }
        if link(&t.path().join("p2"), &root.join("away")) {
            assert!(!is_inside(&root, "away/x"));
            link(&root.join(".git"), &root.join("g"));
            assert!(!is_inside(&root, "g/hooks"));
            link(&t.path().join("nothing"), &root.join("dangling"));
            assert!(!is_inside(&root, "dangling"));
        }
        assert!(!is_inside(&t.path().join("gone"), "x"));
    }
}
