//! Stopping the service for an update without ending anybody's work.
//!
//! What runs on boxes goes on there by itself. On this computer agents are
//! children of the service and stop with it, as if the user had stopped them:
//! their sessions keep what was said and done. What has to go on is noted
//! before that, and the next service, of whatever version, tells it to: chats
//! as if a usage limit had passed (`chats.rs`), tasks of crews by the list in
//! `mellifer.db-go-on`.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use mellifer_core::{Id, RunStatus};
use mellifer_protocol::Busy;

use crate::{Daemon, chats, prove};

pub(crate) fn go_on_later(d: &Daemon) {
    d.inner.go_on.store(true, Ordering::SeqCst);
}

pub(crate) fn busy(d: &Daemon) -> Busy {
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let merging = d.inner.merging.lock().map_or(0, |m| m.len());
    let renting = d.inner.renting.lock().map_or(0, |m| m.len());
    let moving = chats::moving(d);
    let writing = d.inner.writing.count();
    Busy {
        chats: chats::answering_here(d).saturating_sub(count(moving)),
        tasks: count(d.inner.live.lock().map_or(0, |l| l.len())),
        other: count(
            merging + renting + moving + writing + prove::running(d) + d.inner.transfers.running(),
        ),
    }
}

fn file(d: &Daemon) -> PathBuf {
    d.inner.cfg.home.join(mellifer_protocol::GO_ON)
}

/// Before the runs are stopped: which ones.
pub(crate) fn note(d: &Daemon) {
    if !d.inner.go_on.load(Ordering::SeqCst) {
        return;
    }
    let runs: Vec<Id> = d
        .inner
        .live
        .lock()
        .map(|l| {
            // Not those the user stopped a moment ago.
            let own = l.iter().filter(|(_, r)| !r.stop_requested);
            own.map(|(id, _)| *id).collect()
        })
        .unwrap_or_default();
    if runs.is_empty() {
        return;
    }
    let text = serde_json::to_vec(&runs).unwrap_or_default();
    if let Err(e) = std::fs::write(file(d), text) {
        eprintln!("melliferd: the crews' tasks won't go on by themselves: {e}");
    }
}

/// Queue the tasks again that an update stopped. Whatever else happened to
/// them since counts more.
pub(crate) fn resume(d: &Daemon) {
    let Ok(text) = std::fs::read(file(d)) else {
        return;
    };
    let _ = std::fs::remove_file(file(d));
    for id in serde_json::from_slice::<Vec<Id>>(&text).unwrap_or_default() {
        let r = d.db(|s| match s.run(id)?.status {
            RunStatus::Stopped => s.set_run_status(id, RunStatus::Queued, None).map(|_| ()),
            _ => Ok(()),
        });
        if let Err(e) = r {
            eprintln!("melliferd: task {id}: {e}");
        }
    }
    d.wake();
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::{Agent, RunKind};
    use mellifer_store::{NewCrew, NewRun};

    #[test]
    fn only_tasks_an_update_stopped_are_queued_again() {
        let (_dir, d) = crate::exec::tests::daemon();
        let run = |status: RunStatus| {
            d.db(|s| {
                let crew = match s.crew_by_name("web")? {
                    Some(c) => c,
                    None => s.add_crew(&NewCrew::new("web", "/r"))?,
                };
                let r = s.insert_run(&NewRun {
                    crew_id: crew.id,
                    goal_id: None,
                    kind: RunKind::Worker,
                    agent: Agent::Claude,
                    title: "t".into(),
                    prompt: String::new(),
                    attempt: 1,
                    session_id: None,
                })?;
                s.set_run_status(r.id, status, None)?;
                Ok(r.id)
            })
            .unwrap()
        };
        let (cut, done, by_hand) = (
            run(RunStatus::Stopped),
            run(RunStatus::Succeeded),
            run(RunStatus::Stopped),
        );
        let add = |id: Id, stop_requested: bool| {
            let r = crate::LiveRun {
                stop_requested,
                ..Default::default()
            };
            d.inner.live.lock().unwrap().insert(id, r);
        };
        add(cut, false);
        add(done, false);
        add(by_hand, true);
        note(&d);
        assert!(!file(&d).exists(), "nobody asked for it");
        go_on_later(&d);
        note(&d);
        resume(&d);
        let now = |id| d.db(|s| s.run(id)).unwrap().status;
        assert_eq!(now(cut), RunStatus::Queued);
        assert_eq!(now(done), RunStatus::Succeeded);
        assert_eq!(now(by_hand), RunStatus::Stopped);
        assert!(!file(&d).exists());
        // Rubbish in the file stops nothing.
        std::fs::write(file(&d), "[1, 2").unwrap();
        resume(&d);
        assert!(!file(&d).exists());
    }
}
