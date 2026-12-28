//! Stop frees a chat here within seconds, whatever the connection to its box
//! does. A box that didn't hear of it is told when it can be reached: by this
//! service or a later one, and before the chat's next message goes there.
//! Two agents must never write one session.

use std::collections::HashSet;
use std::future::Future;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use mellifer_core::asks::NOTE;
use mellifer_core::{Id, Project};
use mellifer_keep::link;
use mellifer_store::stops::BoxStop;
use tokio::time::Instant;

use crate::acp::Ended;
use crate::chats::{Held, live};
use crate::{Daemon, Error, Result, boxes};

/// How long the agent on a box gets to end by itself, so that its last words
/// still come.
const HEARS: Duration = Duration::from_secs(6);
/// The same while there is no connection: nothing will come.
const AWAY: Duration = Duration::from_secs(1);
/// For what is left to do here once its ssh is gone.
const TIDY: Duration = Duration::from_secs(3);
/// One try to tell the box. [`link::end_script`] waits for up to 15 s there.
const ONE_TRY: Duration = Duration::from_secs(45);
/// Nothing runs on a box unheard for longer than its helper keeps its log.
const FORGET: i64 = 14 * 86_400;

/// Answers that were told to end more than once and go on.
#[derive(Default)]
pub(crate) struct Late(Mutex<HashSet<String>>);

impl Late {
    fn deaf(&self) -> MutexGuard<'_, HashSet<String>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Comes when chat `id` was stopped, and its box takes too long over it.
async fn overdue(d: &Daemon, id: Id) {
    let mut since = None;
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let away = live(d).get(&id).and_then(|l| l.stops_on_box());
        let Some(away) = away else {
            since = None;
            continue;
        };
        let since: &mut Instant = since.get_or_insert_with(Instant::now);
        if since.elapsed() >= if away { AWAY } else { HEARS } {
            return;
        }
    }
}

/// `turn` of chat `id`, or as much of it as there is when the user stops it
/// and the box doesn't end it: the chat is free then.
pub(crate) async fn or_stopped(
    d: &Daemon,
    id: Id,
    turn: impl Future<Output = Result<Ended>>,
) -> Result<Ended> {
    tokio::pin!(turn);
    tokio::select! {
        r = &mut turn => return r,
        () = overdue(d, id) => {}
    }
    if let Err(e) = tell_later(d, id) {
        eprintln!("melliferd: chat {id}: {e}");
    }
    let pid = live(d)
        .get(&id)
        .and_then(|l| Some(l.stopper.as_ref()?.pid()));
    let cfg = d.config();
    let ours = cfg.box_link.as_ref().unwrap_or(&cfg.ssh_bin);
    let ours = ours.file_stem().unwrap_or_default().to_string_lossy();
    // Its number can be somebody else's already.
    if let Some(pid) = pid.filter(|p| mellifer_sys::runs(*p, &ours)) {
        // The connection and its ssh. The agent is on the box.
        let _ = tokio::task::spawn_blocking(move || mellifer_sys::end_group(pid)).await;
    }
    let _ = tokio::time::timeout(TIDY, &mut turn).await;
    Ok(Ended::Well)
}

/// Note that the answer of chat `id` is to end on its box, and see to it.
fn tell_later(d: &Daemon, id: Id) -> Result<()> {
    // As `stop` does: nobody else may change it in between.
    let mut chats = live(d);
    let Some(l) = chats.get_mut(&id) else {
        return Ok(());
    };
    let held = d.db(|s| s.held_by(id))?;
    let held = held.and_then(|h| serde_json::from_str::<Held>(&h).ok());
    let (Some(held), Some(name)) = (held, l.box_name.clone()) else {
        // Nothing went to the box yet.
        return Ok(());
    };
    let say = !l.unsent && !l.makes_room;
    d.db(|s| {
        s.add_box_stop(held.name(), &name, id)?;
        s.set_held(id, None)?;
        if say {
            let text = format!("Stopped here. {name} hears of it when it can be reached.");
            let e = serde_json::json!({"type": NOTE, "text": text}).to_string();
            s.append_session_event(id, &e, 0.0)?;
        }
        Ok(())
    })?;
    drop(chats);
    for s in d.db(|s| s.box_stops())? {
        if s.name == held.name() {
            tell(d, s);
        }
    }
    Ok(())
}

/// When the service starts: what the one before couldn't say.
pub(crate) fn resume(d: &Daemon) {
    for s in d.db(|s| s.box_stops()).unwrap_or_default() {
        tell(d, s);
    }
}

fn tell(d: &Daemon, s: BoxStop) {
    let d = d.clone();
    tokio::spawn(async move {
        let (mut wait, mut deaf) = (Duration::from_secs(1), 0);
        while mellifer_store::now() - s.at < FORGET {
            // A box that was removed has nobody left to tell.
            let Ok(host) = d.db(|db| db.box_named(&s.box_name)) else {
                break;
            };
            let out = boxes::ssh_sh(&d, &host, &link::end_script(&s.name), ONE_TRY).await;
            match out.code {
                Some(0) => break,
                Some(3) => deaf += 1,
                _ => {}
            }
            if deaf == 2 {
                d.inner.late.deaf().insert(s.name.clone());
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(Duration::from_secs(20));
        }
        d.inner.late.deaf().remove(&s.name);
        if let Err(e) = d.db(|db| db.forget_box_stop(&s.name)) {
            eprintln!("melliferd: chat {}: {e}", s.session);
        }
        d.wake();
    });
}

/// Before a message goes to a new agent of chat `id` on a box: the one that
/// was stopped is gone there. False: this message is stopped too.
pub(crate) async fn told(d: &Daemon, id: Id, project: &Project) -> Result<bool> {
    let Some(name) = &project.box_name else {
        return Ok(true);
    };
    for n in 0.. {
        let all = d.db(|s| s.box_stops())?;
        let Some(s) = all.iter().find(|s| s.session == id) else {
            break;
        };
        if d.inner.late.deaf().contains(&s.name) {
            return Err(Error::Invalid(format!(
                "the answer you stopped is still at work on {name} and doesn’t end. End its \
                 agent there first"
            )));
        }
        // Mostly it is over in a moment.
        match live(d).get_mut(&id) {
            Some(l) if l.is_off() => return Ok(false),
            Some(l) => l.unsent = n > 5,
            None => return Ok(false),
        }
        if n == 6 {
            d.wake();
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    if let Some(l) = live(d).get_mut(&id) {
        l.unsent = false;
    }
    Ok(true)
}
