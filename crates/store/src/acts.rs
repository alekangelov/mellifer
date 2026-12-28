//! What a folder looked like before a chat's messages, and what was undone.

use mellifer_core::Id;
use rusqlite::{OptionalExtension, Row, params};

use crate::{Error, Result, Reviewed, Store, now};

/// `review_home` has a name for this store that no other has: several can
/// note things in the same repository or on the same box.
pub(crate) const TABLES: &str = r#"
    CREATE TABLE review_home (name TEXT NOT NULL);
    INSERT INTO review_home VALUES (lower(hex(randomblob(6))));
    CREATE TABLE review_trees (
        of INTEGER NOT NULL,
        goal INTEGER NOT NULL DEFAULT 0,
        project_id INTEGER NOT NULL,
        first TEXT,
        last TEXT,
        why TEXT,
        PRIMARY KEY (of, goal)
    ) WITHOUT ROWID;
    CREATE TABLE review_runs (place TEXT PRIMARY KEY, runs TEXT NOT NULL) WITHOUT ROWID;
    CREATE TABLE review_undos (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        of INTEGER NOT NULL,
        goal INTEGER NOT NULL,
        box_name TEXT,
        path TEXT NOT NULL,
        done INTEGER NOT NULL DEFAULT 0,
        "commit" TEXT,
        at INTEGER NOT NULL
    );
"#;

/// Undos older than this can't be taken back: their copies are gone.
const FORGET: i64 = 60 * 86_400;

/// How the folder of a chat was, as git trees.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Trees {
    pub project_id: Id,
    /// Before the chat's first message. `None`: nobody knows.
    pub first: Option<String>,
    /// Before the last one.
    pub last: Option<String>,
    /// Why there is no `last`.
    pub why: Option<String>,
}

/// Something that was undone, or is about to be.
#[derive(Debug, Clone, PartialEq)]
pub struct UndoNote {
    pub id: Id,
    pub of: Reviewed,
    /// Where: a box, or this computer.
    pub box_name: Option<String>,
    pub path: String,
    pub done: bool,
    /// The commit that did it, on a goal's branch.
    pub commit: Option<String>,
}

fn row(r: &Row<'_>) -> rusqlite::Result<UndoNote> {
    Ok(UndoNote {
        id: r.get("id")?,
        of: Reviewed {
            goal: r.get("goal")?,
            id: r.get("of")?,
        },
        box_name: r.get("box_name")?,
        path: r.get("path")?,
        done: r.get("done")?,
        commit: r.get("commit")?,
    })
}

impl Store {
    pub fn review_home(&self) -> Result<String> {
        Ok(self
            .conn
            .query_row("SELECT name FROM review_home", [], |r| r.get(0))?)
    }

    pub fn trees(&self, session: Id) -> Result<Option<Trees>> {
        let q = "SELECT project_id, first, last, why FROM review_trees WHERE of=?1 AND goal=0";
        Ok(self
            .conn
            .query_row(q, [session], |r| {
                Ok(Trees {
                    project_id: r.get(0)?,
                    first: r.get(1)?,
                    last: r.get(2)?,
                    why: r.get(3)?,
                })
            })
            .optional()?)
    }

