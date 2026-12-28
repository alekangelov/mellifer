//! Where snapshots are: in a folder of Mellifer's own, never in the user's
//! repository. They hold files that were never committed, and whatever is in
//! a repository goes along with `push --mirror`, `clone --mirror` and
//! `bundle --all`.
//!
//! ```text
//! now/<folder>.<n>/        what looking at a folder wrote, for a few hours
//! trees/<id>/              a snapshot that a chat keeps
//! chats/<service>.<chat>   which snapshots those are
//! carry/                   see `crate::carry`
//! ```
//!
//! Each folder of the first two holds git objects, and only those the user's
//! repository doesn't have. Git reads both together and writes here. The
//! repository never hears of this folder.

use std::collections::HashSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::carry::Git;

type Result<T> = std::result::Result<T, String>;

/// How long looks write into the same folder, in seconds. The one before is
/// kept as long.
const TURN: u64 = 4 * 3600;
/// A snapshot nobody names any more goes after this: somebody may be reading
/// it.
const LINGER: Duration = Duration::from_secs(600);
/// What is known of a move to another computer goes after this. A folder that
/// comes back later is put next to the old one.
const AWAY: Duration = Duration::from_secs(180 * 24 * 3600);
/// In a snapshot's folder since nobody names it.
const GONE: &str = "gone";

fn text(e: std::io::Error) -> String {
    e.to_string()
}

/// Make `dir` for this user only.
pub(crate) fn private(dir: &Path) -> Result<()> {
    let mut make = fs::DirBuilder::new();
    make.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(dir)
        .map_err(|e| format!("{} can't be made: {e}", dir.display()))?;
    // One that was there can be open to others.
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mode = fs::metadata(dir).map_err(text)?.mode();
        if mode & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|e| {
                format!(
                    "{} is open to others, and that can't be changed: {e}",
                    dir.display()
                )
            })?;
        }
    }
    Ok(())
}

