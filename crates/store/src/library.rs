//! Search in all chats, saved prompts, a project's settings, schedules, and
//! what a chat was started with. The types are in `mellifer_core::library`.

use mellifer_core::Id;
use mellifer_core::library::{ProjectSettings, Prompt, Schedule};
use mellifer_core::said::{Said, parts};
use rusqlite::{OptionalExtension, params};

use crate::{Error, Result, Store, now};

/// Migration: chat text and its index, prompts, project settings, schedules.
/// Triggers clean up, so what deletes a chat needs to know nothing of them.
pub(crate) const SCHEMA: &str = r#"
CREATE TABLE chat_text (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    at INTEGER NOT NULL,
    who TEXT NOT NULL,
    text TEXT NOT NULL
);
CREATE INDEX chat_text_session ON chat_text(session_id, seq);
CREATE VIRTUAL TABLE chat_fts USING fts5(
    text, content='chat_text', content_rowid='id',
    tokenize='unicode61 remove_diacritics 2', prefix='2 3'
);
CREATE TRIGGER chat_text_in AFTER INSERT ON chat_text BEGIN
    INSERT INTO chat_fts(rowid, text) VALUES (new.id, new.text);
END;
CREATE TRIGGER chat_text_out AFTER DELETE ON chat_text BEGIN
    INSERT INTO chat_fts(chat_fts, rowid, text) VALUES ('delete', old.id, old.text);
END;
CREATE TABLE unread_text (
    id INTEGER PRIMARY KEY,
    session_id INTEGER NOT NULL,
    seq INTEGER NOT NULL
);
INSERT INTO unread_text (session_id, seq)
    SELECT session_id, seq FROM session_events ORDER BY at, session_id, seq;
ALTER TABLE sessions ADD COLUMN instructions TEXT;
ALTER TABLE sessions ADD COLUMN pair INTEGER;
CREATE TABLE project_settings (
    project_id INTEGER PRIMARY KEY,
    json TEXT NOT NULL
);
CREATE TABLE prompts (
    id INTEGER PRIMARY KEY,
    project_id INTEGER,
    name TEXT NOT NULL,
    text TEXT NOT NULL
);
CREATE TABLE schedules (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id INTEGER NOT NULL,
    json TEXT NOT NULL
);
CREATE TRIGGER session_out AFTER DELETE ON sessions BEGIN
    DELETE FROM chat_text WHERE session_id = old.id;
    DELETE FROM unread_text WHERE session_id = old.id;
    UPDATE sessions SET pair = NULL WHERE pair = old.id;
END;
CREATE TRIGGER project_out AFTER DELETE ON projects BEGIN
    DELETE FROM project_settings WHERE project_id = old.id;
    DELETE FROM prompts WHERE project_id = old.id;
    DELETE FROM schedules WHERE project_id = old.id;
END;
"#;

/// Somewhere in a chat where the words are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub session_id: Id,
    pub seq: i64,
    pub at: i64,
    /// The user wrote it, not the agent.
    pub mine: bool,
    /// The words with a little around them.
    pub text: String,
    /// Where the words are in `text`, in bytes.
    pub marks: Vec<(usize, usize)>,
}

/// The FTS5 query that finds every word of `q`, by how it starts. Nothing the
/// user types is query syntax.
fn query(q: &str) -> Option<String> {
    let words: Vec<String> = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{w}\"*"))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

const OPEN: char = '\u{2}';
const CLOSE: char = '\u{3}';

