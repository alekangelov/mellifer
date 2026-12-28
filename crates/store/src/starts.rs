//! Which files the user allowed to start programs, for each repository.

use rusqlite::params;

use crate::{Result, Store, now};

/// `items` is the daemon's own JSON: names, and sums over their content.
pub(crate) const TABLES: &str = r#"
    CREATE TABLE allowed_starts (
        repo TEXT NOT NULL,
        print TEXT NOT NULL,
        items TEXT NOT NULL,
        at INTEGER NOT NULL,
        PRIMARY KEY (repo, print)
    ) WITHOUT ROWID;
"#;

/// Who said yes, as they call themselves.
pub(crate) const BY: &str = "ALTER TABLE allowed_starts ADD COLUMN by TEXT NOT NULL DEFAULT '';";

/// One yes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedStart {
    pub items: String,
    pub at: i64,
    pub by: String,
}

/// Older ones of a repository are forgotten: it asks again.
const KEPT: u32 = 50;

impl Store {
    /// Every yes in `repo`, the newest first.
    pub fn allowed_starts(&self, repo: &str) -> Result<Vec<AllowedStart>> {
        let mut st = self.conn.prepare_cached(
            "SELECT items, at, by FROM allowed_starts WHERE repo=?1 ORDER BY at DESC, print",
        )?;
        let rows = st.query_map([repo], |r| {
            Ok(AllowedStart {
                items: r.get(0)?,
                at: r.get(1)?,
                by: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn allow_starts(&self, repo: &str, print: &str, items: &str, by: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO allowed_starts (repo, print, items, at, by)
                VALUES (?1,?2,?3,?4,?5)",
            params![repo, print, items, now(), by],
        )?;
        self.conn.execute(
            "DELETE FROM allowed_starts WHERE repo=?1 AND print NOT IN
                (SELECT print FROM allowed_starts WHERE repo=?1 ORDER BY at DESC LIMIT ?2)",
            params![repo, KEPT],
        )?;
        Ok(())
    }

    /// Take back every yes in `repo`. How many there were.
    pub fn forget_starts(&self, repo: &str) -> Result<usize> {
        let n = self
            .conn
            .execute("DELETE FROM allowed_starts WHERE repo=?1", [repo])?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_yes_is_for_one_repository_and_can_be_taken_back() {
        let s = Store::open_in_memory().unwrap();
        let items = |r: &str| {
            let all = s.allowed_starts(r).unwrap().into_iter();
            all.map(|a| (a.items, a.by)).collect::<Vec<_>>()
        };
        s.allow_starts("/a", "1", "[1]", "app").unwrap();
        s.allow_starts("/a", "1", "[1]", "app").unwrap();
        s.allow_starts("/b", "1", "[2]", "cli").unwrap();
        assert_eq!(items("/a"), [("[1]".into(), "app".into())]);
        assert_eq!(s.forget_starts("/a").unwrap(), 1);
        assert!(s.allowed_starts("/a").unwrap().is_empty());
        assert_eq!(items("/b"), [("[2]".into(), "cli".into())]);
        for n in 0..60 {
            s.allow_starts("/a", &n.to_string(), "[]", "").unwrap();
        }
        assert_eq!(s.allowed_starts("/a").unwrap().len(), KEPT as usize);
    }
}
