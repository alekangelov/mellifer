//! The files of the database when versions change. Whatever goes wrong, and
//! wherever the power goes: the database that is current is never written over
//! or deleted, and nothing that an earlier change left is taken for a part of
//! this one. So every file gets a name of its own, and `state.json` says which
//! ones this change made.

use std::path::Path;

use mellifer_protocol::RESTORED;

use crate::finish::patiently;
use crate::{Doing, Result, failed};

const DB: &str = "mellifer.db";
/// Where the database of a newer version lies after going back from it.
const NEWER: &str = "mellifer.db.newer";
/// Where the one of a version lies that didn't start.
const FAILED: &str = "mellifer.db.failed";
/// What belongs to a database, and itself last: while it is where it was,
/// nothing was done. `-go-on` is `mellifer_protocol::GO_ON`.
const ENDS: [&str; 4] = ["-wal", "-shm", "-go-on", ""];

fn there(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// A name in `home` that nothing has.
fn free(home: &Path, name: &str) -> String {
    let mut all = std::iter::once(name.to_string()).chain((2..).map(|n| format!("{name}-{n}")));
    let ok = |n: &String| ENDS.iter().all(|e| !there(&home.join(format!("{n}{e}"))));
    all.find(ok).expect("there is no end of names")
}

/// Where to put the database: where a move that was cut off had begun to, or
/// its `-wal` with the last chats in it would be on its own.
fn begun_or_free(home: &Path, name: &str) -> String {
    let is = |n: &str, e: &str| there(&home.join(format!("{n}{e}")));
    let half = std::iter::once(name.to_string())
        .chain((2..).map(|n| format!("{name}-{n}")))
        .take_while(|n| ENDS.iter().any(|e| is(n, e)))
        .find(|n| !is(n, "") && is(n, "-wal") && is(DB, "") && !is(DB, "-wal"));
    half.unwrap_or_else(|| free(home, name))
}

/// A name to put the database aside under when going back.
pub fn aside(home: &Path) -> String {
    free(home, NEWER)
}

/// `mellifer.db.v28-2` → (28, 2). `mellifer-store` makes them, before it
/// changes a database.
fn copy_name(name: &str) -> Option<(u32, u32)> {
    let rest = name.strip_prefix(DB)?.strip_prefix(".v")?;
    let (kind, n) = rest.split_once('-').unwrap_or((rest, "1"));
    Some((kind.parse().ok()?, n.parse().ok()?))
}

/// All copies that are there.
pub fn copies(home: &Path) -> Vec<String> {
    let all = std::fs::read_dir(home).into_iter().flatten().flatten();
    let mut v: Vec<_> = all
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|n| Some((copy_name(&n)?, n)))
        .collect();
    v.sort();
    v.into_iter().map(|(_, n)| n).collect()
}

/// The copy of a database of kind `schema` that wasn't there `before`. The
/// first, if a service began more than once.
pub fn made_since(home: &Path, schema: u32, before: &[String]) -> Option<String> {
    let of_kind = |n: &String| copy_name(n).is_some_and(|(k, _)| k == schema);
    copies(home)
        .into_iter()
        .find(|n| of_kind(n) && !before.contains(n))
}

/// After an update that worked: copies from before earlier ones. What they
/// hold went on in the database that is current now.
pub fn forget_copies(home: &Path, but: &str) {
    for n in copies(home).into_iter().filter(|n| n != but) {
        for end in ENDS {
            let _ = std::fs::remove_file(home.join(format!("{n}{end}")));
        }
    }
}

/// Move a database with what belongs to it. Nothing may be at `to`.
fn move_db(home: &Path, from: &str, to: &str, ends: &[&str]) -> Result<()> {
    for end in ends {
        let (a, b) = (
            home.join(format!("{from}{end}")),
            home.join(format!("{to}{end}")),
        );
        if !there(&a) {
            continue;
        }
        if there(&b) {
            return failed(format!("Couldn’t move the database: {to}{end} is there"));
        }
        patiently(|| std::fs::rename(&a, &b)).doing(|| "Couldn’t move the database".into())?;
    }
    Ok(())
}

/// Put the copy `copy` in place of the database, which is kept as `to`. With
/// `calm`, the service that opens it starts nothing that waits in it: it may
/// long be done. The copy is moved, so a full disk is no trouble. An error
/// leaves the database that was there.
fn put(home: &Path, copy: &str, to: &str, calm: Option<&str>) -> Result<()> {
    let what = || "Couldn’t bring the database back".to_string();
    let was = there(&home.join(RESTORED));
    if let Some(why) = calm {
        // Before the copy is there, so that it is never without it.
        std::fs::write(home.join(RESTORED), why).doing(what)?;
    }
    let ends: &[&str] = match calm {
        Some(_) => &ENDS,
        // Who was answering goes on with the copy.
        None => &["-wal", "-shm", ""],
    };
    let r = move_db(home, DB, to, ends).and_then(|()| {
        move_db(home, copy, DB, &ENDS).or_else(|e| instead(home, copy).map_err(|_| e))
    });
    if r.is_err() {
        // Back from the end: what was moved last is what the rest belongs to.
        if there(&home.join(to)) && !there(&home.join(DB)) {
            move_db(home, to, DB, ends)?;
        }
        if calm.is_some() && !was {
            let _ = std::fs::remove_file(home.join(RESTORED));
        }
    }
    r
}