/// `text` on one line, and where its marked words are.
fn unmark(text: &str) -> (String, Vec<(usize, usize)>) {
    let mut out = String::new();
    let mut marks = Vec::new();
    let mut from = None;
    for ch in text.chars() {
        match ch {
            OPEN => from = Some(out.len()),
            CLOSE => marks.extend(from.take().map(|f| (f, out.len()))),
            c if c.is_whitespace() => {
                if !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            c => out.push(c),
        }
    }
    (out, marks)
}

impl Store {
    /// Make what an event says findable.
    pub(crate) fn read_text(&self, id: Id, seq: i64, at: i64, json: &str) -> Result<()> {
        // Most events are tool output: don't parse those.
        if !["\"mellifer_user\"", "\"assistant\"", "\"agentMessage\""]
            .iter()
            .any(|t| json.contains(t))
        {
            return Ok(());
        }
        let Ok(e) = serde_json::from_str(json) else {
            return Ok(());
        };
        for p in parts(&e) {
            let (who, text) = match p {
                Said::User(t) => ("you", t),
                Said::Agent(t) => ("agent", t),
                _ => continue,
            };
            self.conn
                .prepare_cached(
                    "INSERT INTO chat_text (session_id, seq, at, who, text) VALUES (?1,?2,?3,?4,?5)",
                )?
                .execute(params![id, seq, at, who, text])?;
        }
        Ok(())
    }

    /// Read some of the chats from before there was a search. True while
    /// there are more.
    pub fn read_old_text(&self, at_most: u32) -> Result<bool> {
        let tx = self.conn.unchecked_transaction()?;
        let mut st = tx.prepare(
            "SELECT u.id, e.session_id, e.seq, e.at, e.json FROM unread_text u \
             LEFT JOIN session_events e ON e.session_id=u.session_id AND e.seq=u.seq \
             ORDER BY u.id LIMIT ?1",
        )?;
        let mut rows = st.query([at_most])?;
        let mut last = None;
        while let Some(r) = rows.next()? {
            last = Some(r.get::<_, i64>(0)?);
            if let Some(json) = r.get::<_, Option<String>>(4)? {
                self.read_text(r.get(1)?, r.get(2)?, r.get(3)?, &json)?;
            }
        }
        drop(rows);
        drop(st);
        if let Some(last) = last {
            tx.execute("DELETE FROM unread_text WHERE id<=?1", [last])?;
        }
        tx.commit()?;
        Ok(last.is_some())
    }

    pub fn has_old_text(&self) -> Result<bool> {
        let sql = "SELECT EXISTS (SELECT 1 FROM unread_text)";
        Ok(self.conn.query_row(sql, [], |r| r.get(0))?)
    }

    /// Where every word of `q` was said, the newest first.
    pub fn search_chats(&self, q: &str, limit: u32) -> Result<Vec<Hit>> {
        let Some(q) = query(q) else {
            return Ok(Vec::new());
        };
        let mut st = self.conn.prepare_cached(
            "SELECT t.session_id, t.seq, t.at, t.who, \
             snippet(chat_fts, 0, char(2), char(3), '…', 24) \
             FROM chat_fts JOIN chat_text t ON t.id=chat_fts.rowid \
             WHERE chat_fts MATCH ?1 ORDER BY chat_fts.rowid DESC LIMIT ?2",
        )?;
        let rows = st.query_map(params![q, limit], |r| {
            let (text, marks) = unmark(&r.get::<_, String>(4)?);
            Ok(Hit {
                session_id: r.get(0)?,
                seq: r.get(1)?,
                at: r.get(2)?,
                mine: r.get::<_, String>(3)? == "you",
                text,
                marks,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- prompts ----

    pub fn prompts(&self) -> Result<Vec<Prompt>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT id, project_id, name, text FROM prompts ORDER BY name, id")?;
        let rows = st.query_map([], |r| {
            Ok(Prompt {
                id: r.get(0)?,
                project_id: r.get(1)?,
                name: r.get(2)?,
                text: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Add it, or change the one with its id.
    pub fn save_prompt(&self, p: &Prompt) -> Result<Prompt> {
        if let Some(id) = p.project_id {
            self.project(id)?;
        }
        let same = |o: &Prompt| o.id != p.id && o.name == p.name && o.project_id == p.project_id;
        if self.prompts()?.iter().any(same) {
            return Err(Error::Invalid(format!("There is already a /{}.", p.name)));
        }
        let mut p = p.clone();
        if p.id == 0 {
            self.conn.execute(
                "INSERT INTO prompts (project_id, name, text) VALUES (?1,?2,?3)",
                params![p.project_id, p.name, p.text],
            )?;
            p.id = self.conn.last_insert_rowid();
        } else {
            let n = self.conn.execute(
                "UPDATE prompts SET project_id=?2, name=?3, text=?4 WHERE id=?1",
                params![p.id, p.project_id, p.name, p.text],
            )?;
            if n == 0 {
                return Err(Error::NotFound("this prompt".into()));
            }
        }
        Ok(p)
    }

    pub fn remove_prompt(&self, id: Id) -> Result<()> {
        self.conn.execute("DELETE FROM prompts WHERE id=?1", [id])?;
        Ok(())
    }

    // ---- projects ----

    pub fn project_settings(&self, project: Id) -> Result<ProjectSettings> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM project_settings WHERE project_id=?1",
                [project],
                |r| r.get(0),
            )
            .optional()?;
        Ok(json
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default())
    }

    pub fn all_project_settings(&self) -> Result<Vec<(Id, ProjectSettings)>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT project_id, json FROM project_settings ORDER BY project_id")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
        let rows: Vec<(Id, String)> = rows.collect::<rusqlite::Result<_>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, j)| Some((id, serde_json::from_str(&j).ok()?)))
            .collect())
    }

    pub fn set_project_settings(&self, project: Id, s: &ProjectSettings) -> Result<()> {
        self.project(project)?;
        self.conn.execute(
            "INSERT INTO project_settings (project_id, json) VALUES (?1,?2) \
             ON CONFLICT (project_id) DO UPDATE SET json=excluded.json",
            params![project, serde_json::to_string(s).unwrap_or_default()],
        )?;
        Ok(())
    }

    // ---- chats ----

    /// What the project's standing instructions were when the chat began.
    pub fn instructions(&self, session: Id) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT instructions FROM sessions WHERE id=?1",
                [session],
                |r| r.get(0),
            )
            .optional()?
            .flatten())
    }

    pub fn set_instructions(&self, session: Id, text: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET instructions=?2 WHERE id=?1",
            params![session, text],
        )?;
        Ok(())
    }

    /// Two chats that answer the same message, until one of them is kept.
    pub fn set_pair(&self, a: Id, b: Option<Id>) -> Result<()> {
        self.conn
            .execute("UPDATE sessions SET pair=NULL WHERE id=?1 OR pair=?1", [a])?;
        if let Some(b) = b {
            self.conn.execute(
                "UPDATE sessions SET pair=CASE id WHEN ?1 THEN ?2 ELSE ?1 END WHERE id IN (?1,?2)",
                params![a, b],
            )?;
        }
        Ok(())
    }

    /// Both ways round.
    pub fn pairs(&self) -> Result<Vec<(Id, Id)>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT id, pair FROM sessions WHERE pair IS NOT NULL ORDER BY id")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The events of `from` up to `last` as the beginning of `to`. They cost
    /// nothing there.
    pub fn copy_events(&self, from: Id, last: i64, to: Id) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO session_events (session_id, seq, at, cost_usd, json) \
             SELECT ?3, seq, at, 0, json FROM session_events WHERE session_id=?1 AND seq<=?2",
            params![from, last, to],
        )?;
        tx.execute(
            "INSERT INTO chat_text (session_id, seq, at, who, text) \
             SELECT ?3, seq, at, who, text FROM chat_text WHERE session_id=?1 AND seq<=?2 \
             ORDER BY id",
            params![from, last, to],
        )?;
        tx.execute(
            "INSERT INTO unread_text (session_id, seq) \
             SELECT ?3, seq FROM unread_text WHERE session_id=?1 AND seq<=?2 ORDER BY id",
            params![from, last, to],
        )?;
        tx.commit()?;
        Ok(())
    }

    // ---- schedules ----

    pub fn schedules(&self) -> Result<Vec<Schedule>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT id, json FROM schedules ORDER BY id")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
        let rows: Vec<(Id, String)> = rows.collect::<rusqlite::Result<_>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, j)| {
                let s: Schedule = serde_json::from_str(&j).ok()?;
                Some(Schedule { id, ..s })
            })
            .collect())
    }

    pub fn schedule(&self, id: Id) -> Result<Schedule> {
        self.schedules()?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| Error::NotFound("this schedule".into()))
    }

    /// Add it, or change the one with its id.
    pub fn save_schedule(&self, s: &Schedule) -> Result<Schedule> {
        self.project(s.project_id)?;
        let json = serde_json::to_string(s).unwrap_or_default();
        let id = if s.id == 0 {
            self.conn.execute(
                "INSERT INTO schedules (project_id, json) VALUES (?1,?2)",
                params![s.project_id, json],
            )?;
            self.conn.last_insert_rowid()
        } else {
            let n = self.conn.execute(
                "UPDATE schedules SET project_id=?2, json=?3 WHERE id=?1",
                params![s.id, s.project_id, json],
            )?;
            if n == 0 {
                return Err(Error::NotFound("this schedule".into()));
            }
            s.id
        };
        self.schedule(id)
    }

    pub fn remove_schedule(&self, id: Id) -> Result<()> {
        self.conn
            .execute("DELETE FROM schedules WHERE id=?1", [id])?;
        Ok(())
    }

    pub(crate) fn read_new_text(&self, id: Id, json: &str) -> Result<()> {
        self.read_text(id, self.last_session_seq(id)?, now(), json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::SessionKind;
    use mellifer_core::library::When;

    fn user(t: &str) -> String {
        serde_json::json!({"type": "mellifer_user", "text": t}).to_string()
    }

    fn agent(t: &str) -> String {
        serde_json::json!({"type": "assistant", "message": {"content": [
            {"type": "text", "text": t}]}})
        .to_string()
    }

    fn chat(s: &Store) -> (Id, Id) {
        let p = s.add_project("web", "/src/web", None).unwrap();
        let c = s.add_session(p.id, SessionKind::Claude, "x").unwrap();
        (p.id, c.id)
    }

    #[test]
    fn chats_are_searched_as_words_begin() {
        let s = Store::open_in_memory().unwrap();
        let (_, c) = chat(&s);
        s.append_session_event(c, &user("Fix the login redirect"), 0.)
            .unwrap();
        s.append_session_event(c, &agent("The Café page\nredirects twice"), 0.)
            .unwrap();
        let hits = s.search_chats("redir", 9).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!((hits[0].seq, hits[0].mine), (2, false));
        assert_eq!(hits[0].text, "The Café page redirects twice");
        let (a, b) = hits[0].marks[0];
        assert_eq!(&hits[0].text[a..b], "redirects");
        assert_eq!(s.search_chats("cafe TWICE", 9).unwrap().len(), 1);
        // Query syntax is only text.
        for q in ["\"", "a OR", "text:fix", "NEAR(", "*", "-login", ""] {
            s.search_chats(q, 9).unwrap();
        }
        assert_eq!(s.search_chats("-login", 9).unwrap().len(), 1);
        s.remove_session(c).unwrap();
        assert!(s.search_chats("login", 9).unwrap().is_empty());
    }

    #[test]
    fn chats_from_before_are_read() {
        let s = Store::open_in_memory().unwrap();
        let (_, c) = chat(&s);
        for i in 0..5 {
            let json = agent(&format!("old words {i}"));
            s.conn
                .execute(
                    "INSERT INTO session_events (session_id, seq, at, cost_usd, json) \
                     VALUES (?1,?2,1,0,?3)",
                    params![c, i, json],
                )
                .unwrap();
        }
        s.conn
            .execute_batch(
                "INSERT INTO unread_text (session_id, seq) SELECT session_id, seq FROM session_events",
            )
            .unwrap();
        assert!(s.search_chats("old", 9).unwrap().is_empty());
        assert!(s.read_old_text(3).unwrap());
        assert_eq!(s.search_chats("old", 9).unwrap().len(), 3);
        assert!(s.read_old_text(3).unwrap());
        assert!(!s.read_old_text(3).unwrap());
        assert_eq!(s.search_chats("old", 9).unwrap().len(), 5);
    }

    #[test]
    fn a_branch_begins_with_the_same_events() {
        let s = Store::open_in_memory().unwrap();
        let (p, a) = chat(&s);
        for t in ["one", "two", "three"] {
            s.append_session_event(a, &user(t), 0.5).unwrap();
        }
        let b = s.add_session(p, SessionKind::Claude, "y").unwrap().id;
        s.copy_events(a, 2, b).unwrap();
        assert_eq!(s.session_events(b, 0, 9).unwrap().len(), 2);
        assert_eq!(s.session(b).unwrap().cost_usd, 0.);
        assert_eq!(s.search_chats("two", 9).unwrap().len(), 2);
        // The old chat is as it was.
        assert_eq!(s.session_events(a, 0, 9).unwrap().len(), 3);
    }

    #[test]
    fn a_projects_things_go_with_it() {
        let s = Store::open_in_memory().unwrap();
        let (p, a) = chat(&s);
        let b = s.add_session(p, SessionKind::Codex, "y").unwrap().id;
        s.set_pair(a, Some(b)).unwrap();
        assert_eq!(s.pairs().unwrap(), [(a, b), (b, a)]);
        s.remove_session(b).unwrap();
        assert!(s.pairs().unwrap().is_empty());

        let settings = ProjectSettings {
            instructions: "Be brief".into(),
            ..Default::default()
        };
        s.set_project_settings(p, &settings).unwrap();
        assert_eq!(s.project_settings(p).unwrap(), settings);
        let prompt = Prompt {
            name: "review".into(),
            text: "x".into(),
            project_id: Some(p),
            id: 0,
        };
        let saved = s.save_prompt(&prompt).unwrap();
        assert!(s.save_prompt(&prompt).is_err(), "the name is taken");
        s.save_prompt(&Prompt {
            project_id: None,
            ..prompt.clone()
        })
        .unwrap();
        s.save_prompt(&Prompt {
            text: "y".into(),
            ..saved
        })
        .unwrap();
        let sch = Schedule {
            id: 0,
            project_id: p,
            name: "n".into(),
            prompt: "p".into(),
            kind: SessionKind::Claude,
            options: Default::default(),
            when: When::Every { minutes: 60 },
            cap_usd: None,
            paused: false,
            next_at: None,
            last_at: None,
            last_session: None,
            running: false,
            spent_usd: 0.,
            failures: 0,
            note: None,
        };
        let sch = s.save_schedule(&sch).unwrap();
        assert!(sch.id > 0);
        s.remove_project(p).unwrap();
        assert!(s.schedules().unwrap().is_empty());
        assert_eq!(s.prompts().unwrap().len(), 1);
        assert_eq!(s.project_settings(p).unwrap(), Default::default());
    }
}
