//! The commands the user allowed for good, in a chat or in a project.

use mellifer_core::Id;
use mellifer_core::asks::Allowed;
use rusqlite::{Row, params};

use crate::{Result, Store, now};

/// They go with their chat and their project. A chat that moves to another
/// folder, which may be on another computer, starts without them.
pub(crate) const TABLES: &str = "
    CREATE TABLE chat_allowed (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        project_id INTEGER NOT NULL,
        session_id INTEGER,
        agent TEXT NOT NULL,
        folder TEXT NOT NULL,
        command TEXT NOT NULL,
        prefix INTEGER NOT NULL,
        at INTEGER NOT NULL
    );
    CREATE INDEX chat_allowed_project ON chat_allowed(project_id);
    CREATE TRIGGER chat_allowed_chat_gone AFTER DELETE ON sessions
        BEGIN DELETE FROM chat_allowed WHERE session_id=OLD.id; END;
    CREATE TRIGGER chat_allowed_chat_moved AFTER UPDATE OF project_id ON sessions
        WHEN NEW.project_id != OLD.project_id
        BEGIN DELETE FROM chat_allowed WHERE session_id=OLD.id; END;
    CREATE TRIGGER chat_allowed_project_gone AFTER DELETE ON projects
        BEGIN DELETE FROM chat_allowed WHERE project_id=OLD.id; END;";

fn row(r: &Row<'_>) -> rusqlite::Result<Allowed> {
    Ok(Allowed {
        id: r.get(0)?,
        project_id: r.get(1)?,
        session_id: r.get(2)?,
        agent: r.get(3)?,
        folder: r.get(4)?,
        command: r.get(5)?,
        prefix: r.get(6)?,
        at: r.get(7)?,
    })
}

impl Store {
    /// Everything allowed in a project and its chats, the newest first.
    pub fn allowed(&self, project: Id) -> Result<Vec<Allowed>> {
        let mut st = self.conn.prepare_cached(
            "SELECT id, project_id, session_id, agent, folder, command, prefix, at \
             FROM chat_allowed WHERE project_id=?1 ORDER BY id DESC",
        )?;
        let rows = st.query_map([project], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Whether the user allowed `command` for good, for a chat of theirs.
    pub fn is_allowed(
        &self,
        (project, session): (Id, Id),
        agent: &str,
        folder: &str,
        command: &str,
    ) -> Result<bool> {
        Ok(self.allowed(project)?.iter().any(|a| {
            a.session_id.is_none_or(|s| s == session)
                && a.agent == agent
                && a.folder == folder
                && a.covers(command)
        }))
    }

    /// `id` and `at` of `a` are not looked at.
    pub fn allow(&self, a: &Allowed) -> Result<()> {
        let there = self.allowed(a.project_id)?.into_iter().any(|b| {
            let a = Allowed {
                id: b.id,
                at: b.at,
                ..a.clone()
            };
            a == b
        });
        if there {
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO chat_allowed (project_id, session_id, agent, folder, command, prefix, at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                a.project_id,
                a.session_id,
                a.agent,
                a.folder,
                a.command,
                a.prefix,
                now()
            ],
        )?;
        Ok(())
    }

    pub fn forget_allowed(&self, id: Id) -> Result<()> {
        self.conn
            .execute("DELETE FROM chat_allowed WHERE id=?1", [id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::SessionKind;

    #[test]
    fn a_yes_for_good_stays_where_it_was_given() {
        let s = Store::open_in_memory().unwrap();
        let (p, q) = (
            s.add_project("web", "/web", None).unwrap().id,
            s.add_project("api", "/api", None).unwrap().id,
        );
        let chat = |p| s.add_session(p, SessionKind::Claude, "x").unwrap().id;
        let (a, b, c) = (chat(p), chat(p), chat(q));
        let one = Allowed {
            project_id: p,
            session_id: Some(a),
            agent: "claude".into(),
            command: "git push".into(),
            ..Default::default()
        };
        s.allow(&one).unwrap();
        s.allow(&one).unwrap();
        assert_eq!(s.allowed(p).unwrap().len(), 1, "not twice");
        let may =
            |p, c, agent: &str, dir: &str| s.is_allowed((p, c), agent, dir, "git push").unwrap();
        assert!(may(p, a, "claude", ""));
        assert!(!may(p, b, "claude", "") && !may(q, c, "claude", ""));
        assert!(!may(p, a, "codex", "") && !may(p, a, "claude", "sub"));
        s.allow(&Allowed {
            session_id: None,
            ..one.clone()
        })
        .unwrap();
        assert!(may(p, b, "claude", "") && !may(q, c, "claude", ""));

        // What belongs to a chat goes when it is deleted or moved away.
        s.remove_session(a).unwrap();
        assert_eq!(s.allowed(p).unwrap().len(), 1);
        s.allow(&Allowed {
            session_id: Some(b),
            ..one
        })
        .unwrap();
        s.move_session(b, q).unwrap();
        assert_eq!(s.allowed(p).unwrap().len(), 1);
        s.remove_project(p).unwrap();
        assert!(s.allowed(p).unwrap().is_empty());
    }
}
