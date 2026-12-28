//! Databases that a change of versions put aside: `mellifer.db.newer` after
//! going back, `mellifer.db.failed` after an update that didn't work. They can
//! hold chats that are nowhere else, so by itself only an old one goes whose
//! every message is in the current database as well.

use std::path::Path;

use rusqlite::{Connection, OpenFlags};

use crate::Result;

/// These stay whatever is in them.
const NEWEST: usize = 2;
const DAYS: i64 = 30;

/// One of them, with what belongs to it.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub name: String,
    pub size: u64,
    /// When it was last written to, in Unix seconds.
    pub at: i64,
}

/// `mellifer.db.newer`, `mellifer.db.failed-2`, and no other file.
pub fn is_kept(name: &str) -> bool {
    let rest = ["mellifer.db.newer", "mellifer.db.failed"]
        .iter()
        .find_map(|n| name.strip_prefix(n));
    rest.is_some_and(|r| match r.strip_prefix('-') {
        Some(n) => !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()),
        None => r.is_empty(),
    })
}

fn beside(home: &Path, name: &str) -> [std::path::PathBuf; 4] {
    // Itself last: until then it is found again.
    ["-wal", "-shm", "-go-on", ""].map(|e| home.join(format!("{name}{e}")))
}

/// All of them, the newest first.
pub fn kept(home: &Path) -> Vec<Kept> {
    let all = std::fs::read_dir(home).into_iter().flatten().flatten();
    let mut v: Vec<Kept> = all
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_kept(n))
        .map(|name| {
            let (mut size, mut at) = (0, 0);
            for m in beside(home, &name).iter().filter_map(|p| p.metadata().ok()) {
                size += m.len();
                let t = m.modified().ok();
                let t = t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
                at = at.max(t.map_or(0, |t| t.as_secs() as i64));
            }
            Kept { name, size, at }
        })
        .collect();
    v.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.name.cmp(&a.name)));
    v
}

