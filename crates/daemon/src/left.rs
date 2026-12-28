//! What an agent left running after its answer: a dev server, mostly. The
//! answer is over then, and the server goes on until somebody stops it. Its
//! agent has to stay for that (`warm.rs`), whatever else is short.
//!
//! It is noted with the chat, so that a service which starts after a crash
//! knows of an agent that is still at it: two must never write one session.
//! The same for the agents of crews, from their start on.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use mellifer_core::asks::NOTE;
use mellifer_core::attention::clean_line;
use mellifer_core::{Author, Id, SessionKind};
use serde::{Deserialize, Serialize};

use crate::chats::{Held, live};
use crate::{Daemon, Error, Result, warm};

/// What the chats have running, by chat.
#[derive(Default)]
pub(crate) struct Running(
    Mutex<HashMap<Id, Running1>>,
    /// Chats with an agent from before that isn't certainly gone.
    Mutex<HashMap<Id, Process>>,
);

struct Running1 {
    what: Vec<String>,
    box_name: Option<String>,
}

impl Running {
    fn all(&self) -> MutexGuard<'_, HashMap<Id, Running1>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn unsure(&self) -> MutexGuard<'_, HashMap<Id, Process>> {
        self.1.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// In the same place as [`Held`]: an agent on this computer that stays for
/// what it left running.
#[derive(Serialize, Deserialize)]
struct Stays {
    #[serde(flatten)]
    agent: Process,
}

/// The commands that chat `id` has running, for the screen.
pub(crate) fn of(d: &Daemon, id: Id) -> Vec<String> {
    d.inner
        .running
        .all()
        .get(&id)
        .map_or_else(Vec::new, |r| r.what.clone())
}

/// Chats with something running on box `name`.
pub(crate) fn on_box(d: &Daemon, name: &str) -> u32 {
    let all = d.inner.running.all();
    let there = all.values().filter(|r| r.box_name.as_deref() == Some(name));
    there.count() as u32
}

/// Chat `id` has `what` running now.
pub(crate) fn set(d: &Daemon, id: Id, what: &[String], box_name: Option<&str>) {
    let what: Vec<String> = what.iter().map(|w| clean_line(w)).collect();
    let mut all = d.inner.running.all();
    if all.get(&id).map_or(&[][..], |r| &r.what) == what {
        return;
    }
    if what.is_empty() {
        all.remove(&id);
    } else {
        let box_name = box_name.map(str::to_string);
        all.insert(id, Running1 { what, box_name });
    }
    drop(all);
    d.wake();
}

/// Say in the chat that what it had running is over. `why` is a sentence
/// about `{it}`, with a full stop.
pub(crate) fn ended(d: &Daemon, id: Id, why: &str) {
    let what = of(d, id);
    set(d, id, &[], None);
    if what.is_empty() {
        return;
    }
    let what: Vec<&str> = what.iter().map(String::as_str).collect();
    let text = format!("Not running any more: {}. {why}", what.join(", "));
    let e = serde_json::json!({"type": NOTE, "text": text}).to_string();
    // A chat that is deleted has nobody left to tell.
    let _ = crate::chats::keep(d, id, &e, 0.0, false);
}

pub(crate) fn name(kind: SessionKind) -> &'static str {
    match kind {
        SessionKind::Codex => "Codex",
        _ => "Claude",
    }
}

// ---- what a later service has to know ----

/// The agent of chat `id` rests, or not any more.
pub(crate) fn rests(d: &Daemon, id: Id, rests: bool) {
    // As `stop` does: nobody else may change it in between.
    let _chats = live(d);
    let r = d.db(|s| {
        let held = s.held_by(id)?;
        let held = held.and_then(|h| serde_json::from_str::<Held>(&h).ok());
        let Some(mut h) = held else { return Ok(()) };
        (h.rest, h.stopped) = (rests, false);
        s.set_held(id, serde_json::to_string(&h).ok().as_deref())
    });
    if let Err(e) = r {
        eprintln!("melliferd: chat {id}: {e}");
    }
}

/// The same for one on this computer, which doesn't outlive the service
/// unless that crashes.
pub(crate) fn stays(d: &Daemon, id: Id, pid: u32) {
    let s = Stays {
        agent: Process::of(pid),
    };
    let s = serde_json::to_string(&s).unwrap_or_default();
    let _ = d.db(|db| db.set_held(id, Some(&s)));
}

/// Whether `held` is only about an agent that rests.
pub(crate) fn is_rest(held: &str) -> bool {
    serde_json::from_str::<Held>(held).map_or_else(
        |_| serde_json::from_str::<Stays>(held).is_ok(),
        |held| held.rest,
    )
}

/// The agent of chat `id` is gone.
pub(crate) fn forget(d: &Daemon, id: Id) {
    let _chats = live(d);
    let _ = d.db(|s| {
        if s.held_by(id)?.is_some_and(|h| is_rest(&h)) {
            s.set_held(id, None)?;
        }
        Ok(())
    });
}

/// `held` is about an agent on this computer that a service left when it
/// crashed. End it. False: it is about something else.
pub(crate) fn clear_away(d: &Daemon, id: Id, held: &str) -> bool {
    let Ok(s) = serde_json::from_str::<Stays>(held) else {
        return false;
    };
    let d = d.clone();
    // Nothing goes to the chat's agent before it is gone.
    let leaving = warm::Leaving::new(&d, id);
    tokio::spawn(async move {
        if s.agent.end().await {
            forget(&d, id);
        } else {
            eprintln!("melliferd: chat {id}: {}", s.agent.unsure());
            d.inner.running.unsure().insert(id, s.agent);
        }
        drop(leaving);
    });
    true
}

/// The agent of chat `id` answers on this computer as `pid`, or not any more.
pub(crate) fn chat_agent(d: &Daemon, id: Id, pid: Option<u32>) {
    let p = pid.map(|p| serde_json::to_string(&Process::of(p)).unwrap_or_default());
    if let Err(e) = d.db(|s| s.set_session_agent(id, p.as_deref())) {
        eprintln!("melliferd: chat {id}: {e}");
    }
}

/// When the service starts: end the agents that were in the middle of an
/// answer when the one before crashed, and say so in their chats.
pub(crate) fn clear_chats(d: &Daemon) {
    const CUT: &str = "Mellifer’s background service ended in the middle of this answer.";
    for id in d.db(|s| s.sessions_with_agent()).unwrap_or_default() {
        let p = d.db(|s| s.session_agent(id)).ok().flatten();
        let p = p.and_then(|p| serde_json::from_str::<Process>(&p).ok());
        let text = match p.as_ref().map(|p| (p.is(), p)) {
            // The chat says already that the answer was cut off.
            None | Some((Is::Gone, _)) => {
                chat_agent(d, id, None);
                continue;
            }
            Some((Is::There, _)) => format!(
                "{CUT} The agent was still at work and was told to stop. What it did until then \
                 stays, so look at what changed. Write “go on” and it goes on from there."
            ),
            Some((Is::Unsure, p)) => format!("{CUT} It can’t go on yet: {}.", p.unsure()),
        };
        let e = serde_json::json!({"type": NOTE, "text": text}).to_string();
        let _ = crate::chats::keep(d, id, &e, 0.0, false);
        let leaving = warm::Leaving::new(d, id);
        let d = d.clone();
        tokio::spawn(async move {
            if let Err(e) = chat_is_free(&d, id).await {
                eprintln!("melliferd: chat {id}: {e}");
            }
            drop(leaving);
        });
    }
}

/// Before an agent starts in chat `id`: one from before a crash may be in its
/// session still. Ends it if it is certainly ours.
pub(crate) async fn chat_is_free(d: &Daemon, id: Id) -> Result<()> {
    if let Some(p) = d.db(|s| s.session_agent(id))? {
        still_there(&p).await?;
        chat_agent(d, id, None);
    }
    let Some(p) = d.inner.running.unsure().get(&id).cloned() else {
        return Ok(());
    };
    if p.is() != Is::Gone {
        return Err(Error::StillThere(p.unsure()));
    }
    d.inner.running.unsure().remove(&id);
    forget(d, id);
    Ok(())
}

// ---- which process it is ----

/// An agent on this computer, noted so that a later service knows it again.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Process {
    #[serde(rename = "left_pid")]
    pid: u32,
    /// For the user. It isn't compared: some give themselves another one.
    #[serde(rename = "left_name")]
    name: String,
    /// See [`mellifer_sys::born`].
    #[serde(default, rename = "left_born")]
    born: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Is {
    There,
    Gone,
    /// There is a process with its number, and it can't be told whose it is.
    Unsure,
}

impl Process {
    fn of(pid: u32) -> Process {
        Process {
            pid,
            name: mellifer_sys::program_name(pid).unwrap_or_default(),
            born: mellifer_sys::born(pid).ok().flatten(),
        }
    }

