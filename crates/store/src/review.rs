//! What the user wrote about an agent's changes, and which they have seen.

use mellifer_core::Id;
use rusqlite::{OptionalExtension, Row, params};

use crate::{Error, Result, Store, now};

pub(crate) const TABLES: &str = r#"
    CREATE TABLE review_comments (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        goal INTEGER NOT NULL,
        of INTEGER NOT NULL,
        path TEXT NOT NULL,
        line INTEGER,
        removed INTEGER NOT NULL DEFAULT 0,
        quote TEXT NOT NULL,
        text TEXT NOT NULL,
        by_agent INTEGER NOT NULL DEFAULT 0,
        sent INTEGER NOT NULL DEFAULT 0,
        done INTEGER NOT NULL DEFAULT 0,
        at INTEGER NOT NULL
    );
    CREATE INDEX review_comments_of ON review_comments(of, goal);
    CREATE TABLE review_seen (
        of INTEGER NOT NULL,
        goal INTEGER NOT NULL,
        hunk TEXT NOT NULL,
        at INTEGER NOT NULL,
        PRIMARY KEY (of, goal, hunk)
    ) WITHOUT ROWID;
"#;

/// Marks older than this are of changes that are long gone.
const FORGET: i64 = 180 * 86_400;

/// Whose changes: a chat's or a goal's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reviewed {
    pub goal: bool,
    pub id: Id,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Remark {
    pub id: Id,
    pub path: String,
    /// Where it was found last.
    pub line: Option<u32>,
    pub removed: bool,
    pub quote: String,
    pub text: String,
    pub by_agent: bool,
    pub sent: bool,
    pub done: bool,
}

fn row(r: &Row<'_>) -> rusqlite::Result<Remark> {
    Ok(Remark {
        id: r.get("id")?,
        path: r.get("path")?,
        line: r.get("line")?,
        removed: r.get("removed")?,
        quote: r.get("quote")?,
        text: r.get("text")?,
        by_agent: r.get("by_agent")?,
        sent: r.get("sent")?,
        done: r.get("done")?,
    })
}

/// The start of a hunk's id, `<hash>@`.
fn hash_of(hunk: &str) -> &str {
    hunk.split_inclusive('@').next().unwrap_or(hunk)
}

impl Store {
    /// Oldest first.
    pub fn remarks(&self, of: Reviewed) -> Result<Vec<Remark>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT * FROM review_comments WHERE of=?1 AND goal=?2 ORDER BY id")?;
        let rows = st.query_map(params![of.id, of.goal], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn remark(&self, of: Reviewed, id: Id) -> Result<Remark> {
        self.conn
            .query_row(
                "SELECT * FROM review_comments WHERE id=?1 AND of=?2 AND goal=?3",
                params![id, of.id, of.goal],
                row,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound("the comment".into()))
    }

    /// Write `r`, or change the one with its id.
    pub fn save_remark(&self, of: Reviewed, r: &Remark) -> Result<Remark> {
        if r.id == 0 {
            // For sessions there is no foreign key, as goals are in here too.
            match of.goal {
                true => drop(self.goal(of.id)?),
                false => drop(self.session(of.id)?),
            }
            self.conn.execute(
                "INSERT INTO review_comments (goal, of, path, line, removed, quote, text, \
                 by_agent, sent, done, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    of.goal,
                    of.id,
                    r.path,
                    r.line,
                    r.removed,
                    r.quote,
                    r.text,
                    r.by_agent,
                    r.sent,
                    r.done,
                    now()
                ],
            )?;
            return self.remark(of, self.conn.last_insert_rowid());
        }
        self.remark(of, r.id)?;
        // Who wrote it stays as it is.
        self.conn.execute(
            "UPDATE review_comments SET path=?2, line=COALESCE(?3, line), removed=?4, quote=?5, \
             text=?6, sent=?7, done=?8 WHERE id=?1",
            params![
                r.id, r.path, r.line, r.removed, r.quote, r.text, r.sent, r.done
            ],
        )?;
        self.remark(of, r.id)
    }

    pub fn remove_remark(&self, of: Reviewed, id: Id) -> Result<Remark> {
        let r = self.remark(of, id)?;
        self.conn
            .execute("DELETE FROM review_comments WHERE id=?1", [id])?;
        Ok(r)
    }

    /// A comment was found on another line, or in a file with a new name.
    pub fn move_remark(&self, id: Id, path: &str, line: u32) -> Result<()> {
        self.conn.execute(
            "UPDATE review_comments SET path=?2, line=?3 WHERE id=?1",
            params![id, path, line],
        )?;
        Ok(())
    }

