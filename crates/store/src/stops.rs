//! Answers that were stopped here, and whose box doesn't know of it yet.

use mellifer_core::Id;
use rusqlite::params;

use crate::{Result, Store, now};

/// `name`: what the answer is called on the box. Kept without the chat, which
/// may be deleted before the box is there again.
pub(crate) const TABLES: &str = "
    CREATE TABLE box_stops (
        name       TEXT PRIMARY KEY,
        box        TEXT NOT NULL,
        session_id INTEGER NOT NULL,
        at         INTEGER NOT NULL
    );
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoxStop {
    pub name: String,
    pub box_name: String,
    pub session: Id,
    pub at: i64,
}

impl Store {
    pub fn add_box_stop(&self, name: &str, box_name: &str, session: Id) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO box_stops (name, box, session_id, at) VALUES (?1, ?2, ?3, ?4)",
            params![name, box_name, session, now()],
        )?;
        Ok(())
    }

    pub fn forget_box_stop(&self, name: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM box_stops WHERE name=?1", [name])?;
        Ok(())
    }

    /// Oldest first.
    pub fn box_stops(&self) -> Result<Vec<BoxStop>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT name, box, session_id, at FROM box_stops ORDER BY at, name")?;
        let rows = st.query_map([], |r| {
            Ok(BoxStop {
                name: r.get(0)?,
                box_name: r.get(1)?,
                session: r.get(2)?,
                at: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_is_kept_until_the_box_knows() {
        let s = Store::open_in_memory().unwrap();
        s.add_box_stop("chat-1", "far", 7).unwrap();
        s.add_box_stop("chat-1", "far", 7).unwrap();
        s.add_box_stop("chat-2", "far", 8).unwrap();
        let of = |s: &Store| -> Vec<Id> {
            let all = s.box_stops().unwrap();
            all.iter().map(|b| b.session).collect()
        };
        assert_eq!(of(&s), [7, 8]);
        s.forget_box_stop("chat-1").unwrap();
        assert_eq!(of(&s), [8]);
    }
}