    pub fn set_trees(&self, session: Id, t: &Trees) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO review_trees (of, project_id, first, last, why) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![session, t.project_id, t.first, t.last, t.why],
        )?;
        Ok(())
    }

    /// The chats with a snapshot in a folder on that box, or here.
    pub fn chats_with_trees(&self, box_name: Option<&str>) -> Result<Vec<Id>> {
        let mut st = self.conn.prepare_cached(
            "SELECT t.of FROM review_trees t JOIN projects p ON p.id = t.project_id \
             WHERE t.goal=0 AND p.box_name IS ?1",
        )?;
        let rows = st.query_map([box_name], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// What a commit ran at `place` before agents worked there.
    pub fn runs_before(&self, place: &str) -> Result<Option<String>> {
        let q = "SELECT runs FROM review_runs WHERE place=?1";
        Ok(self.conn.query_row(q, [place], |r| r.get(0)).optional()?)
    }

    /// Note it, unless something is noted already.
    pub fn note_runs(&self, place: &str, runs: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO review_runs (place, runs) VALUES (?1, ?2)",
            [place, runs],
        )?;
        Ok(())
    }

    /// The user has accepted these too, with `sep` between them. The last few
    /// count: worktrees can have different ones.
    pub fn accept_runs(&self, place: &str, runs: &str, sep: char) -> Result<()> {
        let had = self.runs_before(place)?.unwrap_or_default();
        let mut all: Vec<&str> = had.split(sep).filter(|r| *r != runs).collect();
        all.push(runs);
        let from = all.len().saturating_sub(8);
        self.conn.execute(
            "INSERT OR REPLACE INTO review_runs (place, runs) VALUES (?1, ?2)",
            [place, &all[from..].join(&sep.to_string())],
        )?;
        Ok(())
    }

    /// As if nothing had been noted there.
    pub fn forget_runs(&self, place: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM review_runs WHERE place=?1", [place])?;
        Ok(())
    }

    /// The places that begin with `start`, without it.
    pub fn runs_places(&self, start: &str) -> Result<Vec<String>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT place FROM review_runs WHERE substr(place, 1, ?1) = ?2")?;
        let n = start.chars().count();
        let rows = st.query_map(params![n as i64, start], |r| r.get::<_, String>(0))?;
        let all = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(all.iter().map(|p| p[start.len()..].to_string()).collect())
    }

    /// Before anything is undone, so that it can be found after a crash.
    pub fn add_undo(&self, of: Reviewed, box_name: Option<&str>, path: &str) -> Result<Id> {
        self.conn
            .execute("DELETE FROM review_undos WHERE at < ?1", [now() - FORGET])?;
        self.conn.execute(
            "INSERT INTO review_undos (of, goal, box_name, path, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![of.id, of.goal, box_name, path, now()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn undo_note(&self, id: Id) -> Result<UndoNote> {
        self.conn
            .query_row("SELECT * FROM review_undos WHERE id=?1", [id], row)
            .optional()?
            .ok_or_else(|| Error::NotFound("what was undone".into()))
    }

    pub fn undo_done(&self, id: Id, commit: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE review_undos SET done=1, \"commit\"=?2 WHERE id=?1",
            params![id, commit],
        )?;
        Ok(())
    }

    pub fn drop_undo(&self, id: Id) -> Result<()> {
        self.conn
            .execute("DELETE FROM review_undos WHERE id=?1", [id])?;
        Ok(())
    }

    /// Those nobody knows the end of.
    pub fn open_undos(&self) -> Result<Vec<UndoNote>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT * FROM review_undos WHERE done=0 ORDER BY id")?;
        let rows = st.query_map([], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::SessionKind;

    #[test]
    fn snapshots_and_undos_go_with_their_chat() {
        let t = tempfile::tempdir().unwrap();
        let s = Store::open(&t.path().join("m.db")).unwrap();
        let home = s.review_home().unwrap();
        assert!(home.len() == 12 && home.bytes().all(|b| b.is_ascii_alphanumeric()));
        let p = s.add_project("p", "/p", None).unwrap().id;
        let chat = s.add_session(p, SessionKind::Claude, "a").unwrap().id;
        assert_eq!(s.trees(chat).unwrap(), None);
        let trees = Trees {
            project_id: p,
            first: Some("a".into()),
            last: None,
            why: Some("No git.".into()),
        };
        s.set_trees(chat, &trees).unwrap();
        s.set_trees(chat, &trees).unwrap();
        assert_eq!(s.trees(chat).unwrap(), Some(trees));
        assert_eq!(s.chats_with_trees(None).unwrap(), [chat]);
        assert_eq!(s.chats_with_trees(Some("b")).unwrap(), [0; 0]);

        s.note_runs("x", "1").unwrap();
        s.note_runs("x", "2").unwrap();
        assert_eq!(s.runs_before("x").unwrap().as_deref(), Some("1"));
        s.accept_runs("x", "3", ';').unwrap();
        s.accept_runs("x", "1", ';').unwrap();
        assert_eq!(s.runs_before("x").unwrap().as_deref(), Some("3;1"));
        for n in 10..30 {
            s.accept_runs("x", &n.to_string(), ';').unwrap();
        }
        let all = s.runs_before("x").unwrap().unwrap();
        assert_eq!(all, "22;23;24;25;26;27;28;29");
        s.note_runs("top\nü/a", "r").unwrap();
        assert_eq!(s.runs_places("top\nü").unwrap(), ["/a"]);
        assert_eq!(s.runs_places("top\nx").unwrap(), [""; 0]);

        let of = Reviewed {
            goal: false,
            id: chat,
        };
        let u = s.add_undo(of, None, "/p").unwrap();
        assert_eq!(s.open_undos().unwrap(), [s.undo_note(u).unwrap()]);
        s.undo_done(u, Some("c")).unwrap();
        assert!(s.open_undos().unwrap().is_empty() && s.undo_note(u).unwrap().done);
        s.remove_session(chat).unwrap();
        assert!(s.undo_note(u).is_err() && s.trees(chat).unwrap().is_none());
        // Its number is never given again: a copy on the disk has it as a name.
        assert!(s.add_undo(of, None, "/p").unwrap() > u);
    }
}
