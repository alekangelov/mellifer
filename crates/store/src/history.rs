//! Chats brought in from the agents' own files, and chats on their way out.
//! Both can be large, so both go in small steps between which everybody else
//! gets the store.

use std::collections::HashSet;

use mellifer_core::history::Event;
use mellifer_core::said::{Said, parts};
use mellifer_core::{Id, Project, SessionKind};
use rusqlite::{OptionalExtension, Row, params};

use crate::{Error, Result, Store};

/// `sessions.shelf`: 0 is in the sidebar, 1 was brought in and is only listed
/// under earlier chats, 2 is being deleted. `chat_imports` also remembers what
/// the user took out one by one (`session_id` is NULL): it doesn't come again.
pub(crate) const TABLES: &str = "
    ALTER TABLE sessions ADD COLUMN shelf INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE projects ADD COLUMN gone INTEGER NOT NULL DEFAULT 0;
    CREATE INDEX sessions_listed ON sessions(id) WHERE shelf=0;
    CREATE INDEX sessions_shelf ON sessions(shelf, updated_at) WHERE shelf!=0;
    CREATE TABLE chat_imports (
        agent TEXT NOT NULL,
        agent_session TEXT NOT NULL,
        place TEXT NOT NULL DEFAULT '',
        session_id INTEGER,
        project_id INTEGER NOT NULL,
        file TEXT NOT NULL,
        size INTEGER NOT NULL DEFAULT -1,
        changed INTEGER NOT NULL DEFAULT 0,
        made INTEGER NOT NULL DEFAULT 0,
        reader INTEGER NOT NULL DEFAULT 0,
        cwd TEXT NOT NULL DEFAULT '',
        went_on INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (place, agent, agent_session)
    ) WITHOUT ROWID;
    CREATE INDEX chat_imports_session ON chat_imports(session_id);
    CREATE INDEX chat_imports_project ON chat_imports(project_id);
    CREATE TABLE history_wanted (project_id INTEGER PRIMARY KEY, done INTEGER NOT NULL DEFAULT 0);
    CREATE TRIGGER import_out AFTER DELETE ON sessions
        BEGIN UPDATE chat_imports SET session_id=NULL WHERE session_id=OLD.id; END;
    CREATE TRIGGER import_project_out AFTER DELETE ON projects BEGIN
        DELETE FROM chat_imports WHERE project_id=OLD.id;
        DELETE FROM history_wanted WHERE project_id=OLD.id;
    END;
";

/// Up to which event a chat and its file are known to say the same.
pub(crate) const KNOWN: &str = "
    ALTER TABLE chat_imports ADD COLUMN known INTEGER NOT NULL DEFAULT 0;
    UPDATE chat_imports SET known=(SELECT COALESCE(MAX(seq), 0) FROM session_events e
        WHERE e.session_id=chat_imports.session_id) WHERE size>=0;
";

/// What the first `made` events of a file came to; 0: not known.
pub(crate) const MARK: &str =
    "ALTER TABLE chat_imports ADD COLUMN mark INTEGER NOT NULL DEFAULT 0;";

/// More events than this are deleted in steps.
const AT_ONCE: i64 = 2_000;
/// What one step deletes at most.
const STEP_ROWS: i64 = 300;
const STEP_BYTES: i64 = 2_000_000;

/// A chat that came from one of the agents' files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub agent: SessionKind,
    /// The agent's name for the chat.
    pub agent_session: String,
    /// `None`: the user deleted it.
    pub session_id: Option<Id>,
    pub project_id: Id,
    pub file: String,
    /// As it was when it was read to the end; -1 before that.
    pub size: i64,
    pub changed: i64,
    /// How many of the file's events are in the chat.
    pub made: i64,
    pub reader: i64,
    pub cwd: String,
    /// The user went on with it here.
    pub went_on: bool,
    /// The chat's last event that is in the file as well.
    pub known: i64,
    /// Another one when the file's first `made` events are.
    pub mark: i64,
}

/// One line of the list of earlier chats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shelved {
    pub id: Id,
    pub project_id: Id,
    pub kind: SessionKind,
    pub title: String,
    pub at: i64,
    /// Also in the sidebar.
    pub listed: bool,
}

const FIELDS: &str = "agent, agent_session, session_id, project_id, file, size, changed, made, \
                      reader, cwd, went_on, known, mark";