    /// Mark a comment as sent. False if it was already: somebody else sends it.
    pub fn send_remark(&self, id: Id, sent: bool) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE review_comments SET sent=?2 WHERE id=?1 AND sent!=?2",
            params![id, sent],
        )?;
        Ok(n > 0)
    }

    pub fn seen_hunks(&self, of: Reviewed) -> Result<Vec<String>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT hunk FROM review_seen WHERE of=?1 AND goal=?2 ORDER BY hunk")?;
        let rows = st.query_map(params![of.id, of.goal], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn see_hunks(&self, of: Reviewed, hunks: &[String], seen: bool) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for h in hunks {
            match seen {
                true => tx.execute(
                    "INSERT OR REPLACE INTO review_seen (of, goal, hunk, at) VALUES (?1, ?2, ?3, ?4)",
                    params![of.id, of.goal, h, now()],
                )?,
                // Under all its lines: it may have been seen on another one.
                false => tx.execute(
                    "DELETE FROM review_seen WHERE of=?1 AND goal=?2 \
                     AND (hunk=?3 OR substr(hunk, 1, length(?4))=?4)",
                    params![of.id, of.goal, h, hash_of(h)],
                )?,
            };
        }
        tx.execute("DELETE FROM review_seen WHERE at < ?1", [now() - FORGET])?;
        tx.commit()?;
        Ok(())
    }

    /// The number of a deleted chat is given again: nothing may be left of it.
    pub(crate) fn forget_review(&self, session: Id) -> Result<()> {
        for t in [
            "review_comments",
            "review_seen",
            "review_trees",
            "review_undos",
        ] {
            self.conn.execute(
                &format!("DELETE FROM {t} WHERE of=?1 AND goal=0"),
                [session],
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::SessionKind;

    #[test]
    fn comments_and_marks_go_with_their_chat() {
        let t = tempfile::tempdir().unwrap();
        let s = Store::open(&t.path().join("m.db")).unwrap();
        let p = s.add_project("p", "/p", None).unwrap().id;
        let chat = s.add_session(p, SessionKind::Claude, "a").unwrap().id;
        let of = Reviewed {
            goal: false,
            id: chat,
        };
        let mut r = Remark {
            path: "a.rs".into(),
            line: Some(4),
            quote: "x".into(),
            text: "why?".into(),
            by_agent: true,
            ..Remark::default()
        };
        r = s.save_remark(of, &r).unwrap();
        assert!(r.id > 0);
        r.text = "why not?".into();
        r.by_agent = false;
        // The app shows it as gone: where it was is kept.
        r.line = None;
        let r = s.save_remark(of, &r).unwrap();
        assert_eq!(
            (&r.text[..], r.by_agent, r.line),
            ("why not?", true, Some(4))
        );
        assert_eq!(s.remarks(of).unwrap(), std::slice::from_ref(&r));
        assert!(s.send_remark(r.id, true).unwrap());
        assert!(!s.send_remark(r.id, true).unwrap());
        // Another chat's comment can't be changed through this one.
        let other = Reviewed {
            goal: true,
            id: chat,
        };
        assert!(s.save_remark(other, &r).is_err());
        assert!(s.remove_remark(other, r.id).is_err());
        assert!(s.save_remark(other, &Remark::default()).is_err());

        let all = ["b".to_string(), "a".into()];
        s.see_hunks(of, &all, true).unwrap();
        s.see_hunks(of, &all, true).unwrap();
        s.see_hunks(of, &all[..1], false).unwrap();
        assert_eq!(s.seen_hunks(of).unwrap(), ["a"]);
        assert_eq!(s.seen_hunks(other).unwrap(), [""; 0]);
        let lines = ["x@1.t".to_string(), "x@5.u".into(), "xy@1.t".into()];
        s.see_hunks(of, &lines, true).unwrap();
        s.see_hunks(of, &lines[..1], false).unwrap();
        assert_eq!(s.seen_hunks(of).unwrap(), ["a", "xy@1.t"]);

        s.remove_session(chat).unwrap();
        let again = s.add_session(p, SessionKind::Claude, "b").unwrap().id;
        assert_eq!(again, chat);
        assert_eq!(s.remarks(of).unwrap(), []);
        assert_eq!(s.seen_hunks(of).unwrap(), [""; 0]);
    }
}