/// The names in `dir`; none if it isn't there.
pub(crate) fn names(dir: &Path) -> Vec<String> {
    let all = fs::read_dir(dir).into_iter().flatten().flatten();
    all.map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

pub(crate) fn is_id(s: &str) -> bool {
    s.len() >= 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn name_ok(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// What a chat keeps.
#[derive(Debug, Clone, Default, PartialEq)]
struct Record {
    first: Option<String>,
    last: Option<String>,
    /// The folder of `now` its looks use.
    now: String,
}

impl Record {
    fn text(&self) -> String {
        let one = |s: &Option<String>| s.clone().unwrap_or_default();
        format!("{}\n{}\n{}\n", one(&self.first), one(&self.last), self.now)
    }

    fn parse(t: &str) -> Record {
        let mut l = t.lines();
        let mut id = || l.next().filter(|s| is_id(s)).map(String::from);
        let (first, last) = (id(), id());
        Record {
            first,
            last,
            now: l.next().unwrap_or_default().into(),
        }
    }

    fn ids(&self) -> impl Iterator<Item = &String> {
        self.first.iter().chain(&self.last)
    }
}

#[cfg(test)]
thread_local! {
    /// So many turns later for this thread.
    pub(crate) static LATER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[derive(Debug, Clone)]
pub struct Shelf(PathBuf);

/// Held while somebody changes what is kept.
struct Hold(#[allow(dead_code)] File);

impl Shelf {
    pub fn new(root: &Path) -> Shelf {
        Shelf(root.into())
    }

    /// Next to the folder with the copies of undos.
    pub(crate) fn beside(undo: &Path) -> Shelf {
        Shelf(undo.with_file_name("snapshots"))
    }

    pub(crate) fn root(&self) -> &Path {
        &self.0
    }

    fn trees(&self) -> PathBuf {
        self.0.join("trees")
    }

    fn chats(&self) -> PathBuf {
        self.0.join("chats")
    }

    fn turn() -> u64 {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let n = now.unwrap_or_default().as_secs() / TURN;
        #[cfg(test)]
        let n = n + LATER.with(|l| l.get());
        n
    }

    /// The name of the worktree `g` is in.
    pub(crate) fn key(g: &Git) -> Result<String> {
        let dir = g.dir()?;
        let dir = mellifer_sys::canonicalize(&dir).unwrap_or(dir);
        Ok(crate::files::version(dir.to_string_lossy().as_bytes()))
    }

    /// Let `g` read what was written here about its folder.
    pub(crate) fn lend(&self, g: &mut Git) -> Result<()> {
        let (key, n) = (Shelf::key(g)?, Shelf::turn());
        for n in [n, n.saturating_sub(1)] {
            let at = self.0.join(format!("now/{key}.{n}"));
            if at.is_dir() && !g.also.contains(&at) {
                g.also.push(at);
            }
        }
        Ok(())
    }

    /// Let `g` read the snapshot `id`, if one is kept.
    pub(crate) fn find(&self, g: &mut Git, id: &str) {
        if !is_id(id) {
            return;
        }
        let at = self.trees().join(id);
        if at.is_dir() && !g.also.contains(&at) {
            g.also.push(at);
        }
    }

    /// Run `f` with a git that writes here. It reads nothing else from here,
    /// so what `f` makes is whole in one place: the same as long as `g` is
    /// used, also when the turn changes meanwhile. What `f` needs may have been
    /// made just before.
    pub(crate) fn write<T>(&self, g: &mut Git, f: impl FnOnce(&mut Git) -> Result<T>) -> Result<T> {
        let mut at = self.now(g)?;
        match &g.wrote {
            Some(w) if w.with_extension("") == at.with_extension("") => at.clone_from(w),
            _ => g.wrote = Some(at.clone()),
        }
        private(&at)?;
        let also = std::mem::take(&mut g.also);
        g.own = Some(at.clone());
        let r = f(g);
        g.own = None;
        g.also = also;
        if !g.also.contains(&at) {
            g.also.push(at);
        }
        r
    }

    fn now(&self, g: &Git) -> Result<PathBuf> {
        let name = format!("now/{}.{}", Shelf::key(g)?, Shelf::turn());
        Ok(self.0.join(name))
    }

    fn hold(&self, within: Duration) -> Result<Hold> {
        private(&self.0)?;
        let f = File::create(self.0.join("lock")).map_err(text)?;
        let until = Instant::now() + within;
        while f.try_lock().is_err() {
            if Instant::now() >= until {
                return Err("the snapshots are in use".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(Hold(f))
    }

    /// Copy what the tree `id` has and the last commit doesn't.
    fn copy(&self, g: &mut Git, id: &str) -> Result<()> {
        let to = self.trees().join(id);
        let base = crate::commit::base(g)?;
        let args = ["diff-tree", "-r", "-t", "-z", "--no-renames", &base, id];
        let out = g.bytes(&args, b"")?;
        let mut all: HashSet<String> = HashSet::from([id.to_string()]);
        // `:<mode> <mode> <id> <id> <kind>`, then the name.
        for w in out.split(|b| *b == 0).step_by(2) {
            let w = String::from_utf8_lossy(w);
            all.extend(w.split(' ').nth(3).filter(|i| is_id(i)).map(String::from));
        }
        private(&to)?;
        // The turn can have changed since it was written.
        for from in g.also.iter().filter(|a| a.starts_with(self.0.join("now"))) {
            for i in &all {
                let (dir, rest) = i.split_at(2);
                let (old, new) = (from.join(dir).join(rest), to.join(dir).join(rest));
                if new.exists() || !old.exists() {
                    continue;
                }
                private(&to.join(dir))?;
                // A disk without second names gets a copy.
                if fs::hard_link(&old, &new).is_err() && !new.exists() {
                    let half = to.join(dir).join(format!("half-{}", std::process::id()));
                    fs::copy(&old, &half).map_err(text)?;
                    fs::rename(&half, &new).map_err(text)?;
                }
            }
            // Large files can be there in a pack.
            for n in names(&from.join("pack")) {
                private(&to.join("pack"))?;
                let new = to.join("pack").join(&n);
                if !new.exists() {
                    fs::copy(from.join("pack").join(&n), new).map_err(text)?;
                }
            }
        }
        Ok(())
    }

    /// Keep the tree `id` as the last one of `chat`, and as its first too with
    /// `first`. Those of the service `mine` that aren't in `live` are let go.
    /// After `until` nothing is kept any more.
    pub(crate) fn keep(
        &self,
        g: &mut Git,
        id: &str,
        (mine, chat): (&str, &str),
        first: bool,
        live: &[&str],
        until: Instant,
    ) -> Result<()> {
        if !name_ok(mine) || !live.iter().chain([&chat]).all(|n| name_ok(n)) || !is_id(id) {
            return Err("a snapshot needs a proper name".into());
        }
        let left = || until.saturating_duration_since(Instant::now());
        let late = || Err(crate::snap::TOO_LONG.to_string());
        let Ok(_hold) = self.hold(left()) else {
            return late();
        };
        self.copy(g, id)?;
        if left().is_zero() {
            return late();
        }
        let name = format!("{mine}.{chat}");
        let mut r = self.record(&name);
        if first {
            r.first = Some(id.into());
        }
        r.last = Some(id.into());
        r.now = Shelf::key(g)?;
        private(&self.chats())?;
        let half = self.0.join("half");
        fs::write(&half, r.text()).map_err(text)?;
        fs::rename(&half, self.chats().join(&name)).map_err(text)?;
        // One that was noted meanwhile isn't in `live` yet.
        let young = |c: &str| {
            let m = fs::metadata(self.chats().join(format!("{mine}.{c}")));
            let age = m.and_then(|m| m.modified()).map(|t| t.elapsed());
            age.is_ok_and(|a| a.is_ok_and(|a| a < LINGER))
        };
        self.let_go(mine, |c| c == chat || live.contains(&c) || young(c));
        self.clean();
        Ok(())
    }

    fn record(&self, name: &str) -> Record {
        let t = fs::read_to_string(self.chats().join(name));
        Record::parse(&t.unwrap_or_default())
    }

    fn records(&self) -> Vec<Record> {
        let all = names(&self.chats()).into_iter();
        all.map(|n| self.record(&n)).collect()
    }

    /// The chats of `mine` that don't `stay`.
    fn let_go(&self, mine: &str, stay: impl Fn(&str) -> bool) {
        for n in names(&self.chats()) {
            let whose = n.strip_prefix(mine).and_then(|n| n.strip_prefix('.'));
            if whose.is_some_and(|c| !stay(c)) {
                self.drop_one(&n);
            }
        }
    }

    /// Everything of one chat, at once. What another one keeps too stays.
    fn drop_one(&self, name: &str) {
        let r = self.record(name);
        let _ = fs::remove_file(self.chats().join(name));
        let others = self.records();
        for id in r.ids() {
            if !others.iter().any(|o| o.ids().any(|i| i == id)) {
                let _ = fs::remove_dir_all(self.trees().join(id));
            }
        }
        if !r.now.is_empty() && !others.iter().any(|o| o.now == r.now) {
            let now = self.0.join("now");
            for n in names(&now) {
                if n.split('.').next() == Some(&r.now) {
                    let _ = fs::remove_dir_all(now.join(n));
                }
            }
        }
    }

    /// What is old and in nobody's record goes.
    fn clean(&self) {
        let all = self.records();
        let used: HashSet<&String> = all.iter().flat_map(Record::ids).collect();
        for id in names(&self.trees()) {
            let at = self.trees().join(&id);
            let gone = at.join(GONE);
            if used.contains(&id) {
                let _ = fs::remove_file(gone);
                continue;
            }
            match fs::metadata(&gone).and_then(|m| m.modified()) {
                Ok(t) if t.elapsed().is_ok_and(|t| t > LINGER) => {
                    let _ = fs::remove_dir_all(at);
                }
                Ok(_) => {}
                Err(_) => drop(fs::write(gone, "")),
            }
        }
        let carry = self.0.join("carry");
        for n in names(&carry) {
            // Files that a move couldn't put back are nowhere else.
            if crate::put::precious(&carry.join(&n)) {
                continue;
            }
            let state = fs::metadata(carry.join(&n).join("state")).and_then(|m| m.modified());
            if state.is_ok_and(|t| t.elapsed().is_ok_and(|t| t > AWAY)) {
                let _ = fs::remove_dir_all(carry.join(n));
            }
        }
        let now = self.0.join("now");
        for n in names(&now) {
            let turn = n.rsplit('.').next().and_then(|t| t.parse::<u64>().ok());
            if turn.is_none_or(|t| t + 1 < Shelf::turn()) {
                let _ = fs::remove_dir_all(now.join(n));
            }
        }
    }

    /// Forget the last move of the folder `dir` too: no chat works there any
    /// more.
    pub fn forget_folder(&self, dir: &Path) {
        crate::moves::forget(dir, &self.0);
    }

    /// The chat is gone, and so is what it kept.
    pub fn forget(&self, mine: &str, chat: &str) -> Result<()> {
        if !name_ok(mine) || !name_ok(chat) {
            return Err("a snapshot needs a proper name".into());
        }
        self.tidy(mine, |c| c != chat)
    }

    /// Let go of what is old, and of the chats of `mine` that don't `stay`.
    pub fn tidy(&self, mine: &str, stay: impl Fn(&str) -> bool) -> Result<()> {
        if !self.0.is_dir() {
            return Ok(());
        }
        let _hold = self.hold(Duration::from_secs(20))?;
        self.let_go(mine, stay);
        self.clean();
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_was_open_to_others_is_closed() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let at = t.path().join("snapshots");
        fs::create_dir(&at).unwrap();
        fs::set_permissions(&at, fs::Permissions::from_mode(0o755)).unwrap();
        Shelf::new(&at).tidy("a", |_| true).unwrap();
        let mode = fs::metadata(&at).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
}