/// Delete one that [`kept`] gave.
pub fn drop_kept(home: &Path, name: &str) -> std::io::Result<()> {
    if !is_kept(name) {
        return Err(std::io::Error::other("not a file to delete"));
    }
    for f in beside(home, name) {
        match std::fs::remove_file(f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// Delete those that are old and hold nothing that `mellifer.db` lacks.
/// Which ones.
pub fn tidy_kept(home: &Path, now: i64) -> Vec<String> {
    let old = kept(home)
        .into_iter()
        .skip(NEWEST)
        .filter(|k| now - k.at >= DAYS * 24 * 3600);
    old.filter(|k| {
        // What can't be read may hold anything.
        matches!(holds_more(home, &k.name), Ok(false)) && drop_kept(home, &k.name).is_ok()
    })
    .map(|k| k.name)
    .collect()
}

/// What the user wrote or an agent said: a row of `was` that isn't in the
/// current database in the same words.
const SAME: [(&str, &[&str]); 12] = [
    ("projects", &["id", "path"]),
    // With what waits to be sent, and what the chat was told.
    ("sessions", &["id", "created_at", "held", "instructions"]),
    ("session_events", &["session_id", "seq", "json"]),
    ("crews", &["id", "repo"]),
    ("goals", &["id", "text"]),
    ("runs", &["id", "prompt"]),
    ("events", &["run_id", "seq", "json"]),
    ("checkins", &["id", "text"]),
    ("prompts", &["id", "name", "text"]),
    ("schedules", &["id", "json"]),
    ("project_settings", &["project_id", "json"]),
    ("review_comments", &["id", "path", "quote", "text"]),
];

fn holds_more(home: &Path, name: &str) -> Result<bool> {
    // The last messages are still beside it.
    if home
        .join(format!("{name}-wal"))
        .metadata()
        .is_ok_and(|m| m.len() > 0)
    {
        return Ok(true);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    let conn = Connection::open_with_flags(home.join("mellifer.db"), flags)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.execute("ATTACH ?1 AS was", [uri(&home.join(name))])?;
    let has = |db: &str, table: &str| -> Result<bool> {
        let sql = format!("SELECT EXISTS(SELECT 1 FROM {db}.sqlite_master WHERE name=?1)");
        Ok(conn.query_row(&sql, [table], |r| r.get(0))?)
    };
    for (table, cols) in SAME {
        if !has("was", table)? {
            continue;
        }
        let more = if has("main", table)? {
            let same: Vec<_> = cols.iter().map(|c| format!("n.{c} IS w.{c}")).collect();
            format!(
                "SELECT EXISTS(SELECT 1 FROM was.{table} w WHERE NOT EXISTS \
                 (SELECT 1 FROM main.{table} n WHERE {}))",
                same.join(" AND ")
            )
        } else {
            format!("SELECT EXISTS(SELECT 1 FROM was.{table})")
        };
        if conn.query_row(&more, [], |r| r.get(0))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Nothing is made beside it, and nothing in it changes.
fn uri(p: &Path) -> String {
    let mut out = String::from("file:");
    let p = p.to_string_lossy().replace('\\', "/");
    let p = p.strip_prefix("//?/").unwrap_or(&p);
    if !p.starts_with('/') {
        out.push('/');
    }
    for b in p.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b':' | b'.' | b'-' | b'_' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out + "?immutable=1"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use mellifer_core::SessionKind;

    #[test]
    fn names() {
        for n in ["mellifer.db.newer", "mellifer.db.failed-12"] {
            assert!(is_kept(n), "{n}");
        }
        for n in [
            "mellifer.db",
            "mellifer.db.newer-wal",
            "mellifer.db.newer-",
            "mellifer.db.v28",
            "mellifer.db.newer-2/../../x",
        ] {
            assert!(!is_kept(n), "{n}");
        }
    }

    #[test]
    fn only_what_is_old_and_nowhere_missing_goes() {
        // Letters that mean something in an address.
        let t = tempfile::Builder::new()
            .prefix("a b#c%20ä")
            .tempdir()
            .unwrap();
        let home = t.path();
        let db = home.join("mellifer.db");
        let s = Store::open(&db).unwrap();
        let p = s.add_project("web", "/w", None).unwrap();
        let c = s.add_session(p.id, SessionKind::Claude, "x").unwrap();
        s.append_session_event(c.id, r#"{"a":1}"#, 0.0).unwrap();
        drop(s);
        let all = ["newer", "newer-2", "newer-3", "failed", "failed-2"];
        for (i, n) in all.iter().enumerate() {
            let to = home.join(format!("mellifer.db.{n}"));
            std::fs::copy(&db, &to).unwrap();
            let f = std::fs::File::options().write(true).open(&to).unwrap();
            let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1000 * (i as u64 + 1));
            f.set_modified(at).unwrap();
        }
        let more = Connection::open(home.join("mellifer.db.newer-2")).unwrap();
        more.execute(
            "INSERT INTO session_events (session_id, seq, at, json) VALUES (?1, 99, 0, '{}')",
            [c.id],
        )
        .unwrap();
        drop(more);
        let to = home.join("mellifer.db.newer-2");
        let f = std::fs::File::options().write(true).open(to).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(2000))
            .unwrap();
        drop(f);
        std::fs::write(home.join("mellifer.db.newer-3"), "no database").unwrap();
        let to = std::fs::File::options()
            .write(true)
            .open(home.join("mellifer.db.newer-3"))
            .unwrap();
        to.set_modified(std::time::UNIX_EPOCH).unwrap();
        drop(to);

        let month = DAYS * 24 * 3600;
        assert!(tidy_kept(home, month).is_empty(), "none is old enough");
        // The two latest stay, one has a message of its own, one can't be read.
        assert_eq!(tidy_kept(home, 10 * month), ["mellifer.db.newer"]);
        let left: Vec<_> = kept(home).into_iter().map(|k| k.name).collect();
        assert_eq!(
            left,
            [
                "mellifer.db.failed-2",
                "mellifer.db.failed",
                "mellifer.db.newer-2",
                "mellifer.db.newer-3"
            ]
        );
        assert!(drop_kept(home, "mellifer.db").is_err() && db.exists());
        drop_kept(home, "mellifer.db.newer-2").unwrap();
        assert_eq!(kept(home).len(), 3);
    }

    /// Not only chats: whatever the user wrote.
    #[test]
    fn what_the_user_wrote_elsewhere_counts_too() {
        for sql in [
            "UPDATE sessions SET held='[\"later\"]'",
            "UPDATE sessions SET instructions='be short'",
            "INSERT INTO schedules (project_id, json) VALUES (1, '{}')",
            "INSERT INTO project_settings (project_id, json) VALUES (1, '{}')",
            "INSERT INTO review_comments (goal, of, path, quote, text, at) \
             VALUES (0, 1, 'a', 'q', 'why?', 0)",
        ] {
            let t = tempfile::tempdir().unwrap();
            let db = t.path().join("mellifer.db");
            let s = Store::open(&db).unwrap();
            let p = s.add_project("web", "/w", None).unwrap();
            s.add_session(p.id, SessionKind::Claude, "x").unwrap();
            drop(s);
            let name = "mellifer.db.newer";
            std::fs::copy(&db, t.path().join(name)).unwrap();
            assert!(!holds_more(t.path(), name).unwrap());
            let c = Connection::open(t.path().join(name)).unwrap();
            c.pragma_update(None, "journal_mode", "delete").unwrap();
            assert_eq!(c.execute(sql, []).unwrap(), 1);
            drop(c);
            assert!(holds_more(t.path(), name).unwrap(), "{sql}");
        }
    }
}