/// Who has the copy open may let others read it, but not move it.
fn instead(home: &Path, copy: &str) -> Result<()> {
    let what = || "Couldn’t bring the database back".to_string();
    let (copy, part) = (home.join(copy), home.join("mellifer.db.part"));
    if ["-wal", "-shm"]
        .iter()
        .any(|e| there(&home.join(format!("{DB}{e}"))))
    {
        return failed(what());
    }
    let size = std::fs::metadata(&copy).doing(what)?.len();
    crate::room(home, size)?;
    std::fs::copy(&copy, &part).doing(what)?;
    std::fs::File::options()
        .write(true)
        .open(&part)
        .and_then(|f| f.sync_all())
        .doing(what)?;
    patiently(|| std::fs::rename(&part, home.join(DB))).doing(what)
}

/// The user goes back: `copy` is the database from now on, and the one there
/// is kept as `aside`.
pub fn go_back(home: &Path, copy: &str, aside: &str) -> Result<()> {
    put(home, copy, aside, Some("back"))
}

/// Undo [`go_back`], however far it came. `copy`: the name of the copy that it
/// puts in place, which gets it again.
pub fn undo_back(home: &Path, aside: &str, copy: Option<&str>) -> Result<()> {
    if aside.is_empty() {
        return Ok(());
    }
    if there(&home.join(aside)) {
        // What is in its place now is the copy, or was made since. Without
        // one, what lies there was moved back already.
        if there(&home.join(DB)) {
            let to = copy.filter(|c| free(home, c) == **c);
            let to = to.map_or_else(|| begun_or_free(home, FAILED), String::from);
            move_db(home, DB, &to, &ENDS)?;
        }
    } else if !ENDS
        .iter()
        .any(|e| there(&home.join(format!("{aside}{e}"))))
    {
        let _ = std::fs::remove_file(home.join(RESTORED));
        return Ok(());
    }
    patiently(|| match std::fs::remove_file(home.join(RESTORED)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    })
    .doing(|| "Couldn’t bring the database back".into())?;
    move_db(home, aside, DB, &ENDS)
}

/// An update didn't work out and had changed the database: `copy` is from
/// right before that.
pub fn undo_update(home: &Path, copy: &str, calm: bool) -> Result<()> {
    let to = begun_or_free(home, FAILED);
    put(home, copy, &to, calm.then_some("update"))
}

/// Everything that belongs to a database, for the list of what is ours.
#[cfg(any(windows, target_os = "linux", test))]
pub fn is_ours(name: &str) -> bool {
    name.strip_prefix(DB)
        .is_some_and(|r| r.is_empty() || r.starts_with(['.', '-']))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(d: &Path, n: &str, t: &str) {
        std::fs::write(d.join(n), t).unwrap();
    }

    fn read(d: &Path, n: &str) -> String {
        std::fs::read_to_string(d.join(n)).unwrap_or_default()
    }

    #[test]
    fn only_a_copy_that_this_change_made_is_one() {
        let t = tempfile::tempdir().unwrap();
        let h = t.path();
        for n in [
            "mellifer.db.v9",
            "mellifer.db.v27-2",
            "mellifer.db.v27.part",
        ] {
            write(h, n, "");
        }
        let before = copies(h);
        assert_eq!(before, ["mellifer.db.v9", "mellifer.db.v27-2"]);
        assert_eq!(made_since(h, 27, &before), None);
        write(h, "mellifer.db.v27", "");
        write(h, "mellifer.db.v28", "");
        let made = made_since(h, 27, &before).unwrap();
        assert_eq!(made, "mellifer.db.v27");
        forget_copies(h, &made);
        assert_eq!(copies(h), [made]);
        assert!(h.join("mellifer.db.v27.part").exists());
    }

    #[test]
    fn nothing_is_written_over() {
        let t = tempfile::tempdir().unwrap();
        let h = t.path();
        write(h, "mellifer.db.newer", "months");
        write(h, "mellifer.db.newer-2-wal", "of work");
        assert_eq!(aside(h), "mellifer.db.newer-3");
        write(h, DB, "now");
        write(h, "mellifer.db.v1", "then");
        assert!(go_back(h, "mellifer.db.v1", "mellifer.db.newer").is_err());
        assert_eq!(read(h, DB), "now");
        assert_eq!(read(h, "mellifer.db.newer"), "months");
        go_back(h, "mellifer.db.v1", "mellifer.db.newer-3").unwrap();
        assert_eq!(read(h, DB), "then");
        assert_eq!(read(h, "mellifer.db.newer-3"), "now");
        undo_back(h, "mellifer.db.newer-3", None).unwrap();
        assert_eq!(read(h, DB), "now");
        assert_eq!(read(h, FAILED), "then");
        undo_back(h, "mellifer.db.newer-3", None).unwrap();
        assert_eq!(read(h, DB), "now", "and once more changes nothing");
    }
}