fn row(r: &Row<'_>) -> rusqlite::Result<Import> {
    Ok(Import {
        agent: SessionKind::read(&r.get::<_, String>(0)?),
        agent_session: r.get(1)?,
        session_id: r.get(2)?,
        project_id: r.get(3)?,
        file: r.get(4)?,
        size: r.get(5)?,
        changed: r.get(6)?,
        made: r.get(7)?,
        reader: r.get(8)?,
        cwd: r.get(9)?,
        went_on: r.get(10)?,
        known: r.get(11)?,
        mark: r.get(12)?,
    })
}

/// Search shows the newest rows first. What is brought in gets numbers by the
/// time it was said, all below those of what is said here.
fn first_id(at: i64) -> i64 {
    (at.clamp(0, 1 << 40) << 20) - (1 << 62)
}

impl Store {
    pub fn import(&self, agent: SessionKind, agent_session: &str) -> Result<Option<Import>> {
        let sql = format!(
            "SELECT {FIELDS} FROM chat_imports WHERE place='' AND agent=?1 AND agent_session=?2"
        );
        let mut st = self.conn.prepare_cached(&sql)?;
        let r = st.query_row(params![agent.as_str(), agent_session], row);
        Ok(r.optional()?)
    }

    pub fn import_of(&self, session: Id) -> Result<Option<Import>> {
        let sql = format!("SELECT {FIELDS} FROM chat_imports WHERE session_id=?1");
        let mut st = self.conn.prepare_cached(&sql)?;
        Ok(st.query_row([session], row).optional()?)
    }

