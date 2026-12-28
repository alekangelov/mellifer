//! A database from before an update that is current again. What was waiting in
//! it may long be done, by the version that was current meanwhile: messages
//! were sent, tasks ran, a phone was locked out. So nothing in it starts by
//! itself; what the user still wants, they start.

use mellifer_core::reach::Settings;
use mellifer_core::{GoalStatus, RunStatus};

use crate::{Result, Store};

/// Why a schedule is off.
const OFF: &str = "Off: these are your schedules from before the update";
/// Why a goal or a task waits.
const PAUSED: &str = "back at the version before the update";

impl Store {
    /// Take everything back that would go on by itself. Chats that waited to
    /// go on get the event that `say` makes of what they were at; how many
    /// there were. `fully`: also switch off what the user had switched on,
    /// because that may be long ago.
    pub fn calm(&self, fully: bool, say: impl Fn(&str) -> String) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        let held = self.held()?;
        for (id, h) in &held {
            self.append_session_event(*id, &say(h), 0.0)?;
        }
        self.conn.execute(
            "UPDATE sessions SET state='idle', held=NULL WHERE held IS NOT NULL",
            [],
        )?;
        for g in self.goals(None, true)? {
            // One that waits for a usage limit is paused too, but goes on.
            self.set_goal_status(g.id, GoalStatus::Paused, Some(PAUSED))?;
        }
        for r in self.runs_with_status(&[RunStatus::Queued])? {
            if r.goal_id.is_none() {
                self.set_run_status(r.id, RunStatus::Stopped, Some(PAUSED))?;
            }
        }
        // By now that number may be another program's.
        self.conn
            .execute("UPDATE runs SET remote_pid=NULL, agent_proc=NULL", [])?;
        // That agent works for the version that was current meanwhile, if it
        // is there at all.
        self.conn
            .execute("UPDATE sessions SET agent_proc=NULL", [])?;
        self.conn
            .execute("DELETE FROM history_wanted WHERE done=0", [])?;
        for sql in [
            "DELETE FROM reach_outbox",
            "UPDATE reach SET doing=NULL, last_end=(SELECT COALESCE(MAX(id), 0) FROM chat_ends)",
        ] {
            self.conn.execute(sql, [])?;
        }
        if fully {
            self.switch_off()?;
        }
        tx.commit()?;
        Ok(held.len())
    }

    fn switch_off(&self) -> Result<()> {
        for mut s in self.schedules()?.into_iter().filter(|s| !s.paused) {
            (s.paused, s.running, s.note) = (true, false, Some(OFF.into()));
            self.save_schedule(&s)?;
        }
        // Who was let out since would be let in again.
        self.conn.execute("DELETE FROM phones", [])?;
        self.conn.execute("UPDATE phone_access SET way=NULL", [])?;
        let s = self.reach()?;
        self.set_reach(&Settings {
            telegram: None,
            ntfy: None,
            ..s
        })?;
        self.conn.execute("DELETE FROM reach_links", [])?;
        self.conn.execute("UPDATE reach SET read_to=0", [])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NewCrew;
    use mellifer_core::{SessionKind, SessionState};

    #[test]
    fn nothing_in_it_goes_on_by_itself() {
        let s = Store::open_in_memory().unwrap();
        let p = s.add_project("web", "/w", None).unwrap();
        let c = s.add_session(p.id, SessionKind::Claude, "x").unwrap();
        s.set_session_state(c.id, SessionState::Working, None)
            .unwrap();
        s.set_held(c.id, Some("held")).unwrap();
        s.set_session_agent(c.id, Some("one")).unwrap();
        s.want_history(p.id).unwrap();
        let crew = s.add_crew(&NewCrew::new("web", "/w")).unwrap();
        let g = s.create_goal(crew.id, "g", None, 1.0).unwrap();
        let plan = mellifer_core::library::Schedule {
            next_at: Some(1),
            ..serde_json::from_value(serde_json::json!({"project_id": p.id, "name": "n",
                "prompt": "p", "kind": "claude",
                "when": mellifer_core::library::When::Every { minutes: 30 }}))
            .unwrap()
        };
        s.save_schedule(&plan).unwrap();
        s.add_phone("p", b"hash", mellifer_core::phone::Way::Tailscale, "a")
            .unwrap();
        for fully in [false, true] {
            let n = s.calm(fully, |h| format!("{{\"was\":\"{h}\"}}")).unwrap();
            assert_eq!(n, usize::from(!fully), "and only once");
            assert_eq!(s.schedules().unwrap()[0].paused, fully);
            assert_eq!(s.phones().unwrap().is_empty(), fully);
        }
        assert!(s.held().unwrap().is_empty());
        assert!(s.sessions_with_agent().unwrap().is_empty());
        assert_eq!(s.session(c.id).unwrap().state, SessionState::Idle);
        let said = s.session_events(c.id, 0, 9).unwrap();
        assert_eq!(said.len(), 1);
        assert_eq!(said[0].json, r#"{"was":"held"}"#);
        assert_eq!(s.goal(g.id).unwrap().status, GoalStatus::Paused);
        assert!(s.history_wanted().unwrap().is_empty());
    }
}
