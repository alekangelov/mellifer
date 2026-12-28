//! Giving back the room of what was deleted.
//!
//! A database that was made with `auto_vacuum` gives it back in small steps.
//! One from before that has to be written anew once. That is done beside it
//! while everybody goes on, and the new file takes its place only if nothing
//! was written meanwhile.

use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::{Error, Result, Store};

/// Written anew at once: takes less than a blink.
const SMALL: u64 = 24 << 20;

/// How much of the file is used by nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    pub free: u64,
    pub all: u64,
    /// The rest needs no new file.
    pub steps: bool,
}

/// `mellifer.db` → `mellifer.db.new`.
fn beside(db: &Path, end: &str) -> PathBuf {
    let mut p = db.as_os_str().to_owned();
    p.push(end);
    p.into()
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> Error + '_ {
    move |source| Error::Dir {
        path: path.to_path_buf(),
        source,
    }
}

/// Before anything is written to a new database, or it is too late.
pub(crate) fn prepare(conn: &Connection) -> Result<()> {
    let pages: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
    if pages == 0 {
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
    }
    Ok(())
}

/// The computer went down between the two renames of [`Store::take`], or
/// while a new file was being written.
pub(crate) fn recover(db: &Path) -> Result<()> {
    let old = beside(db, ".old");
    if !db.exists() && old.exists() {
        std::fs::rename(&old, db).map_err(io(db))?;
    }
    for end in [".old", ".new"] {
        let _ = std::fs::remove_file(beside(db, end));
    }
    Ok(())
}

/// Write `db` anew beside it, with nothing unused in it. Takes a while, and
/// nobody has to wait for it.
pub fn copy(db: &Path) -> Result<PathBuf> {
    let new = beside(db, ".new");
    let _ = std::fs::remove_file(&new);
    let conn = Connection::open(db)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
    let made = conn.execute("VACUUM INTO ?1", [new.to_string_lossy()]);
    let good = made
        .map_err(Error::from)
        .and_then(|_| on_disk(&new).map_err(io(&new)))
        .and_then(|()| whole(&new));
    if let Err(e) = good {
        let _ = std::fs::remove_file(&new);
        return Err(e);
    }
    Ok(new)
}

fn on_disk(new: &Path) -> std::io::Result<()> {
    let f = std::fs::OpenOptions::new().write(true).open(new)?;
    f.sync_all()
}

fn whole(new: &Path) -> Result<()> {
    let sql = "PRAGMA quick_check(1)";
    let said: String = Connection::open(new)?.query_row(sql, [], |r| r.get(0))?;
    if said == "ok" {
        return Ok(());
    }
    Err(Error::Invalid(format!(
        "the smaller database is damaged: {said}"
    )))
}

impl Store {
    fn number(&self, pragma: &str) -> Result<u64> {
        let sql = format!("PRAGMA {pragma}");
        let n: i64 = self.conn.query_row(&sql, [], |r| r.get(0))?;
        Ok(n.max(0) as u64)
    }

    pub fn room(&self) -> Result<Room> {
        let page = self.number("page_size")?;
        Ok(Room {
            free: self.number("freelist_count")? * page,
            all: self.number("page_count")? * page,
            steps: self.number("auto_vacuum")? == 2,
        })
    }

    /// The index of the search only notes that a text is gone. Written anew bit
    /// by bit, it forgets the text. True while there is more; `first` starts it.
    pub fn tidy_search(&self, first: bool) -> Result<bool> {
        let pages = if first { -200 } else { 200 };
        let before = self.written();
        let sql = "INSERT INTO chat_fts(chat_fts, rank) VALUES ('merge', ?1)";
        self.conn.execute(sql, [pages])?;
        // As SQLite says: less than two changes, and there was nothing to do.
        Ok(self.written() - before >= 2)
    }

    /// Give back at most `pages`. True while there are more.
    pub fn give_back(&self, pages: u32) -> Result<bool> {
        let mut st = self
            .conn
            .prepare(&format!("PRAGMA incremental_vacuum({pages})"))?;
        // Each step frees one page.
        let mut rows = st.query([])?;
        while rows.next()?.is_some() {}
        drop(rows);
        Ok(self.number("freelist_count")? > 0)
    }

    /// The file only gets shorter when the log is written into it.
    pub fn settle(&self) -> Result<()> {
        let sql = "PRAGMA wal_checkpoint(TRUNCATE)";
        self.conn.query_row(sql, [], |_| Ok(()))?;
        Ok(())
    }

    /// Small enough to be written anew right here.
    pub fn is_small(&self) -> Result<bool> {
        Ok(self.room()?.all <= SMALL)
    }

    pub fn write_anew(&self) -> Result<()> {
        self.conn
            .pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        self.conn.execute_batch("VACUUM")?;
        Ok(())
    }

    /// Goes up with everything that is written.
    pub fn written(&self) -> u64 {
        self.conn.total_changes()
    }