    pub fn imports(&self) -> Result<Vec<Import>> {
        let sql = format!("SELECT {FIELDS} FROM chat_imports");
        let mut st = self.conn.prepare_cached(&sql)?;
        let rows = st.query_map([], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// What the agents call the chats and runs that began here: those are here
    /// already.
    pub fn own_agent_sessions(&self) -> Result<HashSet<String>> {
        let mut st = self.conn.prepare_cached(
            "SELECT agent_session FROM sessions WHERE agent_session IS NOT NULL AND id NOT IN \
             (SELECT session_id FROM chat_imports WHERE session_id IS NOT NULL) \
             UNION SELECT session_id FROM runs WHERE session_id IS NOT NULL",
        )?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The chat for `i`, not in the sidebar yet. The one from last time if it
    /// wasn't finished.
    pub fn begin_import(&self, i: &Import, title: &str, first: i64, last: i64) -> Result<Id> {
        self.project(i.project_id)?;
        if let Some(old) = self.import(i.agent, &i.agent_session)? {
            return old
                .session_id
                .ok_or_else(|| Error::Invalid("this chat was deleted".into()));
        }
        self.soon(|| {
            self.conn.execute(
                "INSERT INTO sessions (project_id, kind, title, created_at, updated_at, \
                 agent_session, shelf) VALUES (?1,?2,?3,?4,?5,?6,1)",
                params![
                    i.project_id,
                    i.agent.as_str(),
                    title,
                    first,
                    last,
                    i.agent_session
                ],
            )?;
            let id = self.conn.last_insert_rowid();
            self.conn.execute(
                "INSERT INTO chat_imports (agent, agent_session, session_id, project_id, file, \
                 cwd, reader) VALUES (?1,?2,?3,?4,?5,?6,?7)",
                params![
                    i.agent.as_str(),
                    i.agent_session,
                    id,
                    i.project_id,
                    i.file,
                    i.cwd,
                    i.reader
                ],
            )?;
            Ok(id)
        })
    }

    /// The next events of the file of chat `id`, and its mark after them.
    pub fn add_imported(&self, id: Id, events: &[Event], mark: i64) -> Result<()> {
        self.soon(|| {
            let mut seq = self.last_session_seq(id)?;
            let mut add = self.conn.prepare_cached(
                "INSERT INTO session_events (session_id, seq, at, cost_usd, json) \
                 VALUES (?1,?2,?3,0,?4)",
            )?;
            let mut text = self.conn.prepare_cached(
                "INSERT INTO chat_text (id, session_id, seq, at, who, text) VALUES (\
                 (SELECT COALESCE(MAX(id), ?6 - 1) + 1 FROM chat_text WHERE id>=?6 AND id<?7), \
                 ?1,?2,?3,?4,?5)",
            )?;
            for e in events {
                seq += 1;
                add.execute(params![id, seq, e.at, e.json])?;
                let Ok(v) = serde_json::from_str(&e.json) else {
                    continue;
                };
                for p in parts(&v) {
                    let (who, said) = match p {
                        Said::User(t) => ("you", t),
                        Said::Agent(t) => ("agent", t),
                        _ => continue,
                    };
                    let from = first_id(e.at);
                    text.execute(params![id, seq, e.at, who, said, from, first_id(e.at + 1)])?;
                }
            }
            self.conn.execute(
                "UPDATE chat_imports SET made=made+?2, mark=?3 WHERE session_id=?1",
                params![id, events.len() as i64, mark],
            )?;
            Ok(())
        })
    }

    /// The file is read: `i` says how it was. `listed` puts the chat in the
    /// sidebar. It is no news.
    pub fn end_import(
        &self,
        id: Id,
        i: &Import,
        title: &str,
        last: i64,
        listed: bool,
    ) -> Result<()> {
        self.soon(|| {
            self.conn.execute(
                "UPDATE chat_imports SET size=?2, changed=?3, made=?4, reader=?5, file=?6, mark=?7, \
                 known=(SELECT COALESCE(MAX(seq), 0) FROM session_events WHERE session_id=?1) \
                 WHERE session_id=?1",
                params![id, i.size, i.changed, i.made, i.reader, i.file, i.mark],
            )?;
            self.conn.execute(
                "UPDATE sessions SET updated_at=MAX(updated_at, ?2), \
                 title=CASE WHEN ?3='' THEN title ELSE ?3 END, \
                 shelf=CASE WHEN ?4 AND shelf=1 THEN 0 ELSE shelf END WHERE id=?1",
                params![id, last, title, listed],
            )?;
            self.conn.execute(
                "INSERT INTO chat_ends (session_id, seq, at, how) SELECT ?1, MAX(seq), ?2, \
                 'stopped' FROM session_events WHERE session_id=?1 HAVING MAX(seq) > \
                 (SELECT COALESCE(MAX(seq), 0) FROM chat_ends WHERE session_id=?1)",
                params![id, last],
            )?;
            self.see_chat(id, self.last_end(id)?)
        })
    }

    /// The user goes on with it here: from now on the agent's file also holds
    /// what we know already. `size` -1 until the answer has ended.
    pub fn import_went_on(&self, session: Id) -> Result<()> {
        self.conn.execute(
            "UPDATE chat_imports SET went_on=1, size=-1 WHERE session_id=?1",
            [session],
        )?;
        Ok(())
    }

    /// The user writes in chat `id`, if it is still there. From now on it
    /// stays when the others are taken out.
    pub fn import_kept(&self, id: Id) -> Result<()> {
        self.session(id)?;
        self.conn.execute(
            "UPDATE chat_imports SET went_on=1 WHERE session_id=?1",
            [id],
        )?;
        Ok(())
    }

    /// The file says nothing that isn't in the chat.
    pub fn import_caught_up(&self, session: Id, i: &Import) -> Result<()> {
        self.conn.execute(
            "UPDATE chat_imports SET size=?2, changed=?3, made=?4, known=?5, mark=?6, file=?7 \
             WHERE session_id=?1",
            params![session, i.size, i.changed, i.made, i.known, i.mark, i.file],
        )?;
        Ok(())
    }

    // ---- which projects ----

    pub fn want_history(&self, project: Id) -> Result<()> {
        self.project(project)?;
        self.conn.execute(
            "INSERT INTO history_wanted (project_id) VALUES (?1) \
             ON CONFLICT (project_id) DO UPDATE SET done=0",
            [project],
        )?;
        Ok(())
    }

    pub fn history_done(&self, project: Id) -> Result<()> {
        self.conn.execute(
            "UPDATE history_wanted SET done=1 WHERE project_id=?1",
            [project],
        )?;
        Ok(())
    }

    /// Projects whose chats were asked for, and whether they are all here.
    pub fn history_wanted(&self) -> Result<Vec<(Id, bool)>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT project_id, done FROM history_wanted ORDER BY project_id")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- the list of earlier chats ----

    /// Chats that were brought in, the newest first.
    pub fn earlier(&self, project: Option<Id>, words: &str, limit: u32) -> Result<Vec<Shelved>> {
        let words = words.trim().to_lowercase();
        let mut st = self.conn.prepare_cached(
            "SELECT s.id, s.project_id, s.kind, s.title, s.updated_at, s.shelf \
             FROM chat_imports i JOIN sessions s ON s.id=i.session_id \
             WHERE s.shelf<2 AND i.size>=0 AND (?1 IS NULL OR s.project_id=?1) \
             AND (?2='' OR instr(lower(s.title), ?2)>0) ORDER BY s.updated_at DESC, s.id LIMIT ?3",
        )?;
        let rows = st.query_map(params![project, words, limit], |r| {
            Ok(Shelved {
                id: r.get(0)?,
                project_id: r.get(1)?,
                kind: SessionKind::read(&r.get::<_, String>(2)?),
                title: r.get(3)?,
                at: r.get(4)?,
                listed: r.get::<_, i64>(5)? == 0,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The user wrote to an agent here: a chat that isn't only brought in, or
    /// a crew.
    pub fn was_used(&self) -> Result<bool> {
        let sql = "SELECT EXISTS(SELECT 1 FROM crews) OR EXISTS(SELECT 1 FROM sessions s WHERE \
                   kind<>'terminal' AND NOT EXISTS(SELECT 1 FROM chat_imports i WHERE \
                   i.session_id=s.id AND i.went_on=0))";
        Ok(self.conn.query_row(sql, [], |r| r.get(0))?)
    }

    /// How many were brought in for each project.
    pub fn imported(&self) -> Result<Vec<(Id, u32)>> {
        let mut st = self.conn.prepare_cached(
            "SELECT project_id, COUNT(session_id) FROM chat_imports GROUP BY project_id \
             HAVING COUNT(session_id) > 0",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Whether `id` can be opened though it isn't in the sidebar, and put it
    /// there.
    pub fn list_chat(&self, id: Id) -> Result<()> {
        self.session(id)?;
        self.conn
            .execute("UPDATE sessions SET shelf=0 WHERE id=?1 AND shelf=1", [id])?;
        Ok(())
    }

    /// Take the chats out again that were brought in for `project`, or all of
    /// them. Those the user wrote in stay, also when nothing came of it yet.
    /// They may come again later.
    pub fn take_out(&self, project: Option<Id>) -> Result<usize> {
        self.at_once(|| {
            let n = self.conn.execute(
                "UPDATE sessions SET shelf=2, state='idle' WHERE id IN (SELECT session_id FROM \
                 chat_imports i WHERE went_on=0 AND session_id IS NOT NULL \
                 AND (?1 IS NULL OR project_id=?1) AND (size<0 OR NOT EXISTS(SELECT 1 FROM \
                 session_events e WHERE e.session_id=i.session_id AND e.seq>i.known))) \
                 AND state!='working' AND held IS NULL",
                [project],
            )?;
            self.conn.execute(
                "DELETE FROM chat_imports WHERE (?1 IS NULL OR project_id=?1) AND \
                 CASE WHEN session_id IS NULL THEN went_on=0 ELSE \
                 session_id IN (SELECT id FROM sessions WHERE shelf=2) END",
                [project],
            )?;
            self.conn.execute(
                "DELETE FROM history_wanted WHERE ?1 IS NULL OR project_id=?1",
                [project],
            )?;
            Ok(n)
        })
    }

    // ---- deleting ----

    /// Too much to delete while somebody waits.
    fn is_long(&self, session: Id) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM (SELECT 1 FROM session_events WHERE session_id=?1 LIMIT ?2)",
            params![session, AT_ONCE + 1],
            |r| r.get(0),
        )?;
        Ok(n > AT_ONCE)
    }

    /// Delete a chat. A long one is gone at once for everybody, and its rows
    /// go with [`Self::purge_some`].
    pub fn remove_session(&self, id: Id) -> Result<()> {
        if !self.is_long(id)? {
            return self.delete_session(id);
        }
        self.at_once(|| {
            self.conn.execute(
                "UPDATE sessions SET shelf=2, state='idle', held=NULL, pair=NULL WHERE id=?1",
                [id],
            )?;
            self.conn
                .execute("UPDATE sessions SET pair=NULL WHERE pair=?1", [id])?;
            self.conn.execute(
                "UPDATE chat_imports SET session_id=NULL WHERE session_id=?1",
                [id],
            )?;
            Ok(())
        })
    }

    /// Forget a project and its sessions. The folder itself is not touched.
    pub fn remove_project(&self, id: Id) -> Result<()> {
        let p: Project = self.project(id)?;
        let mut st = self
            .conn
            .prepare("SELECT id FROM sessions WHERE project_id=?1")?;
        let all = st.query_map([p.id], |r| r.get(0))?;
        let all: Vec<Id> = all.collect::<rusqlite::Result<_>>()?;
        self.at_once(|| {
            // Many small ones take as long as a large one.
            let many = all.len() > 100;
            for s in all {
                if many || self.is_long(s)? {
                    self.conn
                        .execute("UPDATE sessions SET shelf=2, held=NULL WHERE id=?1", [s])?;
                } else {
                    self.delete_session(s)?;
                }
            }
            for t in ["project_settings", "prompts", "schedules", "chat_imports"] {
                self.conn
                    .execute(&format!("DELETE FROM {t} WHERE project_id=?1"), [id])?;
            }
            self.conn
                .execute("DELETE FROM history_wanted WHERE project_id=?1", [id])?;
            self.conn
                .execute("UPDATE projects SET gone=1 WHERE id=?1", [id])?;
            self.drop_empty_projects()
        })
    }

    fn drop_empty_projects(&self) -> Result<()> {
        self.conn.execute(
            "DELETE FROM projects WHERE gone=1 AND id NOT IN (SELECT project_id FROM sessions)",
            [],
        )?;
        Ok(())
    }

    /// Delete a little of what is on its way out. True while there is more.
    pub fn purge_some(&self) -> Result<bool> {
        let next: Option<Id> = self
            .conn
            .prepare_cached("SELECT id FROM sessions WHERE shelf=2 ORDER BY id LIMIT 1")?
            .query_row([], |r| r.get(0))
            .optional()?;
        let Some(id) = next else {
            return Ok(false);
        };
        self.soon(|| {
            let mut st = self.conn.prepare_cached(
                "SELECT seq, octet_length(json) FROM session_events WHERE session_id=?1 \
                 ORDER BY seq LIMIT ?2",
            )?;
            let mut rows = st.query(params![id, STEP_ROWS])?;
            let (mut to, mut bytes) = (None, 0);
            while let Some(r) = rows.next()? {
                to = Some(r.get::<_, i64>(0)?);
                bytes += r.get::<_, i64>(1)?;
                if bytes > STEP_BYTES {
                    break;
                }
            }
            drop(rows);
            let Some(to) = to else {
                self.delete_session(id)?;
                return self.drop_empty_projects();
            };
            self.conn
                .prepare_cached("DELETE FROM session_events WHERE session_id=?1 AND seq<=?2")?
                .execute(params![id, to])?;
            self.conn
                .prepare_cached("DELETE FROM chat_text WHERE session_id=?1 AND seq<=?2")?
                .execute(params![id, to])?;
            Ok(())
        })?;
        Ok(true)
    }

    /// Something is still on its way out.
    pub fn purging(&self) -> Result<bool> {
        let sql = "SELECT EXISTS (SELECT 1 FROM sessions WHERE shelf=2)";
        Ok(self.conn.query_row(sql, [], |r| r.get(0))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(at: i64, text: &str) -> Event {
        Event {
            at,
            json: json!({"type": "mellifer_user", "text": text}).to_string(),
        }
    }

    fn from(project_id: Id, name: &str) -> Import {
        Import {
            agent: SessionKind::Claude,
            agent_session: name.into(),
            session_id: None,
            project_id,
            file: format!("/h/{name}.jsonl"),
            size: 10,
            changed: 5,
            made: 0,
            reader: 1,
            cwd: "/src".into(),
            went_on: false,
            known: 0,
            mark: 0,
        }
    }

    fn bring(s: &Store, p: Id, name: &str, events: &[Event], listed: bool) -> Id {
        let mut i = from(p, name);
        let last = events.last().unwrap().at;
        let id = s.begin_import(&i, name, events[0].at, last).unwrap();
        s.add_imported(id, events, 0).unwrap();
        i.made = events.len() as i64;
        s.end_import(id, &i, "", last, listed).unwrap();
        id
    }

    fn store() -> (Store, Id) {
        let s = Store::open_in_memory().unwrap();
        let p = s.add_project("web", "/src", None).unwrap().id;
        (s, p)
    }

    #[test]
    fn a_chat_comes_in_as_old_as_it_is_and_is_no_news() {
        let (s, p) = store();
        let own = s.add_session(p, SessionKind::Claude, "mine").unwrap();
        s.append_session_event(own.id, &event(0, "blue cups").json, 0.0)
            .unwrap();
        // The older one second: search still shows it last.
        let b = bring(&s, p, "b", &[event(2000, "blue plates")], true);
        let a = bring(&s, p, "a", &[event(1000, "blue forks")], false);
        let hits: Vec<Id> = s
            .search_chats("blue", 9)
            .unwrap()
            .iter()
            .map(|h| h.session_id)
            .collect();
        assert_eq!(hits, [own.id, b, a]);
        let listed: Vec<Id> = s.sessions().unwrap().iter().map(|s| s.id).collect();
        assert_eq!(listed, [own.id, b]);
        let chat = s.session(a).unwrap();
        assert_eq!(
            (chat.created_at, chat.updated_at, chat.cost_usd),
            (1000, 1000, 0.0)
        );
        assert_eq!(chat.agent_session.as_deref(), Some("a"));
        assert!(s.unread().unwrap().is_empty());
        let all: Vec<(Id, bool)> = s
            .earlier(None, "", 9)
            .unwrap()
            .iter()
            .map(|e| (e.id, e.listed))
            .collect();
        assert_eq!(all, [(b, true), (a, false)]);
        assert_eq!(s.earlier(Some(p), "A", 9).unwrap()[0].id, a);
        s.list_chat(a).unwrap();
        assert_eq!(s.sessions().unwrap().len(), 3);
        // Said after the import, so found before it.
        s.append_session_event(own.id, &event(0, "blue again").json, 0.0)
            .unwrap();
        assert_eq!(s.search_chats("blue", 1).unwrap()[0].seq, 2);
        assert!(s.own_agent_sessions().unwrap().is_empty());
    }

    #[test]
    fn deleted_chats_stay_away_until_all_are_taken_out() {
        let (s, p) = store();
        let a = bring(&s, p, "a", &[event(1, "x")], true);
        let b = bring(&s, p, "b", &[event(1, "x")], true);
        s.import_went_on(b).unwrap();
        s.remove_session(a).unwrap();
        assert_eq!(
            s.import(SessionKind::Claude, "a")
                .unwrap()
                .unwrap()
                .session_id,
            None
        );
        assert!(s.begin_import(&from(p, "a"), "a", 1, 1).is_err());
        assert_eq!(s.take_out(Some(p)).unwrap(), 0, "the user went on with b");
        assert!(s.session(b).is_ok());
        assert_eq!(s.import(SessionKind::Claude, "a").unwrap(), None);
        let a = bring(&s, p, "a", &[event(1, "x")], true);
        assert_eq!(s.take_out(None).unwrap(), 1);
        assert!(s.session(a).is_err());
        while s.purge_some().unwrap() {}
        assert_eq!(s.search_chats("x", 9).unwrap().len(), 1);
    }

    #[test]
    fn chats_somebody_wrote_in_are_not_taken_out() {
        let (s, p) = store();
        let one = || [event(1, "x")];
        let sent = bring(&s, p, "sent", &one(), true);
        s.append_session_event(sent, &event(2, "mine").json, 0.0)
            .unwrap();
        let working = bring(&s, p, "working", &one(), true);
        s.set_session_state(working, mellifer_core::SessionState::Working, None)
            .unwrap();
        let later = bring(&s, p, "later", &one(), true);
        s.set_held(later, Some("{}")).unwrap();
        let kept = bring(&s, p, "kept", &one(), true);
        s.import_kept(kept).unwrap();
        let not = bring(&s, p, "not", &one(), true);
        assert_eq!(s.take_out(None).unwrap(), 1);
        for id in [sent, working, later, kept] {
            assert!(s.session(id).is_ok() && s.import_of(id).unwrap().is_some());
        }
        assert!(s.import_kept(not).is_err(), "too late to write in it");
    }

    #[test]
    fn long_chats_go_in_steps_and_are_gone_at_once() {
        let (s, p) = store();
        let events: Vec<Event> = (0..AT_ONCE + 10).map(|n| event(n, "word")).collect();
        let a = bring(&s, p, "a", &events, true);
        let b = bring(&s, p, "b", &events, true);
        s.want_history(p).unwrap();
        s.remove_session(a).unwrap();
        assert!(s.session(a).is_err() && s.purging().unwrap());
        s.remove_project(p).unwrap();
        assert!(s.projects().unwrap().is_empty() && s.session(b).is_err());
        assert!(s.history_wanted().unwrap().is_empty());
        let mut steps = 0;
        while s.purge_some().unwrap() {
            steps += 1;
        }
        assert!(steps > 10, "{steps}");
        assert!(s.search_chats("word", 9).unwrap().is_empty());
        for t in [
            "sessions",
            "session_events",
            "projects",
            "chat_ends",
            "chat_imports",
        ] {
            let n: i64 = s
                .conn
                .query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 0, "{t}");
        }
    }
}
