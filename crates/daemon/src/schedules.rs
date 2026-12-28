//! Prompts sent by the clock. Each time is a new chat in the project.
//!
//! The service must be running. A time that passed while it wasn't (or while
//! the computer slept) is made up for once, however many were missed. A
//! schedule turns itself off after three failures in a row, or when it has
//! spent its limit. While the last time is still being answered, the next one
//! waits for it.

use std::sync::MutexGuard;

use chrono::{DateTime, Datelike, Local, NaiveDateTime, TimeZone};
use mellifer_core::library::{Schedule, When};
use mellifer_core::session::ChatMode;
use mellifer_core::{Id, SessionKind, SessionState, usd};
use mellifer_protocol::library::{SchedulePauseParams, method};
use mellifer_protocol::{ChatMessage, IdParams};
use serde_json::Value;

use crate::api::{R, ok, params};
use crate::{Daemon, Error, Result, chats};

const MOST_FAILURES: u32 = 3;
/// Later than this is worth telling.
const LATE: i64 = 10 * 60;

pub(crate) fn handle(
    d: &Daemon,
    m: &str,
    p: Value,
) -> Option<std::result::Result<Value, mellifer_protocol::RpcError>> {
    let now = mellifer_store::now();
    let r = || -> R {
        match m {
            method::SCHEDULE_SAVE => ok(save(d, params(p)?, now)?),
            method::SCHEDULE_REMOVE => {
                let p: IdParams = params(p)?;
                ok(remove(d, p.id)?)
            }
            method::SCHEDULE_PAUSE => {
                let p: SchedulePauseParams = params(p)?;
                ok(pause(d, p.id, p.paused, now)?)
            }
            _ => {
                let p: IdParams = params(p)?;
                ok(run_now(d, p.id, now)?)
            }
        }
    };
    let mine = [
        method::SCHEDULE_SAVE,
        method::SCHEDULE_REMOVE,
        method::SCHEDULE_PAUSE,
        method::SCHEDULE_RUN,
    ];
    mine.contains(&m).then(r)
}

/// One at a time from reading a schedule to writing it back, or a pause is
/// undone by a start and one time is sent twice.
fn lock(d: &Daemon) -> MutexGuard<'_, ()> {
    d.inner.schedules.lock().unwrap_or_else(|p| p.into_inner())
}

pub(crate) fn local(at: i64) -> DateTime<Local> {
    Local.timestamp_opt(at, 0).earliest().unwrap_or_default()
}

/// A clock time as unix time. One that the change to summer time skips is an
/// hour later; one that comes twice is the first.
fn unix(t: NaiveDateTime) -> Option<i64> {
    let later = t + chrono::Duration::hours(1);
    [t, later]
        .iter()
        .find_map(|t| Local.from_local_datetime(t).earliest())
        .map(|t| t.timestamp())
}

/// The first time after `now`.
pub fn next(when: &When, now: i64) -> Option<i64> {
    match when {
        When::Once { at } => (*at > now).then_some(*at),
        When::Every { minutes } => Some(now + i64::from(*minutes) * 60),
        When::Days { days, minute } => {
            let today = local(now).date_naive();
            (0..=8).find_map(|n| {
                let day = today + chrono::Duration::days(n);
                if !days.contains(&(day.weekday().num_days_from_monday() as u8)) {
                    return None;
                }
                let (h, m) = (u32::from(minute / 60), u32::from(minute % 60));
                unix(day.and_hms_opt(h, m, 0)?).filter(|t| *t > now)
            })
        }
    }
}