    fn is(&self) -> Is {
        match (mellifer_sys::born(self.pid), &self.born) {
            (Ok(None), _) => Is::Gone,
            (Ok(Some(now)), Some(was)) if now == *was => Is::There,
            // The number is another program's by now.
            (Ok(Some(_)), Some(_)) => Is::Gone,
            _ => Is::Unsure,
        }
    }

    /// End it with what it started. False: it isn't certain that it is gone.
    async fn end(&self) -> bool {
        for n in 0..125 {
            match self.is() {
                Is::Gone => {
                    // Whatever it left behind.
                    if n > 0 {
                        let _ = mellifer_sys::interrupt_group(self.pid);
                    }
                    return true;
                }
                Is::Unsure => return false,
                // A second Ctrl-C hurries one that takes its time.
                Is::There if n == 0 || n == 50 => {
                    let _ = mellifer_sys::interrupt_group(self.pid);
                }
                // It did nothing and hears nothing.
                Is::There if n == 100 => mellifer_sys::end_group(self.pid),
                Is::There => {}
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        self.is() == Is::Gone
    }

    fn unsure(&self) -> String {
        let name = clean_line(&self.name);
        let name = if name.is_empty() { "an agent" } else { &name };
        format!(
            "an agent from before Mellifer’s last start may still be at work ({name}, process \
             {}). End that process or restart the computer first",
            self.pid
        )
    }
}

// ---- the agents of crews ----

/// The agent of run `id` works on this computer as `pid`, or not any more.
pub(crate) fn run_agent(d: &Daemon, id: Id, pid: Option<u32>) -> Result<()> {
    let p = pid.map(|p| serde_json::to_string(&Process::of(p)).unwrap_or_default());
    d.db(|s| s.set_run_agent(id, p.as_deref()))
}

/// When the service starts, before any task goes on: end what the crews of one
/// that crashed left. What isn't certain is said and stays.
pub(crate) async fn clear_runs(d: &Daemon) {
    let runs = d.db(|s| s.runs_with_agent()).unwrap_or_default();
    let mut all = tokio::task::JoinSet::new();
    for r in runs {
        let d = d.clone();
        all.spawn(async move {
            let Err(e) = run_is_free(&d, r.id).await else {
                return;
            };
            eprintln!("melliferd: task {}: {e}", r.id);
            let text = format!("Task #{} {} can’t go on yet: {e}.", r.id, r.title);
            let _ = d.db(|s| s.add_checkin(r.crew_id, r.goal_id, Author::Crew, &text));
        });
    }
    while all.join_next().await.is_some() {}
}

/// Before an agent starts for run `id`: the one it had before is gone.
pub(crate) async fn run_is_free(d: &Daemon, id: Id) -> Result<()> {
    let Some(p) = d.db(|s| s.run_agent(id))? else {
        return Ok(());
    };
    still_there(&p).await?;
    run_agent(d, id, None)
}

/// End the agent that the note `p` is about. An error: it may be there still.
async fn still_there(p: &str) -> Result<()> {
    match serde_json::from_str::<Process>(p) {
        Ok(p) if !p.end().await => Err(Error::StillThere(p.unsure())),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sleeper() -> std::process::Child {
        let mut c = std::process::Command::new(if cfg!(windows) { "ping" } else { "sleep" });
        match cfg!(windows) {
            true => c.args(["-n", "60", "127.0.0.1"]),
            false => c.arg("60"),
        };
        mellifer_sys::isolate(&mut c);
        c.stdout(std::process::Stdio::null()).spawn().unwrap()
    }

    /// A number can be given out again. Only what is certain is touched.
    #[tokio::test]
    async fn another_program_with_its_number_is_left_alone() {
        let mut c = sleeper();
        let p = Process::of(c.id());
        assert_eq!(p.is(), Is::There);
        // Noted by a version that knew only the name.
        let old = format!(r#"{{"left_pid":{},"left_name":"{}"}}"#, p.pid, p.name);
        let old: Process = serde_json::from_str(&old).unwrap();
        assert_eq!(old.is(), Is::Unsure);
        assert!(!old.end().await);
        let other = Process {
            born: Some("another time".into()),
            ..p.clone()
        };
        assert_eq!(other.is(), Is::Gone);
        assert!(other.end().await);
        assert!(c.try_wait().unwrap().is_none(), "nobody ended it");
        c.kill().unwrap();
        c.wait().unwrap();
        assert_eq!((p.is(), old.is()), (Is::Gone, Is::Gone));
        // As it is kept with a chat.
        let held = serde_json::to_string(&Stays { agent: p }).unwrap();
        assert!(is_rest(&held), "{held}");
    }

    #[tokio::test]
    async fn a_chat_waits_until_it_is_certain() {
        let (_dir, d) = crate::exec::tests::daemon();
        let mut c = sleeper();
        let held = format!(r#"{{"left_pid":{},"left_name":"claude"}}"#, c.id());
        assert!(clear_away(&d, 7, &held));
        warm::gone(&d, 7).await;
        let no = chat_is_free(&d, 7).await.unwrap_err().to_string();
        assert!(no.contains(&format!("claude, process {}", c.id())), "{no}");
        assert!(c.try_wait().unwrap().is_none(), "nobody ended it");
        c.kill().unwrap();
        c.wait().unwrap();
        chat_is_free(&d, 7).await.unwrap();
        chat_is_free(&d, 7).await.unwrap();
    }
}
