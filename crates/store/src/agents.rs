//! The user's own agents, and what was found out about all of them.

use mellifer_core::agents::{How, OwnAgent};
use mellifer_core::{Agent, Id};
use rusqlite::{OptionalExtension, params};

use crate::{Result, Store, now};

/// `place` is a box, or empty for this computer. `sessions.run` is what a
/// terminal runs instead of the shell, as a JSON list.
pub(crate) const TABLES: &str = r#"
    CREATE TABLE own_agents (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        how TEXT NOT NULL,
        command TEXT NOT NULL,
        added_at INTEGER NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE agents_seen (
        agent TEXT NOT NULL,
        place TEXT NOT NULL,
        json TEXT NOT NULL DEFAULT '{}',
        tried_at INTEGER,
        PRIMARY KEY (agent, place)
    ) WITHOUT ROWID;
    ALTER TABLE sessions ADD COLUMN run TEXT NOT NULL DEFAULT '[]';
"#;

/// What an agent said about itself (the daemon's own JSON), and when it last
/// did something.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentSeen {
    pub json: String,
    pub tried_at: Option<i64>,
}

impl Store {
    /// In the order they were added.
    pub fn own_agents(&self) -> Result<Vec<OwnAgent>> {
        let mut st = self.conn.prepare_cached(
            "SELECT id, name, how, command FROM own_agents ORDER BY added_at, id",
        )?;
        let rows = st.query_map([], |r| {
            let how: String = r.get(2)?;
            let command: String = r.get(3)?;
            Ok(OwnAgent {
                id: r.get(0)?,
                name: r.get(1)?,
                how: serde_json::from_value(how.into()).unwrap_or(How::Unknown),
                command: serde_json::from_str(&command).unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Add or change one. With another command, what was known about it is
    /// forgotten.
    pub fn save_own_agent(&self, a: &OwnAgent) -> Result<()> {
        let command = serde_json::json!(a.command).to_string();
        let before: Option<String> = self
            .conn
            .query_row("SELECT command FROM own_agents WHERE id=?1", [&a.id], |r| {
                r.get(0)
            })
            .optional()?;
        if before.is_some_and(|b| b != command) {
            self.conn
                .execute("DELETE FROM agents_seen WHERE agent=?1", [&a.id])?;
        }
        self.conn.execute(
            "INSERT INTO own_agents (id, name, how, command, added_at) VALUES (?1,?2,?3,?4,?5) \
             ON CONFLICT(id) DO UPDATE SET name=?2, how=?3, command=?4",
            params![a.id, a.name.trim(), a.how.as_str(), command, now()],
        )?;
        Ok(())
    }

    pub fn remove_own_agent(&self, id: &str) -> Result<bool> {
        self.conn
            .execute("DELETE FROM agents_seen WHERE agent=?1", [id])?;
        let n = self
            .conn
            .execute("DELETE FROM own_agents WHERE id=?1", [id])?;
        Ok(n > 0)
    }

    pub fn agent_seen(&self, a: Agent, place: Option<&str>) -> Result<AgentSeen> {
        let seen = self
            .conn
            .query_row(
                "SELECT json, tried_at FROM agents_seen WHERE agent=?1 AND place=?2",
                params![a.as_str(), place.unwrap_or_default()],
                |r| {
                    Ok(AgentSeen {
                        json: r.get(0)?,
                        tried_at: r.get(1)?,
                    })
                },
            )
            .optional()?;
        Ok(seen.unwrap_or_default())
    }

    pub fn see_agent(&self, a: Agent, place: Option<&str>, json: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO agents_seen (agent, place, json) VALUES (?1,?2,?3) \
             ON CONFLICT(agent, place) DO UPDATE SET json=?3",
            params![a.as_str(), place.unwrap_or_default(), json],
        )?;
        Ok(())
    }

    /// It answered something just now.
    pub fn tried_agent(&self, a: Agent, place: Option<&str>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO agents_seen (agent, place, tried_at) VALUES (?1,?2,?3) \
             ON CONFLICT(agent, place) DO UPDATE SET tried_at=?3",
            params![a.as_str(), place.unwrap_or_default(), now()],
        )?;
        Ok(())
    }

    /// What a terminal runs instead of the shell.
    pub fn set_session_run(&self, id: Id, command: &[String]) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET run=?2 WHERE id=?1",
            params![id, serde_json::json!(command).to_string()],
        )?;
        Ok(())
    }

    /// The agent's own session can't be continued.
    pub fn forget_agent_session(&self, id: Id) -> Result<()> {
        self.conn
            .execute("UPDATE sessions SET agent_session=NULL WHERE id=?1", [id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::SessionKind;

    #[test]
    fn own_agents_come_and_go() {
        let s = Store::open_in_memory().unwrap();
        let mut a = OwnAgent {
            id: "mine".into(),
            name: " Mine ".into(),
            how: How::Acp,
            command: vec!["mine".into(), "a b".into()],
        };
        s.save_own_agent(&a).unwrap();
        let id = Agent::read("mine");
        s.see_agent(id, None, "{\"version\":\"1\"}").unwrap();
        s.tried_agent(id, None).unwrap();
        s.tried_agent(id, Some("box")).unwrap();
        a.name = "Mine".into();
        assert_eq!(s.own_agents().unwrap(), std::slice::from_ref(&a));
        // Another name changes nothing, another command everything.
        s.save_own_agent(&a).unwrap();
        let seen = s.agent_seen(id, None).unwrap();
        assert!(seen.json.contains("version") && seen.tried_at.is_some());
        a.command.pop();
        s.save_own_agent(&a).unwrap();
        assert_eq!(s.agent_seen(id, None).unwrap(), AgentSeen::default());
        assert!(s.remove_own_agent("mine").unwrap());
        assert!(!s.remove_own_agent("mine").unwrap());
    }

    #[test]
    fn a_chat_with_an_agent_nobody_knows_is_listed() {
        let s = Store::open_in_memory().unwrap();
        let p = s.add_project("web", "/w", None).unwrap().id;
        let kind = SessionKind::read("from-later");
        let c = s.add_session(p, kind, "x").unwrap();
        s.add_session(p, SessionKind::Claude, "y").unwrap();
        s.conn
            .execute("UPDATE sessions SET kind='?!' WHERE id=2", [])
            .unwrap();
        let all = s.sessions().unwrap();
        assert_eq!(all[0].kind, kind);
        assert_eq!(all[1].kind.as_str(), "unknown");
        s.set_session_run(c.id, &["a".into()]).unwrap();
        assert_eq!(s.session(c.id).unwrap().run, ["a"]);
        s.set_agent_session(c.id, "z").unwrap();
        s.forget_agent_session(c.id).unwrap();
        assert_eq!(s.session(c.id).unwrap().agent_session, None);
    }
}