/// Add one, or change it. What it did so far stays.
pub fn save(d: &Daemon, new: Schedule, now: i64) -> Result<Schedule> {
    let bad = |e: &str| Err(Error::Invalid(e.into()));
    let mut s = new.clone();
    s.name = s.name.trim().to_string();
    s.prompt = s.prompt.trim().to_string();
    if s.prompt.is_empty() {
        return bad("Say what to send.");
    }
    if s.name.is_empty() {
        s.name = mellifer_core::session::title_from(&s.prompt);
    }
    if !s.kind.is_chat() {
        return bad("A terminal can't be sent a prompt.");
    }
    s.options.check().map_err(Error::Invalid)?;
    if s.options.mode == ChatMode::Ask {
        return bad(
            "Nobody is there to ask when a schedule runs. Choose \"Can edit\" or \"Plan only\".",
        );
    }
    s.when.check().map_err(Error::Invalid)?;
    let agent = crate::agents::of_chat(d, s.kind)?;
    if let Some(c) = s.cap_usd {
        if s.kind == SessionKind::Codex {
            return bad("Codex doesn't say what it costs, so a limit can't work with it.");
        }
        if !agent.can.cap {
            return bad(&format!(
                "{} doesn't stop at an amount by itself, so a limit can't work with it.",
                agent.name
            ));
        }
        if !(c.is_finite() && c > 0.0) {
            return bad("The limit must be more than $0.");
        }
    }
    let _one = lock(d);
    let old = match new.id {
        0 => None,
        id => Some(d.db(|s| s.schedule(id))?),
    };
    match &old {
        Some(o) => {
            s.last_at = o.last_at;
            s.last_session = o.last_session;
            s.running = o.running;
            s.spent_usd = o.spent_usd;
            s.failures = o.failures;
            s.note = o.note.clone();
            s.paused = o.paused;
            s.next_at = o.next_at;
        }
        None => {
            s.last_at = None;
            s.last_session = None;
            s.running = false;
            s.spent_usd = 0.0;
            s.failures = 0;
            s.note = None;
            s.next_at = None;
        }
    }
    if s.paused {
        s.next_at = None;
    } else if old.is_none_or(|o| o.when != s.when) {
        s.next_at = next(&s.when, now);
        if s.next_at.is_none() {
            return bad("That time has passed.");
        }
    }
    d.db(|st| st.save_schedule(&s))
}

pub fn pause(d: &Daemon, id: Id, paused: bool, now: i64) -> Result<Schedule> {
    let _one = lock(d);
    let mut s = d.db(|s| s.schedule(id))?;
    s.paused = paused;
    s.next_at = None;
    s.note = None;
    if !paused {
        s.next_at = next(&s.when, now);
        if s.next_at.is_none() {
            return Err(Error::Invalid(
                "That time has passed. Choose a new one.".into(),
            ));
        }
        // On again: it has its limit and its tries anew.
        s.failures = 0;
        s.spent_usd = 0.0;
    }
    d.db(|st| st.save_schedule(&s))
}

pub fn remove(d: &Daemon, id: Id) -> Result<()> {
    let _one = lock(d);
    d.db(|s| s.remove_schedule(id))
}

/// Send it now, whenever it is due.
pub fn run_now(d: &Daemon, id: Id, now: i64) -> Result<Schedule> {
    let _one = lock(d);
    let s = d.db(|s| s.schedule(id))?;
    if s.running {
        return Err(Error::Invalid("It is running already.".into()));
    }
    start(d, s, now)
}

fn turn_off(s: &mut Schedule, why: String) {
    s.paused = true;
    s.next_at = None;
    s.note = Some(why);
}

/// Send it, in a new chat. The caller holds the lock.
fn start(d: &Daemon, mut s: Schedule, now: i64) -> Result<Schedule> {
    s.last_at = Some(now);
    let kind = s.kind;
    let begun = chats::create(d, s.project_id, kind, s.options.clone(), "".into()).and_then(|c| {
        d.db(|st| st.rename_session(c.id, &s.name))?;
        // Before it is sent: the answer looks up what it may cost.
        s.last_session = Some(c.id);
        s.running = true;
        s = d.db(|st| st.save_schedule(&s))?;
        let message: ChatMessage = s.prompt.as_str().into();
        chats::send(d, c.id, message, false)
    });
    if let Err(e) = begun {
        s.running = false;
        failed(&mut s, &e.to_string());
        s = d.db(|st| st.save_schedule(&s))?;
    }
    Ok(s)
}

fn failed(s: &mut Schedule, why: &str) {
    s.failures += 1;
    let why = mellifer_core::remote::printable(why, 300);
    if s.failures >= MOST_FAILURES {
        turn_off(
            s,
            format!("Off after {MOST_FAILURES} failures in a row: {why}"),
        );
    } else {
        s.note = Some(format!("Failed: {why}"));
    }
}