    /// Go on with `new`, made by [`copy`] when [`Self::written`] was
    /// `written`. False: something was written since, so `new` is out of date.
    pub fn take(&mut self, new: &Path, written: u64) -> Result<bool> {
        let Some(db) = self.conn.path().map(PathBuf::from) else {
            return Ok(false);
        };
        if self.written() != written || !self.conn.is_autocommit() {
            let _ = std::fs::remove_file(new);
            return Ok(false);
        }
        let none = Connection::open_in_memory()?;
        let conn = std::mem::replace(&mut self.conn, none);
        if let Err((conn, e)) = conn.close() {
            self.conn = conn;
            return Err(e.into());
        }
        // Somebody else reads it, so not all of it is in the one file.
        if beside(&db, "-wal").exists() {
            self.conn = Store::open(&db)?.conn;
            let _ = std::fs::remove_file(new);
            return Ok(false);
        }
        let old = beside(&db, ".old");
        let moved = std::fs::rename(&db, &old).and_then(|()| {
            std::fs::rename(new, &db).inspect_err(|_| {
                let _ = std::fs::rename(&old, &db);
            })
        });
        self.conn = Store::open(&db)?.conn;
        moved.map_err(io(&db))?;
        let _ = std::fs::remove_file(&old);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_core::SessionKind;

    fn fill(s: &Store, chats: usize) {
        let p = s.add_project("web", "/src", None).unwrap();
        for _ in 0..chats {
            let c = s.add_session(p.id, SessionKind::Claude, "x").unwrap();
            for _ in 0..40 {
                s.append_session_event(c.id, &"x".repeat(20_000), 0.0)
                    .unwrap();
            }
        }
    }

    fn len(p: &Path) -> u64 {
        std::fs::metadata(p).unwrap().len()
    }

    #[test]
    fn a_new_database_gives_back_what_was_deleted() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("m.db");
        let s = Store::open(&path).unwrap();
        assert!(s.room().unwrap().steps);
        fill(&s, 4);
        for c in s.sessions().unwrap() {
            s.remove_session(c.id).unwrap();
        }
        let before = s.room().unwrap();
        assert!(before.free > 2_000_000, "{before:?}");
        assert!(s.give_back(10).unwrap());
        while s.give_back(100).unwrap() {}
        assert_eq!(s.room().unwrap().free, 0);
        drop(s);
        assert!(len(&path) < before.all / 3, "{}", len(&path));
    }

    /// As every database was made before.
    fn old_kind(path: &Path) -> Store {
        let conn = Connection::open(path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        let s = Store::init(conn).unwrap();
        assert!(!s.room().unwrap().steps);
        s
    }

    #[test]
    fn an_old_database_is_written_anew_beside_itself() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("m.db");
        let mut s = old_kind(&path);
        fill(&s, 3);
        let all = s.sessions().unwrap();
        s.remove_session(all[0].id).unwrap();
        s.remove_session(all[1].id).unwrap();
        let version = s.schema_version().unwrap();

        let written = s.written();
        let new = copy(&path).unwrap();
        s.rename_session(all[2].id, "meanwhile").unwrap();
        assert!(!s.take(&new, written).unwrap(), "it would be lost");
        assert_eq!(s.session(all[2].id).unwrap().title, "meanwhile");
        assert!(!new.exists());

        let new = copy(&path).unwrap();
        assert!(s.take(&new, s.written()).unwrap());
        let room = s.room().unwrap();
        assert!(room.steps && room.free == 0, "{room:?}");
        assert_eq!(s.schema_version().unwrap(), version);
        assert_eq!(s.session(all[2].id).unwrap().title, "meanwhile");
        assert_eq!(s.session_events(all[2].id, 0, 99).unwrap().len(), 40);
        s.rename_session(all[2].id, "after").unwrap();
        drop(s);
        assert!(!beside(&path, ".old").exists());
        assert_eq!(
            Store::open(&path).unwrap().sessions().unwrap()[0].title,
            "after"
        );
    }

    #[test]
    fn a_small_one_is_written_anew_in_place() {
        let t = tempfile::tempdir().unwrap();
        let s = old_kind(&t.path().join("m.db"));
        fill(&s, 1);
        assert!(s.is_small().unwrap());
        s.write_anew().unwrap();
        assert!(s.room().unwrap().steps);
        assert_eq!(s.sessions().unwrap().len(), 1);
    }

    #[test]
    fn a_crash_between_the_renames_loses_nothing() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("m.db");
        fill(&Store::open(&path).unwrap(), 1);
        std::fs::rename(&path, beside(&path, ".old")).unwrap();
        std::fs::write(beside(&path, ".new"), "half").unwrap();
        assert_eq!(Store::open(&path).unwrap().sessions().unwrap().len(), 1);
        assert!(!beside(&path, ".new").exists());
    }
}
