//! The pull request each chat follows.

use mellifer_core::Id;
use mellifer_core::ship::PullRequest;
use rusqlite::params;

use crate::{Error, Result, Store};

/// As JSON, so that it can grow. `changed`: when anything in it was last
/// different.
pub(crate) const TABLES: &str = "
    CREATE TABLE chat_prs (
        session_id INTEGER PRIMARY KEY,
        pr         TEXT NOT NULL,
        changed    INTEGER NOT NULL
    );
";

impl Store {
    /// The chat follows this one from now on. A chat that is gone follows
    /// nothing.
    pub fn follow_pr(&self, session: Id, pr: &PullRequest, changed: i64) -> Result<()> {
        let json = serde_json::to_string(pr).map_err(|e| Error::Invalid(e.to_string()))?;
        self.conn.execute(
            "INSERT OR REPLACE INTO chat_prs (session_id, pr, changed) \
             SELECT id, ?2, ?3 FROM sessions WHERE id=?1",
            params![session, json, changed],
        )?;
        Ok(())
    }

    pub fn forget_pr(&self, session: Id) -> Result<()> {
        self.conn
            .execute("DELETE FROM chat_prs WHERE session_id=?1", [session])?;
        Ok(())
    }

    /// All that chats follow. One that can't be read is left out.
    pub fn followed_prs(&self) -> Result<Vec<(Id, PullRequest, i64)>> {
        let mut st = self
            .conn
            .prepare("SELECT session_id, pr, changed FROM chat_prs ORDER BY session_id")?;
        let rows = st.query_map([], |r| {
            Ok((r.get(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
        })?;
        let all = rows.collect::<rusqlite::Result<Vec<(Id, String, i64)>>>()?;
        let read = |(id, json, at): (Id, String, i64)| {
            let pr = serde_json::from_str(&json).ok()?;
            Some((id, pr, at))
        };
        Ok(all.into_iter().filter_map(read).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::SessionKind;

    #[test]
    fn a_chat_follows_one_until_it_is_gone() {
        let s = Store::open_in_memory().unwrap();
        let p = s.add_project("web", "/src/web", None).unwrap();
        let c = s.add_session(p.id, SessionKind::Claude, "x").unwrap();
        let mut pr = PullRequest {
            number: 7,
            ..PullRequest::default()
        };
        s.follow_pr(c.id, &pr, 5).unwrap();
        pr.number = 8;
        s.follow_pr(c.id, &pr, 6).unwrap();
        assert_eq!(s.followed_prs().unwrap(), [(c.id, pr.clone(), 6)]);
        s.remove_session(c.id).unwrap();
        assert!(s.followed_prs().unwrap().is_empty());
        // An answer that comes after it.
        s.follow_pr(c.id, &pr, 7).unwrap();
        assert!(s.followed_prs().unwrap().is_empty());
    }
}
