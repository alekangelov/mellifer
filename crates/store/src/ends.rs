//! How chats ended, and which of those ends the user has seen.

use mellifer_core::Id;
use mellifer_core::ends::{ChatEnd, How};
use rusqlite::{Row, params};

use crate::{Result, Store, now};

fn row(r: &Row<'_>) -> rusqlite::Result<ChatEnd> {
    Ok(ChatEnd {
        id: r.get(0)?,
        session_id: r.get(1)?,
        at: r.get(2)?,
        how: How::parse(&r.get::<_, String>(3)?),
        text: r.get(4)?,
        files: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
        cost_usd: r.get(6)?,
        box_name: r.get(7)?,
    })
}

const FIELDS: &str = "e.id, e.session_id, e.at, e.how, e.text, e.files, e.cost_usd, e.box_name";

/// The number of the last event and the costs, without reading the chat.
pub(crate) const ADD: &str = "\
    INSERT INTO chat_ends (session_id, seq, at, how, text, files, cost_usd, box_name) \
    SELECT ?1, (SELECT COALESCE(MAX(seq), 0) FROM session_events WHERE session_id=?1), \
    ?2, ?3, ?4, ?5, (SELECT COALESCE(SUM(cost_usd), 0) FROM session_events \
    WHERE session_id=?1 AND cost_usd != 0 AND seq > \
    (SELECT COALESCE(MAX(seq), 0) FROM chat_ends WHERE session_id=?1)), ?6";