/// How the last time went, once its answer has ended.
fn settle(d: &Daemon, s: &mut Schedule) -> Result<bool> {
    let Some(id) = s.last_session.filter(|_| s.running) else {
        return Ok(false);
    };
    let (chat, held) = d.db(|st| {
        let chat = st.sessions()?.into_iter().find(|c| c.id == id);
        Ok((chat, st.held_by(id)?))
    })?;
    // A chat that waits for the usage limit is not done.
    let waits = held.is_some()
        || chat
            .as_ref()
            .is_some_and(|c| c.state == SessionState::Working);
    if waits {
        return Ok(false);
    }
    s.running = false;
    let Some(chat) = chat else {
        // The user deleted it.
        s.last_session = None;
        return Ok(true);
    };
    s.spent_usd += chat.cost_usd;
    if chat.state == SessionState::Failed {
        failed(s, chat.error.as_deref().unwrap_or("no answer"));
    } else {
        s.failures = 0;
        if s.note.as_deref().is_some_and(|n| n.starts_with("Failed")) {
            s.note = None;
        }
    }
    if let Some(cap) = s.cap_usd.filter(|c| s.spent_usd >= *c - 0.005) {
        let text = format!("Off: it spent {} of its {}", usd(s.spent_usd), usd(cap));
        turn_off(s, text);
    }
    Ok(true)
}

/// Look at every schedule: what ended, and what is due.
pub fn run_due(d: &Daemon, now: i64) -> Result<()> {
    for Schedule { id, .. } in d.db(|s| s.schedules())? {
        let _one = lock(d);
        // As it is now. It may be gone.
        let all = d.db(|s| s.schedules())?;
        let Some(mut s) = all.into_iter().find(|s| s.id == id) else {
            continue;
        };
        if settle(d, &mut s)? {
            s = d.db(|st| st.save_schedule(&s))?;
        }
        let Some(at) = s.next_at.filter(|at| *at <= now && !s.paused && !s.running) else {
            continue;
        };
        s.note = (now - at > LATE).then(|| {
            format!(
                "Sent late: Mellifer wasn't running at {}",
                local(at).format("%a %H:%M")
            )
        });
        s.next_at = next(&s.when, now);
        start(d, s, now)?;
    }
    Ok(())
}

/// Whether what chat `id` answers was sent by a schedule: nobody is there.
pub(crate) fn sends(d: &Daemon, id: Id) -> Result<bool> {
    let all = d.db(|s| s.schedules())?;
    Ok(all.iter().any(|s| s.running && s.last_session == Some(id)))
}

/// What an answer in chat `id` may still cost, if a schedule asked for it.
/// An error once nothing is left.
pub(crate) fn budget(d: &Daemon, id: Id) -> Result<Option<f64>> {
    let (all, chat) = d.db(|s| Ok((s.schedules()?, s.session(id)?)))?;
    let s = all.iter().find(|s| s.running && s.last_session == Some(id));
    let Some((s, cap)) = s.and_then(|s| Some((s, s.cap_usd?))) else {
        return Ok(None);
    };
    // The chat's own cost is added to the schedule only when it is over.
    let left = cap - s.spent_usd - chat.cost_usd;
    if left < 0.005 {
        let why = format!("The schedule's limit of {} is used up.", usd(cap));
        return Err(Error::Invalid(why));
    }
    Ok(Some(left.max(0.01)))
}

pub(crate) async fn watch(d: Daemon) {
    let every = d.config().tick;
    loop {
        if let Err(e) = run_due(&d, mellifer_store::now()) {
            eprintln!("melliferd: schedules: {e}");
        }
        tokio::time::sleep(every).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, mo: u32, da: u32, h: u32, mi: u32) -> i64 {
        Local
            .with_ymd_and_hms(y, mo, da, h, mi, 0)
            .earliest()
            .unwrap()
            .timestamp()
    }

    #[test]
    fn the_next_time_is_after_now() {
        // A Monday, far from any clock change.
        let now = at(2026, 12, 14, 9, 0);
        let days = |days: &[u8], minute| When::Days {
            days: days.to_vec(),
            minute,
        };
        let day = 540;
        assert_eq!(next(&days(&[0], day + 1), now), Some(now + 60));
        // Exactly now has been: the same day next week.
        assert_eq!(next(&days(&[0], day), now), Some(at(2026, 12, 21, 9, 0)));
        assert_eq!(next(&days(&[4], 0), now), Some(at(2026, 12, 18, 0, 0)));
        let all = days(&[0, 1, 2, 3, 4, 5, 6], 60);
        assert_eq!(next(&all, now), Some(at(2026, 12, 15, 1, 0)));
        assert_eq!(next(&When::Every { minutes: 30 }, now), Some(now + 1800));
        assert_eq!(next(&When::Once { at: now }, now), None);
        assert_eq!(next(&When::Once { at: now + 1 }, now), Some(now + 1));
    }
}