impl Store {
    /// The last event that belongs to an answer which has ended.
    pub fn last_end_seq(&self, session: Id) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM chat_ends WHERE session_id=?1",
            [session],
            |r| r.get(0),
        )?)
    }

    /// An answer ended now. Its cost is that of the events since the last end;
    /// `id`, `at` and `cost_usd` of `e` are not looked at.
    pub fn add_chat_end(&self, e: &ChatEnd) -> Result<()> {
        self.conn.execute(
            ADD,
            params![
                e.session_id,
                now(),
                e.how.as_str(),
                e.text,
                serde_json::to_string(&e.files).unwrap_or_else(|_| "[]".into()),
                e.box_name
            ],
        )?;
        Ok(())
    }

    /// The chat's last end, 0 when it has none.
    pub fn last_end(&self, session: Id) -> Result<Id> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(MAX(id), 0) FROM chat_ends WHERE session_id=?1",
            [session],
            |r| r.get(0),
        )?)
    }

    /// The user has seen how the chat ended, up to the end `end`.
    pub fn see_chat(&self, session: Id, end: Id) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET seen_end=MAX(seen_end, ?2) WHERE id=?1",
            params![session, end],
        )?;
        Ok(())
    }

    /// The last end of every chat that waits for the user to look at it.
    pub fn unread(&self) -> Result<Vec<ChatEnd>> {
        let mut st = self.conn.prepare_cached(&format!(
            "SELECT {FIELDS} FROM chat_ends e JOIN sessions s ON s.id=e.session_id \
             WHERE e.id > s.seen_end AND e.how != 'stopped' AND s.state != 'working' \
             AND e.id = (SELECT MAX(id) FROM chat_ends WHERE session_id=s.id) ORDER BY e.id"
        ))?;
        let rows = st.query_map([], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Everything that ended since `since`, also what the user stopped: its
    /// changes are there.
    pub fn all_chat_ends(&self, since: i64) -> Result<Vec<ChatEnd>> {
        let mut st = self.conn.prepare_cached(&format!(
            "SELECT {FIELDS} FROM chat_ends e WHERE e.at >= ?1 ORDER BY e.id"
        ))?;
        let rows = st.query_map([since], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// What ended from `since` up to and with `until`, oldest first. Not what
    /// the user stopped.
    pub fn chat_ends(&self, since: i64, until: i64) -> Result<Vec<ChatEnd>> {
        let mut st = self.conn.prepare_cached(&format!(
            "SELECT {FIELDS} FROM chat_ends e \
             WHERE e.at >= ?1 AND e.at <= ?2 AND e.how != 'stopped' ORDER BY e.id"
        ))?;
        let rows = st.query_map([since, until], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::{SessionKind, SessionState};

    fn chat() -> (Store, Id) {
        let s = Store::open_in_memory().unwrap();
        let p = s.add_project("web", "/src/web", None).unwrap();
        let c = s.add_session(p.id, SessionKind::Claude, "x").unwrap();
        (s, c.id)
    }

    fn end(s: &Store, session_id: Id, how: How) {
        let e = ChatEnd {
            session_id,
            how,
            text: "ok".into(),
            files: vec!["a.rs".into()],
            ..Default::default()
        };
        s.add_chat_end(&e).unwrap();
    }

    #[test]
    fn a_chat_is_unread_until_it_is_seen() {
        let (s, id) = chat();
        s.append_session_event(id, "{}", 0.25).unwrap();
        s.append_session_event(id, "{}", 0.5).unwrap();
        end(&s, id, How::Done);
        let u = s.unread().unwrap();
        assert_eq!((u.len(), u[0].cost_usd), (1, 0.75));
        assert_eq!(
            (u[0].how, u[0].files.as_slice()),
            (How::Done, &["a.rs".to_string()][..])
        );
        assert_eq!(s.last_end_seq(id).unwrap(), 2);

        // Only the last end counts, with its own cost.
        s.append_session_event(id, "{}", 0.125).unwrap();
        end(&s, id, How::Asks);
        let last = s.unread().unwrap().remove(0);
        assert_eq!((last.how, last.cost_usd), (How::Asks, 0.125));
        s.see_chat(id, u[0].id).unwrap();
        assert_eq!(s.unread().unwrap().len(), 1, "the newer one wasn't seen");
        s.see_chat(id, last.id).unwrap();
        s.see_chat(id, 0).unwrap();
        assert!(s.unread().unwrap().is_empty());

        // It answers again, and then the user stops it.
        end(&s, id, How::Done);
        s.set_session_state(id, SessionState::Working, None)
            .unwrap();
        assert!(s.unread().unwrap().is_empty());
        end(&s, id, How::Stopped);
        s.set_session_state(id, SessionState::Idle, None).unwrap();
        assert!(s.unread().unwrap().is_empty());
        assert_eq!(s.chat_ends(0, i64::MAX).unwrap().len(), 3);
        assert!(s.chat_ends(0, 1).unwrap().is_empty());

        s.remove_session(id).unwrap();
        assert!(s.chat_ends(0, i64::MAX).unwrap().is_empty());
    }

    #[test]
    fn an_end_without_any_event() {
        let (s, id) = chat();
        end(&s, id, How::Failed);
        assert_eq!(s.unread().unwrap()[0].cost_usd, 0.0);
    }

    #[test]
    fn a_restart_in_the_middle_is_news() {
        let (s, id) = chat();
        s.set_session_state(id, SessionState::Working, None)
            .unwrap();
        s.recover_interrupted().unwrap();
        let u = s.unread().unwrap();
        assert_eq!((u.len(), u[0].how), (1, How::Failed));
        assert!(u[0].text.contains("restarted"));
        // Once.
        s.recover_interrupted().unwrap();
        assert_eq!(s.chat_ends(0, i64::MAX).unwrap().len(), 1);
    }

    #[test]
    fn chats_from_before_are_read() {
        let (s, id) = chat();
        s.append_session_event(id, "{}", 4.0).unwrap();
        s.conn
            .execute_batch("DROP TABLE chat_ends; ALTER TABLE sessions DROP COLUMN seen_end;")
            .unwrap();
        s.conn.execute_batch(crate::ENDS).unwrap();
        assert!(s.unread().unwrap().is_empty());
        s.append_session_event(id, "{}", 0.5).unwrap();
        end(&s, id, How::Done);
        assert_eq!(s.unread().unwrap()[0].cost_usd, 0.5);
    }
}
