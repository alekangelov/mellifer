//! A copy of a project for one chat: a git worktree on a branch of its own,
//! ready to work in, so that several chats don't get in each other's way.
//!
//! The files are copied from the user's folder, not checked out by git: that
//! is quicker, needs no filter and no network, and brings the uncommitted
//! changes along. Git is told afterwards.
//!
//! What is known of each copy is in `copies/<id>/` on the shelf, never in the
//! repository: `state`, and under `objects` what its first state needs that
//! was never committed. So a copy is found again whatever becomes of the
//! service, and [`tidy`] ends what was cut off.
//!
//! The way back is a merge of three trees (the copy at the start, the copy
//! now, the folder now) that touches no file. Only a whole one goes into the
//! folder, with the care that [`crate::undo`] takes, and can be taken back
//! like an undo. With a conflict the folder stays as it is and the work goes
//! on a branch.
//!
//! Deleting keeps the work for 30 days ([`restore`]).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::aside;
use crate::carry::{Git, Temp, expand, words};
use crate::commit::{path as user_path, until_done_or};
use crate::edit::{Differ, Edit, Entry, blob, differ};
use crate::files::version;
use crate::large;
use crate::moves;
use crate::shelf::{is_id, names, private};
use crate::snap;
use crate::spread::{self, Not};
use crate::undo::{self, FORGET, Outcome};

type Result<T> = std::result::Result<T, String>;

/// Packages up to here are copied along.
const MOST: (usize, u64) = (150_000, 2 << 30);
/// Where a copy costs nothing until it is written to.
const MOST_SHARED: (usize, u64) = (400_000, 40 << 30);
/// A file that a project needs and git ignores is small.
const MAX_WANTED: u64 = 1 << 20;
/// How many of them are offered.
const WANTED: usize = 30;
/// The mode of a link in git.
const LINK: &str = "120000";
const LEFT: &str = ".removing";
const HELD: &str = "refs/mellifer/copies/";
pub const NOT_THERE: &str = "this copy isn't there any more";
/// A path that is longer can't be opened by most programs on Windows.
const LONG: usize = 259;
/// A program that is just being started holds all that is open here, until it
/// runs.
const MOMENT: Duration = Duration::from_millis(300);

fn text(e: std::io::Error) -> String {
    e.to_string()
}

fn there(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

fn now() -> u64 {
    let t = SystemTime::now().duration_since(UNIX_EPOCH);
    t.unwrap_or_default().as_secs()
}

fn now_secs() -> String {
    now().to_string()
}

fn show(name: &[u8]) -> String {
    String::from_utf8_lossy(name.strip_suffix(b"/").unwrap_or(name)).into_owned()
}

/// Between the steps, for tests: `false` is a crash there.
#[cfg(test)]
type Hook = Box<dyn FnMut(&str) -> bool>;
#[cfg(test)]
thread_local! {
    static HOOK: std::cell::RefCell<Option<Hook>> = const { std::cell::RefCell::new(None) };
}

const CRASH: &str = "\0crash";

fn step(_what: &str) -> Result<()> {
    #[cfg(test)]
    if !HOOK.with(|h| h.borrow_mut().as_mut().is_none_or(|f| f(_what))) {
        return Err(CRASH.into());
    }
    Ok(())
}

// ----------------------------------------------------------------- the record

/// How far a copy is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Far {
    /// Nobody has worked in it.
    #[default]
    Making,
    Ready,
    /// All of it is safe; its folder is being deleted. Nothing stays of it.
    Dropping,
    /// The same, and its work is kept for a while.
    Leaving,
    Gone,
}

const FAR: [(Far, &str); 5] = [
    (Far::Making, "making"),
    (Far::Ready, "ready"),
    (Far::Dropping, "dropping"),
    (Far::Leaving, "leaving"),
    (Far::Gone, "gone"),
];

#[derive(Debug, Clone, Default, PartialEq)]
struct Record {
    far: Far,
    /// The service it belongs to, and the chat there.
    mine: String,
    chat: String,
    /// The project's folder, the top of its repository, and git's own folder.
    dir: String,
    top: String,
    common: String,
    /// Where the project is in the repository.
    prefix: String,
    /// The top of the copy, and git's folder for it. Empty until it is made.
    at: String,
    admin: String,
    branch: String,
    /// The commit it began with, and the tree that the way back begins with.
    head: String,
    base: String,
    made: String,
    /// The files that came along although git ignores them.
    files: String,
    /// The setup command, until it has ended.
    setup: String,
    /// What the user should know.
    note: String,
    /// After it was deleted: when, its last commit, and one with its files.
    gone: String,
    tip: String,
    work: String,
    /// Files that only are other than in the project because this is a copy,
    /// see [`settle`].
    swaps: String,
    /// The files that git ignores, as they were when the work began, see
    /// [`noted`].
    own: String,
    /// The start before each time that work was brought, by the name of its
    /// undo.
    bases: String,
    /// The commit it began with is held by a ref; its branch was kept.
    held: String,
    kept: String,
    /// While work is brought: what there is to note once it is there. The
    /// name of its undo, the new start, and lines for `own`.
    coming: String,
}

impl Record {
    fn all(&mut self) -> [&mut String; 24] {
        [
            &mut self.mine,
            &mut self.chat,
            &mut self.dir,
            &mut self.top,
            &mut self.common,
            &mut self.prefix,
            &mut self.at,
            &mut self.admin,
            &mut self.branch,
            &mut self.head,
            &mut self.base,
            &mut self.made,
            &mut self.files,
            &mut self.setup,
            &mut self.note,
            &mut self.gone,
            &mut self.tip,
            &mut self.work,
            &mut self.swaps,
            &mut self.own,
            &mut self.bases,
            &mut self.held,
            &mut self.kept,
            &mut self.coming,
        ]
    }

    fn read(at: &Path) -> Option<Record> {
        let t = fs::read_to_string(at.join("state")).ok()?;
        let mut w = t.strip_suffix("\0end")?.split('\0').map(String::from);
        let far = w.next()?;
        let mut r = Record {
            far: FAR.iter().find(|f| f.1 == far)?.0,
            ..Record::default()
        };
        for f in r.all() {
            // An older version knew fewer.
            *f = w.next().unwrap_or_default();
        }
        Some(r)
    }

    /// Whole and on the disk, or as it was.
    fn save(&self, at: &Path) -> Result<()> {
        self.write(at, true)
    }

    fn write(&self, at: &Path, sync: bool) -> Result<()> {
        use std::io::Write;
        let far = FAR.iter().find(|f| f.0 == self.far).map_or("", |f| f.1);
        let mut me = self.clone();
        let mut all = vec![far.to_string()];
        all.extend(me.all().iter().map(|f| f.replace('\0', "")));
        all.push("end".into());
        let new = at.join("state.new");
        let write = || {
            let mut f = File::create(&new)?;
            f.write_all(all.join("\0").as_bytes())?;
            if sync {
                f.sync_all()?;
            }
            drop(f);
            fs::rename(&new, at.join("state"))
        };
        write().map_err(|e| format!("{} can't be written: {e}", at.display()))
    }

    /// What was coming is in the folder: the next way back begins there.
    fn brought(&mut self) {
        let all = std::mem::take(&mut self.coming);
        let mut all = all.lines();
        let (Some(key), Some(new)) = (all.next(), all.next()) else {
            return;
        };
        let old = std::mem::replace(&mut self.base, new.into());
        let line = format!("{key} {old}");
        let bases: Vec<&str> = self.bases.lines().chain([&line[..]]).collect();
        let first = bases.len().saturating_sub(BASES);
        self.bases = bases[first..].iter().map(|l| format!("{l}\n")).collect();
        let name = |l: &str| l.split_once(' ').map(|l| l.1.to_string());
        for l in all {
            if !self.own.lines().any(|o| name(o) == name(l)) {
                self.own.push_str(&format!("{l}\n"));
            }
        }
    }

    /// Where the chat works.
    fn folder(&self) -> PathBuf {
        let at = PathBuf::from(&self.at);
        match &self.prefix[..] {
            "" => at,
            p => at.join(p),
        }
    }

    /// Where the folder is while it is being deleted.
    fn aside(&self) -> PathBuf {
        PathBuf::from(format!("{}{LEFT}", self.at))
    }

    fn made(&self, id: &str) -> Made {
        Made {
            id: id.into(),
            path: self.folder().to_string_lossy().into_owned(),
            branch: self.branch.clone(),
            note: Some(self.note.clone()).filter(|n| !n.is_empty()),
            port: None,
        }
    }
}

fn copies(shelf: &Path) -> PathBuf {
    shelf.join("copies")
}

fn id_ok(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// One copy, and nobody else does anything with it. The system lets go of it
/// when a process ends, however it does.
struct Held {
    id: String,
    at: PathBuf,
    r: Record,
    lock: File,
}

fn lock(at: &Path, within: Duration) -> Result<File> {
    let mut how = File::options();
    let how = how.write(true).create(true).truncate(false);
    let f = how.open(at.join("lock")).map_err(text)?;
    let until = Instant::now() + within;
    while f.try_lock().is_err() {
        if Instant::now() >= until {
            return Err(
                "something else is being done with this copy; try again in a moment".into(),
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(f)
}

impl Held {
    fn new(shelf: &Path, r: Record) -> Result<Held> {
        use std::sync::atomic::AtomicU32;
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let at = SystemTime::now().duration_since(UNIX_EPOCH);
        let nanos = at.unwrap_or_default().as_nanos();
        let id = format!("{nanos:x}p{:x}n{n:x}", std::process::id());
        let at = copies(shelf).join(&id);
        private(&at)?;
        let lock = lock(&at, Duration::ZERO)?;
        // A busy disk can take seconds to sync, and until then another call for
        // this chat would make a second copy. It is synced before a folder is
        // made.
        r.write(&at, false)?;
        Ok(Held { id, at, r, lock })
    }

    fn open(shelf: &Path, id: &str, within: Duration) -> Result<Held> {
        let gone = || NOT_THERE.to_string();
        let at = copies(shelf).join(id);
        if !id_ok(id) || !at.is_dir() {
            return Err(gone());
        }
        let lock = lock(&at, within)?;
        let r = Record::read(&at).ok_or_else(gone)?;
        let mut h = Held {
            id: id.into(),
            at,
            r,
            lock,
        };
        h.came(shelf)?;
        Ok(h)
    }

    /// The last one that brought work may have been cut off: note what it did.
    fn came(&mut self, shelf: &Path) -> Result<()> {
        let Some(key) = self.r.coming.lines().next() else {
            return Ok(());
        };
        if undo::is_done(&shelf.with_file_name("undo"), key)? {
            self.r.brought();
        }
        self.r.coming.clear();
        self.save()
    }

    fn save(&self) -> Result<()> {
        self.r.save(&self.at)
    }

    fn objects(&self) -> PathBuf {
        self.at.join("objects")
    }

    /// Files that a commit doesn't bring back as they were.
    fn files(&self) -> PathBuf {
        self.at.join("files")
    }

    /// The user can amend the commit it began with, and git would delete that
    /// one some day. It is theirs, and only what is kept here needs it.
    fn hold(&mut self) -> Result<()> {
        if !self.r.held.is_empty() {
            return Ok(());
        }
        let (g, _) = Git::open(Path::new(&self.r.top))?;
        self.r.held = "y".into();
        self.save()?;
        g.run(&["update-ref", &format!("{HELD}{}", self.id), &self.r.head])?;
        Ok(())
    }

    /// Forget it. Windows deletes no file that is open.
    fn forget(self) {
        if !self.r.held.is_empty()
            && let Ok((g, _)) = Git::open(Path::new(&self.r.top))
        {
            let _ = g.run(&["update-ref", "-d", &format!("{HELD}{}", self.id)]);
        }
        drop(self.lock);
        let _ = fs::remove_dir_all(&self.at);
    }

    /// Git in the user's folder, able to read what is kept here.
    fn home(&self, shelf: &Path) -> Result<Git> {
        let (mut g, _) = snap::open(Path::new(&self.r.top), shelf)?;
        g.also.push(self.objects());
        Ok(g)
    }

    /// Git in the copy, which is at `at`. An agent could have made it part of
    /// another repository.
    fn inside(&self, shelf: &Path, at: &Path) -> Result<Git> {
        if !at.is_dir() {
            return Err("the folder of this copy isn't there any more".into());
        }
        if !Path::new(&self.r.common).is_dir() {
            return Err(
                "the project was moved or deleted, and without it git can't read this copy".into(),
            );
        }
        let (mut g, _) = snap::open(at, shelf)?;
        let real = |p: &Path| mellifer_sys::canonicalize(p).unwrap_or(p.into());
        if real(&g.common()?) != real(Path::new(&self.r.common)) || real(&g.top) != real(at) {
            return Err(
                "the copy's .git file leads somewhere else by now, so it is left alone".into(),
            );
        }
        g.also.push(self.objects());
        Ok(g)
    }

    /// Keep all that `commit` needs and the commit `not` doesn't have.
    fn keep(&self, g: &Git, commit: &str, not: &str) -> Result<()> {
        let to = self.objects();
        private(&to)?;
        let t = Temp::new(&self.at, "pack");
        moves::pack(g, commit, &[not], &File::create(&t.0).map_err(text)?)?;
        let mut into = g.clone();
        into.own = Some(to);
        into.also.clear();
        moves::take(&into, File::open(&t.0).map_err(text)?, &[])
    }
}

/// A commit with the files of `tree`, which only Mellifer can read.
fn note_commit(g: &mut Git, tree: &str, parent: &str, message: &str) -> Result<String> {
    let shelf = g.shelf.clone().ok_or("a snapshot needs a place")?;
    shelf.write(g, |g| {
        g.run(&["commit-tree", tree, "-p", parent, "-m", message])
    })
}

// --------------------------------------------------------------------- make

/// What is asked for.
#[derive(Debug, Clone, Default)]
pub struct Ask {
    /// For the folder and the branch: small letters, digits and `-`.
    pub name: String,
    /// The service, and the chat it is for. The same chat gets the same copy
    /// again if the first answer was lost.
    pub mine: String,
    pub chat: String,
    /// With what isn't committed.
    pub changes: bool,
    /// Files that git ignores and that are to come along.
    pub files: Vec<String>,
    /// A command to run in it, once it is there.
    pub setup: String,
    /// The first free one is the copy's own: its setup gets it as `PORT`.
    pub ports: Vec<u16>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Made {
    pub id: String,
    /// The folder to work in.
    pub path: String,
    pub branch: String,
    /// What isn't in it, or how the setup command failed.
    pub note: Option<String>,
    /// Of those in [`Ask::ports`].
    pub port: Option<u16>,
}

/// Folders that a program keeps the same on all of the user's computers. It
/// would send every copy around, and hold files that git wants to change.
fn in_cloud(p: &Path) -> bool {
    const NAMES: [&str; 7] = [
        "onedrive",
        "dropbox",
        "google drive",
        "my drive",
        "iclouddrive",
        "mobile documents",
        "cloudstorage",
    ];
    let set = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"];
    let set = set.iter().filter_map(std::env::var_os);
    let mut set = set.filter(|d| !d.is_empty());
    set.any(|d| p.starts_with(d))
        || p.components().any(|c| {
            let c = c.as_os_str().to_string_lossy().to_lowercase();
            // "OneDrive - Contoso"
            NAMES.iter().any(|n| {
                c.strip_prefix(n)
                    .is_some_and(|r| r.is_empty() || r.starts_with([' ', '-', '(']))
            })
        })
}

fn slug(name: &str) -> String {
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    let mut s: String = name.chars().filter(|c| c.is_ascii()).take(32).collect();
    s.retain(|c| ok(c as u8));
    match s.trim_matches('-') {
        "" => "chat".into(),
        s if is_device(s) => format!("chat-{s}"),
        s => s.into(),
    }
}

/// Windows has no files with these names.
fn is_device(name: &str) -> bool {
    let end = |b: &str| matches!(b.as_bytes(), [b'1'..=b'9']);
    matches!(name, "aux" | "con" | "nul" | "prn")
        || ["com", "lpt"]
            .iter()
            .any(|d| name.strip_prefix(d).is_some_and(end))
}

/// Where copies of the repository at `top` can go: beside it, where they are
/// on the same disk, or in Mellifer's own folder.
fn places(top: &Path, shelf: &Path) -> Vec<PathBuf> {
    let name = top.file_name().unwrap_or("project".as_ref());
    let mut all = Vec::new();
    if let Some(above) = top.parent().filter(|_| !in_cloud(top)) {
        all.push(above.join(".mellifer-worktrees").join(name));
    }
    let own = std::path::absolute(shelf).unwrap_or(shelf.into());
    all.push(own.with_file_name("copies").join(name));
    all
}

/// The files a chat's copy gets, as git calls them.
struct Files {
    names: Vec<PathBuf>,
    /// Not as in the last commit, or hidden from git: these come from there
    /// when the uncommitted changes aren't wanted.
    other: Vec<Vec<u8>>,
    longest: usize,
}

fn as_path(name: &[u8]) -> PathBuf {
    #[cfg(unix)]
    let name: &std::ffi::OsStr = std::os::unix::ffi::OsStrExt::from_bytes(name);
    #[cfg(not(unix))]
    let name = &*String::from_utf8_lossy(name);
    PathBuf::from(name)
}

/// As git calls it.
fn as_name(p: &Path) -> Vec<u8> {
    #[cfg(unix)]
    return std::os::unix::ffi::OsStrExt::as_bytes(p.as_os_str()).to_vec();
    #[cfg(not(unix))]
    p.to_string_lossy().replace('\\', "/").into_bytes()
}

fn files_of(g: &Git, changes: bool) -> Result<Files> {
    let new = ["ls-files", "-z", "-c", "-o", "--exclude-standard"];
    let old = ["ls-files", "-z", "-c"];
    let all = g.bytes(if changes { &new } else { &old }, b"")?;
    let mut other = Vec::new();
    if !changes {
        let out = g.bytes(
            &["diff-index", "--name-only", "--no-renames", "-z", "HEAD"],
            b"",
        )?;
        other.extend(words(&out).map(<[u8]>::to_vec));
        let odd = aside::odd(g)?;
        other.extend(odd.hidden.into_iter().chain(odd.skipped));
    }
    let not: HashSet<&[u8]> = other.iter().map(|n| &n[..]).collect();
    // A repository inside has a `/` at its end, and a sign-in stays.
    let mine = |n: &&[u8]| {
        !n.ends_with(b"/")
            && !not.contains(n)
            && !undo::is_work(n)
            && !crate::files::is_login(&g.path(n))
    };
    let mut names: Vec<&[u8]> = words(&all).filter(mine).collect();
    names.sort_unstable();
    names.dedup();
    let longest = words(&all).map(|n| show(n).encode_utf16().count()).max();
    Ok(Files {
        names: names.into_iter().map(as_path).collect(),
        longest: longest.unwrap_or(0),
        other,
    })
}

/// Is there something that a copy would be of no use without?
fn check(g: &Git, odd: &aside::Odd, changes: bool) -> Result<()> {
    crate::carry::own_filter(g)?;
    let there = |n: &&Vec<u8>| there(&g.path(n).join(".git"));
    let inside: Vec<String> = odd.inside.iter().filter(there).map(|n| show(n)).collect();
    if !inside.is_empty() {
        return Err(format!(
            "This project has other repositories in it (submodules: {}), and a copy would be \
             without them. Let the chat work in the folder itself.",
            crate::staying::few(&inside)
        ));
    }
    if changes && !odd.unmerged.is_empty() {
        return Err(
            "A merge is half done in this folder. Finish it first, or take a copy without the \
             uncommitted changes."
                .into(),
        );
    }
    Ok(())
}

/// A folder and a branch that nobody has. Returns the copy's top.
fn found(h: &mut Held, g: &Git, root: &Path, name: &str) -> Result<PathBuf> {
    let bad = |e| format!("{} can't be made: {e}", root.display());
    fs::create_dir_all(root).map_err(bad)?;
    let root = mellifer_sys::canonicalize(root).map_err(bad)?;
    // A branch `mellifer` leaves no room for one inside.
    let in_the_way = g.id("refs/heads/mellifer").is_some();
    let start = if in_the_way { "mellifer-" } else { "mellifer/" };
    for n in 1..1000 {
        let name = match n {
            1 => name.to_string(),
            n => format!("{name}-{n}"),
        };
        let at = root.join(&name);
        let branch = format!("{start}{name}");
        if there(&at)
            || there(&PathBuf::from(format!("{}{LEFT}", at.display())))
            || g.id(&format!("refs/heads/{branch}")).is_some()
        {
            continue;
        }
        // Whoever makes it has it, and nobody else deletes it.
        match fs::create_dir(&at) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            r => r.map_err(bad)?,
        }
        h.r.at = at.to_string_lossy().into_owned();
        h.r.branch = branch.clone();
        h.save()?;
        step("folder")?;
        let plain = g.clone().with("worktree.useRelativePaths", "false");
        let made = plain.run(&[
            "worktree",
            "add",
            "-q",
            "--no-checkout",
            "-b",
            &branch,
            "--",
            &h.r.at,
            &h.r.head,
        ]);
        if let Err(e) = made {
            // Another one got the branch just now.
            let taken = g.id(&format!("refs/heads/{branch}")).is_some();
            let _ = fs::remove_dir_all(&at);
            h.r.at.clear();
            h.r.branch.clear();
            h.save()?;
            if taken {
                continue;
            }
            return Err(format!("git can't make a copy here: {e}"));
        }
        step("worktree")?;
        let t = fs::read_to_string(at.join(".git")).map_err(text)?;
        let admin = t.trim_end().strip_prefix("gitdir: ");
        h.r.admin = admin.ok_or("git made something unexpected")?.into();
        h.save()?;
        return Ok(at);
    }
    Err("there are too many copies of that name".into())
}

/// Tell git what is in the new folder: the last commit, and which files a
/// sparse checkout leaves out.
fn tell_git(g: &Git, from: &Git, head: &str) -> Result<()> {
    let (mine, old) = (g.dir()?, from.dir()?);
    let sparse = Path::new("info").join("sparse-checkout");
    if old.join(&sparse).is_file() && !mine.join(&sparse).exists() {
        fs::create_dir_all(mine.join("info")).map_err(text)?;
        fs::copy(old.join(&sparse), mine.join(&sparse)).map_err(text)?;
        for k in ["core.sparseCheckout", "core.sparseCheckoutCone"] {
            // Set for that folder alone; newer versions of git do it so.
            if let Ok(v @ ("true" | "false")) =
                from.run(&["config", "--worktree", "--get", k]).as_deref()
                && old.join("config.worktree").is_file()
            {
                g.run(&["config", "--worktree", k, v])?;
            }
        }
    }
    g.run(&["read-tree", head])?;
    let all = from.bytes(&["ls-files", "-v", "-z"], b"")?;
    let mut skipped = Vec::new();
    for w in words(&all) {
        if let [b'S' | b's', _, name @ ..] = w
            && !there(&from.path(name))
        {
            skipped.extend_from_slice(name);
            skipped.push(0);
        }
    }
    if !skipped.is_empty() {
        // One that is only staged isn't in this index.
        let known = g.bytes(&["ls-files", "-z"], b"")?;
        let known: HashSet<&[u8]> = words(&known).collect();
        let names: Vec<&[u8]> = words(&skipped).filter(|n| known.contains(n)).collect();
        let names = names.join(&0);
        if !names.is_empty() {
            g.bytes(
                &["update-index", "--skip-worktree", "-z", "--stdin"],
                &names,
            )?;
        }
    }
    Ok(())
}

/// Files that are other in the folder than in the last commit, from there.
fn from_commit(g: &Git, head: &str, other: &[Vec<u8>]) -> Result<()> {
    if other.is_empty() {
        return Ok(());
    }
    let known = g.bytes(&["ls-files", "-s", "-z"], b"")?;
    let known: HashSet<&[u8]> = words(&known)
        .filter(|w| !w.starts_with(b"160000"))
        .filter_map(|w| Some(&w[w.iter().position(|b| *b == b'\t')? + 1..]))
        .collect();
    let mut all: Vec<&[u8]> = other.iter().map(|n| &n[..]).collect();
    all.retain(|n| known.contains(n));
    all.sort_unstable();
    all.dedup();
    if all.is_empty() {
        return Ok(());
    }
    let set: HashSet<&[u8]> = all.iter().copied().collect();
    let mut big = large::of(g, head)?;
    big.retain(|l| set.contains(&l.name[..]));
    let gone = large::missing(g, &big)?;
    if !gone.is_empty() {
        return Err(format!(
            "The content of {} isn't here, and git-lfs would have to fetch it. Run `git lfs pull` \
             first, or take the uncommitted changes along.",
            large::names(&gone)
        ));
    }
    let mut names = all.join(&0);
    names.push(0);
    g.bytes(&["checkout-index", "-f", "-q", "-z", "--stdin"], &names)?;
    Ok(())
}

/// Files and folders git ignores, a folder with `/` at its end.
fn ignored(g: &Git) -> Result<Vec<Vec<u8>>> {
    let args = [
        "ls-files",
        "-z",
        "-o",
        "-i",
        "--exclude-standard",
        "--directory",
    ];
    let all = g.bytes(&args, b"")?;
    Ok(words(&all).map(<[u8]>::to_vec).collect())
}

/// Is a file that git ignores one that the project doesn't work without?
fn is_wanted(name: &str) -> bool {
    let low = name.to_lowercase();
    let file = low.rsplit('/').next().unwrap_or(&low);
    const WHOLE: [&str; 14] = [
        ".dev.vars",
        ".envrc",
        ".flaskenv",
        ".npmrc",
        ".secrets",
        "auth.json",
        "compose.override.yaml",
        "compose.override.yml",
        "docker-compose.override.yaml",
        "docker-compose.override.yml",
        "local.properties",
        "local.settings.json",
        "local_settings.py",
        "master.key",
    ];
    const END: [&str; 12] = [
        ".env",
        ".key",
        ".keystore",
        ".local",
        ".local.js",
        ".local.json",
        ".local.php",
        ".local.toml",
        ".local.ts",
        ".local.yaml",
        ".local.yml",
        ".pem",
    ];
    WHOLE.contains(&file)
        || file == ".env"
        || file.starts_with(".env.")
        || END.iter().any(|e| file.ends_with(e))
}

/// What a copy of `dir` could need and git doesn't have: for the user to say
/// yes or no to, once.
pub fn wanted(dir: &Path) -> Result<Vec<String>> {
    let (g, _) = snap::plain(dir)?;
    let mut out = all_wanted(&g)?;
    out.truncate(WANTED);
    Ok(out)
}

fn all_wanted(g: &Git) -> Result<Vec<String>> {
    let mut out: Vec<String> = ignored(g)?
        .iter()
        .filter(|n| !n.ends_with(b"/") && !crate::files::is_login(&g.path(n)))
        .filter(|n| {
            let m = fs::symlink_metadata(g.path(n));
            m.is_ok_and(|m| m.is_file() && m.len() <= MAX_WANTED)
        })
        .map(|n| show(n))
        .filter(|n| is_wanted(n) && !n.chars().any(char::is_control))
        .collect();
    out.sort_by_key(|n| (n.matches('/').count(), n.clone()));
    Ok(out)
}

/// Is content shared on this disk until somebody writes?
fn shares(dir: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        let (a, b) = (Temp::new(dir, "share"), Temp::new(dir, "share"));
        let clone = || {
            fs::write(&a.0, "x").ok()?;
            let (from, to) = (File::open(&a.0).ok()?, File::create(&b.0).ok()?);
            rustix::fs::ioctl_ficlone(&to, &from).ok()
        };
        clone().is_some()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = dir;
        false
    }
}

/// What git ignores and the copy is to have. Returns what isn't there.
fn extras(
    g: &Git,
    to: &Path,
    files: &[String],
    set_up: bool,
    stop: &AtomicBool,
) -> Result<Vec<String>> {
    let mut notes = Vec::new();
    let top = mellifer_sys::canonicalize(&g.top).map_err(text)?;
    let inside = |f: &&String| {
        let mut c = Path::new(f).components();
        !f.is_empty() && c.all(|c| matches!(c, Component::Normal(_)))
    };
    let (mut single, mut whole) = (Vec::new(), Vec::new());
    for f in files.iter().filter(inside) {
        let rel = PathBuf::from(f);
        let first = rel.components().next().map(|c| c.as_os_str().to_owned());
        let git = first.is_some_and(|c| c.eq_ignore_ascii_case(".git"));
        if git || crate::files::is_login(&g.top.join(&rel)) || there(&to.join(&rel)) {
            continue;
        }
        match fs::symlink_metadata(g.top.join(&rel)) {
            Ok(m) if m.is_dir() => whole.push((rel, MOST)),
            Ok(_) => single.push(rel),
            Err(_) => {}
        }
    }
    spread::files(&top, to, &single, stop)?;
    // Packages: what a chat would otherwise have to install first.
    let shares = shares(&g.dir()?);
    let mut pnpm = false;
    for n in ignored(g)?.iter().filter(|n| n.ends_with(b"/")) {
        let rel = as_path(&n[..n.len() - 1]);
        let name = rel.file_name().unwrap_or_default().to_string_lossy();
        let packages = matches!(
            &*name,
            "node_modules" | "vendor" | "bower_components" | "Pods"
        );
        // Links into its own store, which it makes anew in a moment.
        if packages && g.top.join(&rel).join(".modules.yaml").exists() {
            pnpm = true;
            continue;
        }
        // What was built is only of use where it costs nothing.
        let built = shares && name == "target" && g.top.join(&rel).join("CACHEDIR.TAG").exists();
        if (packages || built) && !whole.iter().any(|w| w.0 == rel) {
            whole.push((rel, if shares { MOST_SHARED } else { MOST }));
        }
    }
    if pnpm && !set_up {
        notes.push(
            "pnpm's packages aren't in it: `pnpm install --offline` as the project's setup \
             command puts them into each copy"
                .into(),
        );
    }
    for (rel, most) in whole {
        if there(&to.join(&rel)) {
            continue;
        }
        let name = rel.display();
        match spread::folder(&top, to, &rel, most, stop) {
            Ok(None) => {}
            Ok(Some(Not::TooBig)) => notes.push(format!("{name} is too big to come along")),
            Ok(Some(Not::LeadsOut)) => notes.push(format!(
                "{name} didn't come along: a link in it leads out of the project"
            )),
            Err(e) if e == spread::STOPPED => return Err(e),
            Err(e) => notes.push(format!("{name} didn't come along ({e})")),
        }
    }
    Ok(notes)
}

/// Run the user's command in the copy. What went wrong, if anything did.
fn set_up(r: &Record, port: Option<u16>, stop: &AtomicBool) -> Result<Option<String>> {
    let cmd = r.setup.trim();
    if cmd.is_empty() {
        return Ok(None);
    }
    #[cfg(windows)]
    let mut c = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd.exe");
        // cmd takes the rest of the line as is, inside one pair of quotes.
        c.raw_arg("/D /S /C \"").raw_arg(cmd).raw_arg("\"");
        c
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", cmd]);
        c
    };
    c.current_dir(r.folder())
        .env("MELLIFER_PROJECT", &r.dir)
        .env("CI", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for k in mellifer_sys::OUR_SECRETS {
        c.env_remove(k);
    }
    mellifer_sys::isolate(&mut c);
    if let Some(p) = user_path() {
        c.env("PATH", p);
    }
    if let Some(p) = port {
        c.env("PORT", p.to_string());
    }
    let end = |said: &str| {
        let all: Vec<&str> = said.lines().filter(|l| !l.trim().is_empty()).collect();
        all[all.len().saturating_sub(12)..].join("\n")
    };
    Ok(match until_done_or(c, stop) {
        // It runs again from its start the next time.
        Ok(ran) if !ran.ok && stop.load(Ordering::Relaxed) => {
            return Err(spread::STOPPED.into());
        }
        Ok(ran) if ran.late => {
            Some("The setup command took over 10 minutes and was stopped.".into())
        }
        Ok(ran) if !ran.ok => Some(format!(
            "The setup command failed. It said:\n{}",
            end(&ran.said)
        )),
        Ok(_) => None,
        Err(e) => Some(format!("The setup command can't be run: {e}")),
    })
}

/// Note the times of the new files in git's index, or the first `git status`
/// reads them all. Only while nobody works there: a `git commit` of an agent
/// fails when `index.lock` is there for a moment.
fn refresh(g: &Git) {
    let _ = g.run(&["update-index", "-q", "--refresh"]);
}

/// Make a copy of the project in `dir`. Asked twice for one chat, it is the
/// same one.
pub fn make(dir: &Path, shelf: &Path, ask: &Ask, stop: &AtomicBool) -> Result<Made> {
    private(&copies(shelf))?;
    tidy_within(shelf, &ask.mine, Duration::ZERO);
    // Beside the rest: Windows takes its time to say that nobody is there.
    let all = ask.ports.clone();
    let port = std::thread::spawn(move || crate::port::first_free(&all));
    let port = move || port.join().ok().flatten();
    if let Some(mut h) = of_chat(shelf, ask)? {
        // It was cut off while its setup ran. The user may have put the command
        // right since then.
        let port = port();
        if !h.r.setup.is_empty() {
            h.r.setup.clone_from(&ask.setup);
            h.save()?;
            finish_setup(&mut h, shelf, port, stop)?;
        }
        return Ok(Made {
            port,
            ..h.r.made(&h.id)
        });
    }
    let dir = mellifer_sys::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let r = Record {
        mine: ask.mine.clone(),
        chat: ask.chat.clone(),
        dir: dir.to_string_lossy().into_owned(),
        made: now().to_string(),
        files: ask.files.join("\n"),
        setup: ask.setup.clone(),
        ..Record::default()
    };
    // Before anything that takes time: a second call has to find it.
    let mut h = Held::new(shelf, r)?;
    let made = open(&mut h, &dir, shelf).and_then(|g| fill(&mut h, g, shelf, ask, stop));
    if let Err(e) = made {
        if e != CRASH {
            throw_away(h);
        }
        return Err(e);
    }
    let port = port();
    finish_setup(&mut h, shelf, port, stop)?;
    Ok(Made {
        port,
        ..h.r.made(&h.id)
    })
}

fn open(h: &mut Held, dir: &Path, shelf: &Path) -> Result<Git> {
    undo::mend(dir, shelf);
    let (mut g, prefix) = snap::open(dir, shelf)?;
    let real = |p: PathBuf| mellifer_sys::canonicalize(&p).unwrap_or(p);
    g.top = real(g.top.clone());
    h.r.top = g.top.to_string_lossy().into_owned();
    h.r.common = real(g.common()?).to_string_lossy().into_owned();
    h.r.prefix = prefix;
    Ok(g)
}

/// The copy that this chat has already. One that is being made is waited for.
fn of_chat(shelf: &Path, ask: &Ask) -> Result<Option<Held>> {
    for id in names(&copies(shelf)) {
        let at = copies(shelf).join(&id);
        let mine = |r: &Record| r.mine == ask.mine && r.chat == ask.chat;
        let live = |r: &Record| matches!(r.far, Far::Making | Far::Ready);
        if Record::read(&at).is_none_or(|r| !mine(&r) || !live(&r)) {
            continue;
        }
        let h = Held::open(shelf, &id, Duration::from_secs(15 * 60))?;
        if h.r.far == Far::Ready && h.r.folder().is_dir() {
            return Ok(Some(h));
        }
    }
    Ok(None)
}

fn fill(h: &mut Held, g: Git, shelf: &Path, ask: &Ask, stop: &AtomicBool) -> Result<()> {
    let head = g.id("HEAD^{commit}").ok_or(
        "This project has no commit yet, and a copy begins with one. Make a first commit, or let \
         the chat work in the folder itself.",
    )?;
    h.r.head = head.clone();
    // Side by side: starting a program takes a while on Windows.
    let (odd, files) = std::thread::scope(|s| {
        let odd = s.spawn(|| aside::odd(&g));
        let files = files_of(&g, ask.changes);
        let broke = |_| Err("looking at the project broke off".to_string());
        (odd.join().unwrap_or_else(broke), files)
    });
    let (odd, files) = (odd?, files?);
    check(&g, &odd, ask.changes)?;
    let mut notes = Vec::new();
    let long = cfg!(windows)
        && g.run(&["config", "--type=bool", "--get", "core.longpaths"])
            .as_deref()
            != Ok("true");
    let name = slug(&ask.name);
    let top = PathBuf::from(&h.r.top);
    let mut why = String::new();
    let mut at = None;
    for root in places(&top, shelf) {
        // With room for a number at its end.
        let len = root.to_string_lossy().encode_utf16().count() + name.len() + 5 + files.longest;
        if long && len > LONG {
            why = format!(
                "Some paths in a copy would have {len} characters, and Windows stops at {LONG}. \
                 Run `git config --global core.longpaths true`, or move the project to a folder \
                 with a shorter name."
            );
            continue;
        }
        match found(h, &g, &root, &name) {
            Ok(a) => {
                at = Some(a);
                break;
            }
            Err(e) if e == CRASH => return Err(e),
            Err(e) => why = e,
        }
    }
    let at = at.ok_or(why)?;
    let mut inside = g.clone();
    inside.top.clone_from(&at);
    inside.set_dirs(PathBuf::from(&h.r.admin), PathBuf::from(&h.r.common));
    let (copied, base, told) = std::thread::scope(|s| {
        let base = s.spawn(|| begins_with(h, &g, &head, ask.changes));
        let told = s.spawn(|| tell_git(&inside, &g, &head));
        let copied = spread::files(&top, &at, &files.names, stop);
        let broke = "looking at the project broke off";
        (
            copied,
            base.join().unwrap_or_else(|_| Err(broke.into())),
            told.join().unwrap_or_else(|_| Err(broke.into())),
        )
    });
    let mut other = copied?;
    let (base, left_out) = base?;
    told?;
    step("files")?;
    if !ask.changes {
        from_commit(&inside, &head, &files.other)?;
        let all = files.other.iter().map(|n| as_path(n)).collect();
        other.moved.extend(spread::own_links(&top, &at, all, false));
    }
    inside.also.push(h.objects());
    h.r.swaps = settle(&mut inside, &base, &other)?;
    if !other.out.is_empty() {
        let names: Vec<String> = other.out.iter().map(|n| show(&as_name(n))).collect();
        notes.push(format!(
            "it is without what is behind a link that leads elsewhere: {}",
            crate::staying::few(&names)
        ));
    }
    if !left_out.is_empty() {
        notes.push(format!(
            "it is without the repositories inside: {}",
            crate::staying::few(&left_out)
        ));
    }
    let more = std::thread::scope(|s| {
        s.spawn(|| refresh(&inside));
        extras(&g, &at, &ask.files, !ask.setup.is_empty(), stop)
    });
    notes.extend(more?);
    h.r.own = noted(&at, &h.r.files, Vec::new());
    if stop.load(Ordering::Relaxed) {
        return Err(spread::STOPPED.into());
    }
    h.r.base = base;
    h.r.note = notes.join("; ");
    h.r.far = Far::Ready;
    h.save()?;
    step("ready")?;
    Ok(())
}

/// The tree a copy begins with, kept: the way back needs it. And the
/// repositories inside that git doesn't know.
fn begins_with(h: &Held, g: &Git, head: &str, changes: bool) -> Result<(String, Vec<String>)> {
    let mut g = g.clone();
    let old = g.id(&format!("{head}^{{tree}}"));
    let old = old.ok_or("the last commit can't be read")?;
    if !changes {
        return Ok((old, Vec::new()));
    }
    let (tree, odd) = snap::tree_and(&mut g, "")?;
    if tree != old {
        let c = note_commit(&mut g, &tree, head, "How a copy began")?;
        h.keep(&g, &c, head)?;
    }
    Ok((tree, odd.new.iter().map(|n| show(n)).collect()))
}

fn finish_setup(h: &mut Held, shelf: &Path, port: Option<u16>, stop: &AtomicBool) -> Result<()> {
    if h.r.setup.trim().is_empty() {
        return Ok(());
    }
    let bad = set_up(&h.r, port, stop)?;
    // What it made is no work of the chat.
    if let Ok(g) = h.inside(shelf, Path::new(&h.r.at))
        && let Ok(all) = all_wanted(&g)
    {
        h.r.own = noted(&g.top, &h.r.files, all);
    }
    if let Some(bad) = bad {
        let note = std::mem::take(&mut h.r.note);
        h.r.note = if note.is_empty() {
            bad
        } else {
            format!("{note}. {bad}")
        };
    }
    h.r.setup.clear();
    h.save()
}

/// Nobody has worked in it: all of it goes.
fn throw_away(h: Held) {
    let r = &h.r;
    if !r.at.is_empty() {
        let at = Path::new(&r.at);
        let _ = remove(at);
        if there(at) {
            // Tried again by `tidy`.
            return;
        }
        drop_git(r, &r.head);
    }
    h.forget();
}

/// Without `..`: what it leads to can be gone.
fn straight(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => drop(out.pop()),
            c => out.push(c),
        }
    }
    out
}

/// Delete a folder; a virus scanner can have a file open for a moment.
fn remove(at: &Path) -> std::io::Result<()> {
    let until = Instant::now() + Duration::from_secs(if cfg!(windows) { 5 } else { 0 });
    loop {
        match fs::remove_dir_all(at) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(100)),
            r => return r,
        }
    }
}

/// Git forgets the copy, and its branch if that is still at `tip`. Only what
/// it had for this copy: `worktree prune` would also drop those of others
/// whose disk is away.
fn drop_git(r: &Record, tip: &str) {
    // Looked for: a crash can come before its name was written down.
    let all = Path::new(&r.common).join("worktrees");
    for n in names(&all) {
        let at = all.join(&n);
        let to = fs::read_to_string(at.join("gitdir")).unwrap_or_default();
        // Newer versions of git can write it from there.
        let to = straight(&at.join(to.trim_end()));
        if to.parent() == Some(&*straight(Path::new(&r.at))) {
            let _ = fs::remove_dir_all(at);
        }
    }
    if !tip.is_empty()
        && !r.branch.is_empty()
        && let Ok((g, _)) = Git::open(Path::new(&r.top))
    {
        let _ = g.run(&["update-ref", "-d", &format!("refs/heads/{}", r.branch), tip]);
    }
}

// --------------------------------------------------------------- how it stands

/// What is in a copy that the folder doesn't have.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stand {
    /// The branch it is on now.
    pub branch: String,
    /// Files that are other than at the start, or when they were last brought
    /// back.
    pub changed: usize,
    /// Commits made there.
    pub commits: usize,
    /// Repositories in it that git doesn't know: they can't be kept.
    pub inside: Vec<String>,
    /// Why its work can't be read, and so not kept either.
    pub trouble: Option<String>,
    /// Files with work that git ignores: they can't be brought.
    pub ignored: Vec<String>,
}

pub fn stand(shelf: &Path, id: &str) -> Result<Stand> {
    let h = Held::open(shelf, id, Duration::from_secs(20))?;
    Ok(stand_of(&h, shelf))
}

fn stand_of(h: &Held, shelf: &Path) -> Stand {
    let look = || {
        let mut g = h.inside(shelf, Path::new(&h.r.at))?;
        let (tree, odd) = snap::tree_and(&mut g, "")?;
        // A base that is gone leaves the first commit to compare with.
        let base = readable(&g, &h.r);
        let now = as_at_home(h, &mut g, &base, &tree)?;
        let count = g.run(&["rev-list", "--count", &format!("{}..HEAD", h.r.head)]);
        Ok::<_, String>(Stand {
            branch: branch_of(&g).unwrap_or_default(),
            changed: now.all.len(),
            commits: count.ok().and_then(|c| c.parse().ok()).unwrap_or(0),
            inside: odd.new.iter().map(|n| show(n)).collect(),
            trouble: None,
            ignored: said(ignored_work(h, &g, &now)?, &h.r.files),
        })
    };
    look().unwrap_or_else(|e| Stand {
        branch: h.r.branch.clone(),
        trouble: Some(e),
        ..Stand::default()
    })
}

// ------------------------------------------------- what is other in a copy

/// Make git take links that lead into the copy, and what isn't in it, for
/// unchanged. Returns these files as they are here and as they are in `want`,
/// the tree the copy begins with, so that nobody takes them for work.
fn settle(g: &mut Git, want: &str, other: &spread::Odd) -> Result<String> {
    if other.moved.is_empty() && other.out.is_empty() {
        return Ok(String::new());
    }
    let known = g.bytes(&["ls-files", "-z"], b"")?;
    let known: HashSet<&[u8]> = words(&known).collect();
    let marks = [
        ("--assume-unchanged", &other.moved),
        ("--skip-worktree", &other.out),
    ];
    for (how, names) in marks {
        let names: Vec<Vec<u8>> = names.iter().map(|n| as_name(n)).collect();
        let names: Vec<&[u8]> = names.iter().map(|n| &n[..]).collect();
        let names: Vec<&[u8]> = names.into_iter().filter(|n| known.contains(n)).collect();
        if !names.is_empty() {
            let names = [&names.join(&0)[..], b"\0"].concat();
            g.bytes(&["update-index", how, "-z", "--stdin"], &names)?;
        }
    }
    let is = snap::tree(g, "")?;
    let all = differ(g, &is, want)?;
    let ours: HashSet<Vec<u8>> = other
        .moved
        .iter()
        .chain(&other.out)
        .map(|n| as_name(n))
        .collect();
    let mut out = String::new();
    for (n, (here, home)) in all.iter().filter(|(n, _)| ours.contains(*n)) {
        let Ok(n) = std::str::from_utf8(n) else {
            continue;
        };
        if !n.contains(['\n', '\r', '\0']) {
            let (a, b) = (here, home);
            out.push_str(&format!("{} {} {} {} {n}\n", a.mode, a.id, b.mode, b.id));
        }
    }
    Ok(out)
}

impl Record {
    /// What [`settle`] said: how a file is here, and at home.
    fn swaps(&self) -> impl Iterator<Item = (&[u8], Entry, Entry)> {
        self.swaps.lines().filter_map(|l| {
            let mut w = l.splitn(5, ' ');
            let mut entry = || {
                let (mode, id) = (w.next()?.into(), w.next()?.into());
                Some(Entry { mode, id })
            };
            let (here, home) = (entry()?, entry()?);
            Some((w.next()?.as_bytes(), here, home))
        })
    }
}

/// The copy as the folder would have it.
struct AtHome {
    tree: String,
    /// What is other than at its start.
    all: Differ,
    /// Files it began with that git ignores by now, as they were. They are
    /// still there, so nobody deleted them.
    stays: Vec<(Vec<u8>, Entry)>,
    /// Links of the agent's that lead into the copy, as they lead home.
    links: Vec<(Vec<u8>, Entry)>,
}

/// Where a link that leads into the copy leads at home, if this one does.
fn way_home(h: &Held, target: &[u8]) -> Option<String> {
    let plain = |p: &Path| {
        let t = p.to_str()?.to_string();
        Some(match cfg!(windows) {
            true => t.replace('\\', "/").trim_start_matches("//?/").into(),
            false => t,
        })
    };
    let target = as_path(target);
    if !target.is_absolute() {
        return None;
    }
    let at = plain(Path::new(&h.r.at))?;
    let rest = |t: &Path| {
        let t = plain(&straight(t))?;
        let same = match cfg!(windows) {
            true => t.get(..at.len())?.eq_ignore_ascii_case(&at),
            false => t.starts_with(&at),
        };
        let rest = same.then(|| t[at.len()..].to_string())?;
        (rest.is_empty() || rest.starts_with('/')).then_some(rest)
    };
    // Under another name of the same folder, like /tmp on a Mac.
    let real = || {
        let (above, name) = (target.parent()?, target.file_name()?);
        rest(&mellifer_sys::canonicalize(above).ok()?.join(name))
    };
    let rest = rest(&target).or_else(real)?;
    Some(plain(Path::new(&h.r.top))? + &rest)
}

fn links_home(h: &Held, g: &mut Git, all: &Differ) -> Result<Vec<(Vec<u8>, Entry)>> {
    let mut found = Vec::new();
    for (n, (_, now)) in all.iter().filter(|(_, (_, e))| e.mode == LINK) {
        if let Some(to) = way_home(h, &blob(g, now)?) {
            found.push((n.clone(), to));
        }
    }
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let shelf = g.shelf.clone().ok_or("a snapshot needs a place")?;
    shelf.write(g, |g| {
        let mut out = Vec::new();
        for (n, to) in found {
            let id = g.bytes(&["hash-object", "-w", "--stdin"], to.as_bytes())?;
            let (mode, id) = (LINK.into(), show(&id).trim().into());
            out.push((n, Entry { mode, id }));
        }
        Ok(out)
    })
}

/// `tree` is a snapshot of the copy, which `g` is in.
fn as_at_home(h: &Held, g: &mut Git, base: &str, tree: &str) -> Result<AtHome> {
    let mut all = differ(g, base, tree)?;
    let mut lines = Vec::new();
    for (name, here, home) in h.r.swaps() {
        if all.get(name).is_some_and(|(_, now)| *now == here) {
            lines.extend(home.line(name));
            all.remove(name);
        }
    }
    let links = links_home(h, g, &all)?;
    for (n, e) in &links {
        lines.extend(e.line(n));
        if let Some(both) = all.get_mut(n) {
            both.1 = e.clone();
        }
    }
    all.retain(|_, (was, now)| was != now);
    let gone: Vec<Vec<u8>> = all
        .iter()
        .filter(|(_, (_, now))| !now.there())
        .map(|(n, _)| n.clone())
        .collect();
    let mut stays = Vec::new();
    if !gone.is_empty() {
        let root = mellifer_sys::spot::Root::open(&g.top).map_err(text)?;
        for n in gone {
            let spot = root.spot(&n, false).ok().flatten();
            let is = spot.is_some_and(|s| s.is_there().unwrap_or(false));
            if !is || g.path(&n).is_dir() {
                continue;
            }
            if let Some((was, _)) = all.remove(&n) {
                lines.extend(was.line(&n));
                stays.push((n, was));
            }
        }
    }
    let tree = match lines.is_empty() {
        true => tree.to_string(),
        false => with_lines(g, tree, &lines)?,
    };
    Ok(AtHome {
        tree,
        all,
        stays,
        links,
    })
}

/// `tree` with other files, as `update-index --index-info` takes them.
fn with_lines(g: &mut Git, tree: &str, lines: &[u8]) -> Result<String> {
    let shelf = g.shelf.clone().ok_or("a snapshot needs a place")?;
    let index = Temp::new(&g.dir()?, "home");
    let (also, before) = (g.also.clone(), g.index.replace(index.0.clone()));
    let made = shelf.write(g, |g| {
        // As in `bring`: it is put together from several places.
        g.also = also;
        g.run(&["read-tree", tree])?;
        let how = ["update-index", "--add", "--replace", "-z", "--index-info"];
        g.bytes(&how, lines)?;
        g.run(&["write-tree"])
    });
    g.index = before;
    made
}

/// The files and links among `todo` and in the folders among them. `None` if
/// there are more than `most`.
fn walk(top: &Path, todo: &[&str], most: usize) -> Option<Vec<String>> {
    let (mut out, mut dirs) = (Vec::new(), Vec::new());
    for n in todo {
        match fs::symlink_metadata(top.join(n)) {
            Ok(m) if m.is_dir() => dirs.push(n.trim_end_matches('/').to_string()),
            Ok(_) => out.push(n.to_string()),
            Err(_) => {}
        }
    }
    while let Some(d) = dirs.pop() {
        for e in fs::read_dir(top.join(&d)).into_iter().flatten().flatten() {
            let n = format!("{d}/{}", e.file_name().to_string_lossy());
            match e.file_type() {
                Ok(t) if t.is_dir() => dirs.push(n),
                Ok(t) if t.is_file() || t.is_symlink() => out.push(n),
                _ => {}
            }
        }
        if out.len() > most {
            return None;
        }
    }
    Some(out)
}

/// The content of so many files that git ignores is noted, of so many bytes
/// together, if they are no larger than this. All of it is read at each look.
/// Of the others only size and time are known, and these don't tell enough.
const MOST_OWN: usize = 2000;
const MOST_READ: u64 = 128 << 20;
const LARGE: u64 = 16 << 20;

/// So many files that came along are compared.
#[cfg(not(test))]
fn looked() -> usize {
    20_000
}

#[cfg(test)]
thread_local! {
    static LOOKED: std::cell::Cell<usize> = const { std::cell::Cell::new(20_000) };
}

#[cfg(test)]
fn looked() -> usize {
    LOOKED.with(|l| l.get())
}

/// In place of a version: a folder with too many files, a file that went
/// where git ignores it, and one that was deleted before the whole copy was.
const MANY: &str = "many";
const WENT: &str = "went";
const GONE: &str = "gone";

/// The version of what is there, of a link where it leads.
fn content(at: &Path) -> Option<String> {
    match fs::read_link(at) {
        Ok(to) => Some(format!("l{}", version(to.to_string_lossy().as_bytes()))),
        Err(_) => fs::read(at).ok().map(|b| version(&b)),
    }
}

/// The size of a file, and when it was changed.
fn stamp(at: &Path) -> Option<String> {
    let m = fs::symlink_metadata(at).ok()?;
    let t = m.modified().ok()?.duration_since(UNIX_EPOCH);
    Some(format!("{}.{}", m.len(), t.unwrap_or_default().as_nanos()))
}

/// A line for each file that git ignores and that is there from the start: its
/// version, size and time, and its name. `chosen` are the files and folders
/// that the user chose, `more` some other files.
fn noted(top: &Path, chosen: &str, more: Vec<String>) -> String {
    let (mut out, mut all) = (String::new(), Vec::new());
    let size = |n: &str| fs::symlink_metadata(top.join(n)).map_or(0, |m| m.len());
    let mut add = |n: String, in_folder: bool| all.push((in_folder, size(&n), n));
    more.into_iter().for_each(|n| add(n, false));
    let mut room = looked();
    for c in chosen.lines() {
        match walk(top, &[c], room) {
            None => out.push_str(&format!("{MANY} {}\n", c.trim_end_matches('/'))),
            Some(f) => {
                room -= f.len();
                f.into_iter().for_each(|n| {
                    let in_folder = n != c;
                    add(n, in_folder);
                });
            }
        }
    }
    // What was chosen by its own name first, then the content of as many as
    // possible.
    all.sort();
    let mut names = HashSet::new();
    // One name in a line is all there can be. Without a line it counts as new.
    all.retain(|(_, _, n)| !n.contains(['\n', '\r']) && names.insert(n.clone()));
    let (mut count, mut bytes) = (0, 0);
    let all: Vec<_> = all
        .into_iter()
        .map(|(_, size, n)| {
            let read = size <= LARGE && count < MOST_OWN && bytes + size <= MOST_READ;
            if read {
                (count, bytes) = (count + 1, bytes + size);
            }
            (n, read)
        })
        .collect();
    let lines = std::sync::Mutex::new(vec![String::new(); all.len()]);
    let each: Vec<_> = all.iter().enumerate().collect();
    let done = spread::each(&each, &AtomicBool::new(false), |(i, (n, read))| {
        let at = top.join(n);
        // The time first: an edit in between is one later.
        if let Some(stamp) = stamp(&at) {
            let its = if *read { content(&at) } else { None };
            let line = format!("{}~{stamp} {n}\n", its.unwrap_or_default());
            lines.lock().unwrap_or_else(|p| p.into_inner())[*i] = line;
        }
        Ok(())
    });
    debug_assert!(done.is_ok());
    let lines = lines.into_inner().unwrap_or_else(|p| p.into_inner());
    out + &lines.concat()
}

/// Is the file other than noted? `None`: only its size and time are known, and
/// they are the same. That is no proof: a program can put the time back, and
/// one that writes through a map of the file doesn't change it on Windows.
fn is_other(at: &Path, was: &str) -> Option<bool> {
    let (its, then) = was.split_once('~').unwrap_or((was, ""));
    if its.is_empty() {
        return match stamp(at).is_some_and(|s| s == then) {
            true => None,
            false => Some(true),
        };
    }
    // Not read if its size says it already.
    let size = its.split_once('-').and_then(|v| v.0.parse::<u64>().ok());
    let m = fs::symlink_metadata(at);
    let resized = size.is_some_and(|s| m.is_ok_and(|m| m.is_file() && m.len() != s));
    Some(resized || content(at).is_none_or(|c| c != its))
}

/// What git ignores in a copy and the folder may not have.
#[derive(Default)]
struct Work {
    names: Vec<String>,
    /// Files that may have been changed or not.
    unsure: Vec<String>,
    /// Folders with more files than can be compared, and how many.
    many: Vec<(String, usize)>,
}

/// `21,000`.
fn thousands(n: usize) -> String {
    match n {
        0..1000 => n.to_string(),
        _ => format!("{},{:03}", thousands(n / 1000), n % 1000),
    }
}

/// For the user. `chosen`: see [`noted`].
fn said(w: Work, chosen: &str) -> Vec<String> {
    let (mut all, mut many) = (w.names, w.many);
    let mut left = w.unsure;
    for c in chosen.lines().map(|c| c.trim_end_matches('/')) {
        let (its, other): (Vec<_>, Vec<_>) = left.into_iter().partition(|n| under(n, c));
        left = other;
        match its.len() {
            0 => {}
            1 => left.extend(its),
            n => many.push((c.to_string(), n)),
        }
    }
    all.extend(left.iter().map(|n| format!("{n} (not compared)")));
    all.extend(many.iter().map(|(n, count)| {
        let over = if *count > MOST.0 { "over " } else { "" };
        let count = thousands(*count.min(&MOST.0));
        format!("{n}/ (not compared: {over}{count} files)")
    }));
    all.sort();
    all
}

fn under(name: &str, folder: &str) -> bool {
    let rest = name.strip_prefix(folder);
    rest.is_some_and(|r| r.starts_with('/'))
}

/// Files with work that git ignores, and where nobody can say.
fn ignored_work(h: &Held, g: &Git, now: &AtHome) -> Result<Work> {
    let mut out = Vec::new();
    let files: Vec<_> = now.stays.iter().filter(|(_, e)| e.is_file()).collect();
    // One name in a line is all this can take.
    let files: Vec<_> = files
        .into_iter()
        .filter(|(n, _)| !n.contains(&b'\n'))
        .collect();
    if !files.is_empty() {
        let mut names = Vec::new();
        for (n, _) in &files {
            names.extend([&n[..], b"\n"].concat());
        }
        let ids = g.bytes(&["hash-object", "--stdin-paths"], &names)?;
        let ids = String::from_utf8_lossy(&ids).into_owned();
        let other = files
            .iter()
            .zip(ids.lines())
            .filter(|((_, e), id)| e.id != *id);
        out.extend(other.map(|((n, _), _)| show(n)));
    }
    let mut known = HashSet::new();
    let (mut mine, mut heaps) = (Vec::new(), HashSet::new());
    let mut look = Vec::new();
    for (was, n) in h.r.own.lines().filter_map(|l| l.split_once(' ')) {
        if was == MANY {
            heaps.insert(n);
            continue;
        }
        known.insert(n);
        look.push((was, n));
    }
    let found = std::sync::Mutex::new((Vec::new(), Vec::new()));
    spread::each(&look, &AtomicBool::new(false), |(was, n)| {
        let at = g.top.join(n);
        let is = there(&at).then(|| is_other(&at, was));
        let mut found = found.lock().unwrap_or_else(|p| p.into_inner());
        match is {
            Some(Some(true)) => found.0.push(n.to_string()),
            Some(None) => found.1.push(n.to_string()),
            _ => {}
        }
        Ok(())
    })?;
    let (other, mut unsure) = found.into_inner().unwrap_or_else(|p| p.into_inner());
    mine.extend(other);
    // What is new in a folder that came along.
    let mut room = looked().max(known.len()) + 1000;
    for c in h.r.files.lines().map(|c| c.trim_end_matches('/')) {
        if heaps.contains(c) {
            continue;
        }
        let Some(all) = walk(&g.top, &[c], room) else {
            heaps.insert(c);
            continue;
        };
        room -= all.len();
        let new = all.into_iter().filter(|n| !known.contains(&n[..]));
        mine.extend(new.filter(|n| !crate::files::is_login(&g.top.join(n))));
    }
    let count = |n: &str| walk(&g.top, &[n], MOST.0).map_or(MOST.0 + 1, |a| a.len());
    let mut many: Vec<_> = heaps.iter().map(|n| (n.to_string(), count(n))).collect();
    many.retain(|m| m.1 > 0);
    // Git may have got them meanwhile.
    let mut has: HashSet<Vec<u8>> = HashSet::new();
    let all: Vec<&String> = mine.iter().chain(&unsure).collect();
    let how = [
        "ls-tree",
        "-r",
        "-z",
        "--full-tree",
        "--name-only",
        &now.tree,
    ];
    // Many calls take longer than all names at once.
    if all.len() > 500 {
        has.extend(words(&g.bytes(&how, b"")?).map(<[u8]>::to_vec));
    } else {
        for some in all.chunks(100) {
            let of: Vec<&str> = some.iter().map(|n| &n[..]).collect();
            let its = g.bytes(&[&how[..], &["--"], &of].concat(), b"")?;
            has.extend(words(&its).map(<[u8]>::to_vec));
        }
    }
    out.extend(mine.into_iter().filter(|n| !has.contains(n.as_bytes())));
    unsure.retain(|n| !has.contains(n.as_bytes()));
    out.extend(went(g, now)?);
    let stays: HashSet<&[u8]> = now.stays.iter().map(|s| &s.0[..]).collect();
    let new = all_wanted(g)?.into_iter();
    out.extend(new.filter(|n| !known.contains(&n[..]) && !stays.contains(n.as_bytes())));
    // Such a folder is one line, and kept as a whole.
    let whole = |n: &str| many.iter().any(|m| under(n, &m.0));
    out.retain(|n| !whole(n));
    out.sort();
    out.dedup();
    unsure.retain(|n| !whole(n) && out.binary_search(n).is_err());
    unsure.sort();
    Ok(Work {
        names: out,
        unsure,
        many,
    })
}

/// Files that git ignores and that a deleted one seems to have become: they
/// have its name or its content. Not among packages.
fn went(g: &Git, now: &AtHome) -> Result<Vec<String>> {
    let gone = now.all.iter();
    let gone: Vec<_> = gone
        .filter(|(_, (was, is))| was.is_file() && !is.there())
        .collect();
    if gone.is_empty() {
        return Ok(Vec::new());
    }
    let last = |n: &str| n.rsplit('/').next().unwrap_or(n).to_string();
    let names: HashSet<String> = gone.iter().map(|(n, _)| last(&show(n))).collect();
    let ids: HashSet<&str> = gone.iter().map(|(_, (was, _))| &was.id[..]).collect();
    let ask: String = ids.iter().map(|i| format!("{i}\n")).collect();
    let sizes = g.feed(&["cat-file", "--batch-check=%(objectsize)"], &ask)?;
    let sizes: Vec<u64> = sizes.lines().flat_map(str::parse).collect();
    let packages = |n: &String| {
        let of = ["node_modules", "vendor", "bower_components", "Pods"];
        of.contains(&&*last(n.trim_end_matches('/'))) || g.top.join(n).join("CACHEDIR.TAG").exists()
    };
    let all = ignored(g)?.into_iter();
    let all = all.map(|n| String::from_utf8_lossy(&n).into_owned());
    let all: Vec<String> = all.filter(|n| !packages(n)).collect();
    let all: Vec<&str> = all.iter().map(|n| &n[..]).collect();
    let all: Vec<String> = walk(&g.top, &all, MOST.0)
        .unwrap_or_default()
        .into_iter()
        .filter(|n| !g.top.join(n).is_symlink())
        .filter(|n| !n.contains(['\n', '\r']) && !crate::files::is_login(&g.top.join(n)))
        .collect();
    let (mut out, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|n| names.contains(&last(n)));
    // With other line ends it is larger than git's.
    let like = |n: &String| {
        let size = fs::metadata(g.top.join(n)).map_or(0, |m| m.len());
        sizes.iter().any(|s| *s > 0 && (*s..=s * 2).contains(&size))
    };
    let rest: Vec<String> = rest.into_iter().filter(like).collect();
    if !rest.is_empty() {
        let ask: String = rest.iter().map(|n| format!("{n}\n")).collect();
        let is = g.feed(&["hash-object", "--stdin-paths"], &ask)?;
        let same = rest.iter().zip(is.lines()).filter(|(_, i)| ids.contains(i));
        out.extend(same.map(|(n, _)| n.clone()));
    }
    Ok(out)
}

fn whole(odd: &aside::Odd) -> Result<()> {
    if odd.unmerged.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = odd.unmerged.iter().map(|n| show(n)).collect();
    let mut names = names;
    names.dedup();
    Err(format!(
        "A merge is half done in the copy ({}). Let the chat finish it first.",
        crate::staying::few(&names)
    ))
}

/// Work that was brought is being taken back, see [`taken_back`].
pub(crate) struct Back {
    shelf: PathBuf,
    id: String,
    base: String,
    bases: String,
}

/// `tree` without what came from `a` to `b`.
fn without(h: &Held, g: &mut Git, tree: &str, a: &str, b: &str) -> Result<String> {
    let mut lines = Vec::new();
    for (n, (was, _)) in differ(g, a, b)? {
        lines.extend(was.line(&n));
    }
    let new = with_lines(g, tree, &lines)?;
    let c = note_commit(g, &new, &h.r.head, "What a copy begins with")?;
    h.keep(g, &c, &h.r.head)?;
    Ok(new)
}

/// The undo `key` is about to take back what a copy brought: the copy has that
/// work for itself again. `None` if no copy did.
pub(crate) fn taken_back(shelf: &Path, key: &str) -> Option<Back> {
    for id in names(&copies(shelf)) {
        let has = |r: &Record| {
            let mut all = r.bases.lines().chain(r.coming.lines().take(1));
            all.any(|l| l.split(' ').next() == Some(key))
        };
        if !Record::read(&copies(shelf).join(&id)).is_some_and(|r| has(&r)) {
            continue;
        }
        let mut h = Held::open(shelf, &id, Duration::from_secs(20)).ok()?;
        let old = Back {
            shelf: shelf.into(),
            base: h.r.base.clone(),
            bases: h.r.bases.clone(),
            id,
        };
        let all: Vec<(&str, &str)> = old
            .bases
            .lines()
            .filter_map(|l| l.split_once(' '))
            .collect();
        let at = all.iter().position(|l| l.0 == key)?;
        // What was brought later stays brought: only this one is taken out of
        // each start after it. If that can't be done it is on both sides,
        // which fits as long as the user doesn't change it.
        let (a, b) = (all[at].1, all.get(at + 1).map_or(&old.base[..], |l| l.1));
        let mut g = h.home(shelf);
        let known = BTreeMap::from([(b, a.to_string())]);
        let mut out = |tree: &str| -> String {
            if let Some(t) = known.get(tree) {
                return t.clone();
            }
            let g = g.as_mut().map_err(|e| e.clone());
            let t = g.and_then(|g| without(&h, g, tree, a, b));
            t.unwrap_or_else(|_| a.into())
        };
        let mut bases = String::new();
        for (n, (key, tree)) in all.iter().enumerate().filter(|(n, _)| *n != at) {
            let tree = if n < at { tree.to_string() } else { out(tree) };
            bases.push_str(&format!("{key} {tree}\n"));
        }
        let base = out(&old.base);
        (h.r.base, h.r.bases) = (base, bases);
        h.save().ok()?;
        return Some(old);
    }
    None
}

impl Back {
    /// It wasn't taken back after all.
    pub(crate) fn not(self) {
        if let Ok(mut h) = Held::open(&self.shelf, &self.id, Duration::from_secs(20)) {
            (h.r.base, h.r.bases) = (self.base, self.bases);
            let _ = h.save();
        }
    }
}

fn branch_of(g: &Git) -> Option<String> {
    let r = g.run(&["symbolic-ref", "-q", "--short", "HEAD"]);
    r.ok().filter(|b| !b.is_empty())
}

fn readable(g: &Git, r: &Record) -> String {
    match g.ok(&["cat-file", "-e", &format!("{}^{{tree}}", r.base)]) {
        true => r.base.clone(),
        false => format!("{}^{{tree}}", r.head),
    }
}

/// A copy, for a list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    pub id: String,
    pub chat: String,
    /// The project's folder.
    pub dir: String,
    pub path: String,
    pub branch: String,
    /// When it was made; when it was deleted, for one that can come back.
    pub made: i64,
    pub gone: Option<i64>,
    /// How much its files take, and whether anything is in it that isn't
    /// anywhere else.
    pub bytes: u64,
    pub stand: Stand,
}

/// All copies of the service `mine`, those that were deleted lately too.
/// `sizes` takes a while: every file is looked at.
pub fn list(shelf: &Path, mine: &str, sizes: bool) -> Vec<Found> {
    tidy(shelf, mine);
    let mut all = Vec::new();
    for id in names(&copies(shelf)) {
        let at = copies(shelf).join(&id);
        let Some(r) = Record::read(&at).filter(|r| r.mine == mine) else {
            continue;
        };
        let gone = matches!(r.far, Far::Gone | Far::Leaving);
        if !gone && r.far != Far::Ready {
            continue;
        }
        let f = Found {
            id,
            chat: r.chat.clone(),
            dir: r.dir.clone(),
            path: r.folder().to_string_lossy().into_owned(),
            branch: r.branch.clone(),
            made: r.made.parse().unwrap_or(0),
            gone: r.gone.parse().ok().filter(|_| gone),
            ..Found::default()
        };
        all.push((f, r.at));
    }
    let look = |(f, at): &mut (Found, String)| {
        f.bytes = spread::size(Path::new(at)).0;
        match Held::open(shelf, &f.id, Duration::from_secs(3)) {
            // Deleted while this waited for it.
            Ok(h) if h.r.far != Far::Ready => f.gone = h.r.gone.parse().ok(),
            Ok(h) => f.stand = stand_of(&h, shelf),
            // It is being deleted in this moment.
            Err(_) if !there(Path::new(at)) => at.clear(),
            Err(e) => f.stand.trouble = Some(e),
        }
    };
    if sizes {
        // Four at once: it is mostly waiting for the disk and for git.
        let next = Mutex::new(all.iter_mut().filter(|(f, _)| f.gone.is_none()));
        let take = || next.lock().ok()?.next();
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    while let Some(one) = take() {
                        look(one);
                    }
                });
            }
        });
    }
    let still = |(f, at): (Found, String)| (!at.is_empty()).then_some(f);
    let mut all: Vec<Found> = all.into_iter().filter_map(still).collect();
    all.sort_by_key(|f| (f.made, f.id.clone()));
    all
}

/// End what was cut off, for the copies of the service `mine` that nobody
/// holds, and let go of what was deleted long ago.
pub fn tidy(shelf: &Path, mine: &str) {
    tidy_within(shelf, mine, MOMENT);
}

fn tidy_within(shelf: &Path, mine: &str, within: Duration) {
    for id in names(&copies(shelf)) {
        let at = copies(shelf).join(&id);
        let Some(r) = Record::read(&at) else {
            let old = fs::metadata(&at).and_then(|m| m.modified()).is_ok_and(|t| {
                t.elapsed()
                    .is_ok_and(|t| t > Duration::from_secs(24 * 3600))
            });
            if old && id_ok(&id) {
                let _ = fs::remove_dir_all(&at);
            }
            // A stop that came too late.
            if old && id.starts_with("stop-") {
                let _ = fs::remove_file(&at);
            }
            continue;
        };
        if r.mine != mine {
            continue;
        }
        let moved = r.far == Far::Ready && !there(Path::new(&r.at)) && there(&r.aside());
        let old = r.far == Far::Gone
            && r.gone
                .parse()
                .is_ok_and(|t: u64| now().saturating_sub(t) > FORGET.as_secs());
        let half = matches!(r.far, Far::Making | Far::Dropping | Far::Leaving);
        if !moved && !old && !half {
            continue;
        }
        // Somebody is at it.
        let Ok(h) = Held::open(shelf, &id, within) else {
            continue;
        };
        match h.r.far {
            Far::Making => throw_away(h),
            Far::Dropping | Far::Leaving => drop(swept(h)),
            Far::Ready if moved => drop(fs::rename(h.r.aside(), &h.r.at)),
            Far::Gone if old => h.forget(),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- the way back

#[derive(Debug, Clone, PartialEq)]
pub enum Brought {
    /// So many files of the folder are as in the copy now. They can be taken
    /// back like an undo.
    Done(usize),
    /// The same, but these links can't be made here and stay in the copy.
    Part(usize, Vec<String>),
    /// The folder has all of it already.
    Nothing,
    /// These were changed in both places. The folder is as it was, and the
    /// work is on this branch.
    Conflict { files: Vec<String>, branch: String },
    /// Somebody saved a file in this very moment. Nothing was done.
    Changed,
}

/// Merge the trees `ours` and `theirs`, which both began as `base`, without
/// touching a file. `Err` names the files that don't fit together.
fn merge(
    g: &Git,
    tmp: &Path,
    base: &str,
    ours: &str,
    theirs: &str,
) -> Result<std::result::Result<String, Vec<String>>> {
    // `git merge-tree` can do this since 2.38 only.
    let index = Temp::new(tmp, "merge");
    let mut g = g.clone();
    g.index = Some(index.0.clone());
    let both = ["read-tree", "-i", "-m", "--aggressive", base, ours, theirs];
    g.run(&both)?;
    let left = g.bytes(&["ls-files", "-u", "-z"], b"")?;
    // Mode and content of a file: at the start, ours, theirs.
    type Side = Option<(String, String)>;
    let mut sides: BTreeMap<&[u8], [Side; 3]> = BTreeMap::new();
    for w in words(&left) {
        let odd = || "git said something unexpected".to_string();
        let tab = w.iter().position(|b| *b == b'\t').ok_or_else(odd)?;
        let info = String::from_utf8_lossy(&w[..tab]).into_owned();
        let [mode, id, n] = info.split(' ').collect::<Vec<_>>()[..] else {
            return Err(odd());
        };
        let n: usize = n.parse().map_err(|_| odd())?;
        let side = sides.entry(&w[tab + 1..]).or_default();
        *side.get_mut(n.wrapping_sub(1)).ok_or_else(odd)? = Some((mode.into(), id.into()));
    }
    let (mut bad, mut good) = (Vec::new(), Vec::new());
    // New on one side, where the other had a file or a folder in its way.
    let (mut alone, mut lines) = (Vec::new(), Vec::new());
    for (name, side) in &sides {
        if let [None, Some(one), None] | [None, None, Some(one)] = side {
            let (mode, id) = one.clone();
            lines.extend(Entry { mode, id }.line(name));
            alone.push(*name);
            continue;
        }
        let file = |s: &&(String, String)| s.0.starts_with("100");
        let all: Vec<_> = side.iter().flatten().filter(file).collect();
        let [was, one, two] = all[..] else {
            bad.push(show(name));
            continue;
        };
        let parts = [was, one, two].map(|_| Temp::new(tmp, "part"));
        for (p, (_, id)) in parts.iter().zip([was, one, two]) {
            fs::write(&p.0, g.bytes(&["cat-file", "blob", id], b"")?).map_err(text)?;
        }
        let paths = parts.each_ref().map(|p| p.0.to_string_lossy().into_owned());
        // Fails for lines that were changed twice, and for what is no text.
        let merged = g.bytes(
            &[
                "merge-file",
                "-q",
                "-p",
                "--",
                &paths[1],
                &paths[0],
                &paths[2],
            ],
            b"",
        );
        let Ok(merged) = merged else {
            bad.push(show(name));
            continue;
        };
        let id = g.bytes(&["hash-object", "-w", "--stdin"], &merged)?;
        let mode = if one.0 == was.0 { &two.0 } else { &one.0 };
        good.extend_from_slice(format!("{mode} {}\t", show(&id).trim()).as_bytes());
        good.extend_from_slice(name);
        good.push(0);
    }
    if !bad.is_empty() {
        return Ok(Err(bad));
    }
    g.bytes(&["update-index", "-z", "--index-info"], &good)?;
    if !alone.is_empty() {
        // It may be gone by now. If not, git would drop one without a word.
        let all = g.bytes(&["ls-files", "-s", "-z"], b"")?;
        let mut all: BTreeSet<&[u8]> = words(&all)
            .filter_map(|w| {
                let (info, name) = w.split_at(w.iter().position(|b| *b == b'\t')?);
                info.ends_with(b" 0").then_some(&name[1..])
            })
            .collect();
        all.extend(&alone);
        let clash = |n: &&&[u8]| {
            let mut above = (1..n.len()).filter(|i| n[*i] == b'/');
            let inside = [n, &b"/"[..]].concat();
            above.any(|i| all.contains(&n[..i]))
                || all
                    .range(&inside[..]..)
                    .next()
                    .is_some_and(|o| o.starts_with(&inside))
        };
        let bad: Vec<String> = alone.iter().filter(clash).map(|n| show(n)).collect();
        if !bad.is_empty() {
            return Ok(Err(bad));
        }
        g.bytes(&["update-index", "-z", "--index-info"], &lines)?;
    }
    // A file where the other has a folder.
    match g.run(&["write-tree"]) {
        Ok(t) => Ok(Ok(t)),
        Err(_) => Ok(Err(vec!["a file and a folder of the same name".into()])),
    }
}

/// New files of the copy that the folder has too, where git ignores them: so
/// nobody saw them there. Returns `base` and `ours` with them.
fn with_hidden(
    h: &Held,
    g: &mut Git,
    base: &str,
    ours: &str,
    theirs: &str,
) -> Result<(String, String)> {
    let root = mellifer_sys::spot::Root::open(&g.top).map_err(text)?;
    let mut found = Vec::new();
    for (n, (is, new)) in differ(g, ours, theirs)? {
        if is.there() || !new.is_file() || n.contains(&b'\n') || n.contains(&b'\r') {
            continue;
        }
        let at = g.path(&n);
        let spot = root.spot(&n, false).ok().flatten();
        if spot.is_some_and(|s| s.is_there().unwrap_or(false))
            && fs::symlink_metadata(&at).is_ok_and(|m| m.is_file())
            && !crate::files::is_login(&at)
        {
            found.push((n, new.mode));
        }
    }
    if found.is_empty() {
        return Ok((base.into(), ours.into()));
    }
    let ask: Vec<u8> = found
        .iter()
        .flat_map(|(n, _)| [&n[..], b"\n"].concat())
        .collect();
    let shelf = g.shelf.clone().ok_or("a snapshot needs a place")?;
    let ids = shelf.write(g, |g| {
        g.bytes(&["hash-object", "-w", "--stdin-paths"], &ask)
    })?;
    let ids = String::from_utf8_lossy(&ids).into_owned();
    let since = differ(g, base, theirs)?;
    let (mut here, mut first) = (Vec::new(), Vec::new());
    for ((n, mode), id) in found.into_iter().zip(ids.lines()) {
        let e = Entry {
            mode,
            id: id.into(),
        };
        here.extend(e.line(&n));
        // The copy began with the same: only the copy changed it.
        let own = h.r.own.lines().filter_map(|l| l.split_once(' '));
        let own = own.filter(|o| o.1.as_bytes() == n).map(|o| o.0).next();
        let same = |was: &str| is_other(&g.path(&n), was) == Some(false);
        if since.get(&n).is_some_and(|(was, _)| !was.there()) && own.is_some_and(same) {
            first.extend(e.line(&n));
        }
    }
    let base = match first.is_empty() {
        true => base.to_string(),
        false => with_lines(g, base, &first)?,
    };
    Ok((base, with_lines(g, ours, &here)?))
}

/// The links in `result` that can't be made in the folder, which is `ours`:
/// Windows lets only some users, and a link needs to know there whether it
/// leads to a folder.
fn no_links(g: &Git, result: &str, ours: &str) -> Result<Vec<Vec<u8>>> {
    if !cfg!(windows) {
        return Ok(Vec::new());
    }
    let mut new = differ(g, result, ours)?;
    new.retain(|_, (new, _)| new.mode == LINK);
    if new.is_empty() {
        return Ok(Vec::new());
    }
    // Without the setting a link that git knows is a file with its words.
    let real = g.run(&["config", "--type=bool", "--get", "core.symlinks"]);
    let words = real.as_deref() != Ok("true");
    new.retain(|_, (_, old)| !(words && old.mode == LINK));
    Ok(new.into_keys().collect())
}

/// `tree` with `names`, and what is in folders of these names, as in `other`.
fn as_in(g: &mut Git, tree: &str, other: &str, names: &[Vec<u8>]) -> Result<String> {
    let mut lines = Vec::new();
    for (n, (_, old)) in differ(g, tree, other)? {
        let is = |of: &Vec<u8>| {
            n.strip_prefix(&of[..])
                .is_some_and(|r| r.is_empty() || r[0] == b'/')
        };
        if names.iter().any(is) {
            lines.extend(old.line(&n));
        }
    }
    with_lines(g, tree, &lines)
}

/// Bring the work of copy `id` into the project's folder. `undo` is the store
/// of undos and the new one's name there. Its commits stay on its branch.
pub fn bring(shelf: &Path, id: &str, (store, key): (&Path, &str)) -> Result<Brought> {
    let mut h = Held::open(shelf, id, Duration::from_secs(20))?;
    ready(&h.r)?;
    let top = PathBuf::from(&h.r.top);
    undo::mend(&top, shelf);
    let mut copy = h.inside(shelf, Path::new(&h.r.at))?;
    let mut home = h.home(shelf)?;
    let (theirs, ours) = std::thread::scope(|s| {
        let theirs = s.spawn(|| snap::tree_and(&mut copy, ""));
        let ours = snap::tree(&mut home, "");
        let broke = |_| Err("looking for changes broke off".to_string());
        (theirs.join().unwrap_or_else(broke), ours)
    });
    let ((theirs, odd), ours) = (theirs?, ours?);
    whole(&odd)?;
    let base = readable(&copy, &h.r);
    let now = as_at_home(&h, &mut copy, &base, &theirs)?;
    // Where they went nobody else has them, and from now on nothing would
    // say so.
    let went = went(&copy, &now)?;
    let mut theirs = now.tree;
    for a in &copy.also {
        if !home.also.contains(a) {
            home.also.push(a.clone());
        }
    }
    let seen = ours;
    let (first, ours) = with_hidden(&h, &mut home, &base, &seen, &theirs)?;
    let shelved = home.shelf.clone().ok_or("a snapshot needs a place")?;
    let also = home.also.clone();
    let merged = shelved.write(&mut home, |g| {
        // `write` hides what else there is, so that what is made is whole.
        // Here it is read again at once.
        g.also = also.clone();
        merge(g, &h.at, &first, &ours, &theirs)
    })?;
    let mut result = match merged {
        Ok(t) => t,
        Err(files) => {
            let branch = put_aside(&h, &mut copy, &theirs)?;
            return Ok(Brought::Conflict { files, branch });
        }
    };
    let links = no_links(&home, &result, &ours)?;
    if !links.is_empty() {
        result = as_in(&mut home, &result, &ours, &links)?;
        theirs = as_in(&mut copy, &theirs, &base, &links)?;
    }
    let done = differ(&home, &result, &ours)?;
    let count = done.len();
    if count > 0 {
        // First: whatever goes wrong once the folder is changed, the next one
        // who looks notes it.
        note_coming(&mut h, &mut copy, key, &theirs, &went)?;
        step("bringing")?;
        let edits = done.keys().map(|n| Edit {
            path: String::from_utf8_lossy(n).into_owned(),
            ..Edit::default()
        });
        // Where only the copy changed a file, it comes with the line ends it
        // has there; git would make them all alike.
        let both = differ(&home, &result, &theirs)?;
        let fit = |name: &[u8], old: &[u8], new: Vec<u8>| {
            let at = copy.path(name);
            let its = match fs::symlink_metadata(&at) {
                Ok(m) if m.is_file() => fs::read(&at).unwrap_or_default(),
                _ => return new,
            };
            if both.contains_key(name) {
                undo::ends_of(&new, old, &its)
            } else if undo::plain(&its) == undo::plain(&new) {
                its
            } else {
                new
            }
        };
        let wish = undo::Wish {
            old: result,
            new: ours,
            edits: edits.collect(),
            fit: false,
        };
        if undo::replace(&top, store, key, &wish, &home.also, &fit, Some(&seen))?
            == Outcome::Changed
        {
            return Ok(Brought::Changed);
        }
        step("brought")?;
        h.r.brought();
        // If that fails, the next one who looks does it.
        let _ = h.save();
    } else {
        note_coming(&mut h, &mut copy, key, &theirs, &went)?;
        let bases = h.r.bases.clone();
        h.r.brought();
        h.r.bases = bases;
        h.save()?;
    }
    let mut links: Vec<String> = links.iter().map(|n| show(n)).collect();
    links.sort();
    Ok(match count {
        n if !links.is_empty() => Brought::Part(n, links),
        0 => Brought::Nothing,
        n => Brought::Done(n),
    })
}

/// Where the next way back begins once this one, `key`, is through.
fn note_coming(
    h: &mut Held,
    copy: &mut Git,
    key: &str,
    theirs: &str,
    went: &[String],
) -> Result<()> {
    let tip = copy.id("HEAD^{commit}").unwrap_or_else(|| h.r.head.clone());
    let c = note_commit(copy, theirs, &tip, "What was brought back")?;
    h.keep(copy, &c, &tip)?;
    let went: String = went.iter().map(|n| format!("{WENT} {n}\n")).collect();
    h.r.coming = format!("{key}\n{theirs}\n{went}");
    h.save()
}

/// So many times back can be taken back.
const BASES: usize = 50;

fn ready(r: &Record) -> Result<()> {
    match r.far {
        Far::Ready => Ok(()),
        Far::Making => Err("this copy isn't ready yet".into()),
        _ => Err("this copy was deleted".into()),
    }
}

/// The user's own name on a commit that stays in their repository.
fn own_commit(g: &Git, tree: &str, parent: &str, message: &str) -> Result<String> {
    let mut c = g.cmd(&["commit-tree", tree, "-p", parent, "-m", message]);
    for (key, var) in [("user.name", "NAME"), ("user.email", "EMAIL")] {
        if let Ok(v) = g.run(&["config", "--get", key])
            && !v.is_empty()
        {
            c.env(format!("GIT_AUTHOR_{var}"), &v);
            c.env(format!("GIT_COMMITTER_{var}"), &v);
        }
    }
    let out = c.output().map_err(|e| format!("could not run git: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("git commit-tree: {why}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().into())
}

/// Commit `tree` in the copy, into the user's repository. `None`: it is what
/// the last commit has.
fn commit_all(h: &Held, g: &mut Git, tree: &str, message: &str) -> Result<Option<String>> {
    let tip = g.id("HEAD^{commit}").ok_or("the copy has no commit")?;
    if g.id("HEAD^{tree}").as_deref() == Some(tree) {
        return Ok(None);
    }
    let shelf = g.shelf.clone().ok_or("a snapshot needs a place")?;
    let c = shelf.write(g, |g| own_commit(g, tree, &tip, message))?;
    moves::give_from(g, &c, &h.at)?;
    Ok(Some(c))
}

/// A new branch with the copy as it is.
fn put_aside(h: &Held, g: &mut Git, tree: &str) -> Result<String> {
    let c = commit_all(h, g, tree, "Work from a chat's copy")?;
    let c = match c.or_else(|| g.id("HEAD^{commit}")) {
        Some(c) => c,
        None => return Err("the copy has no commit".into()),
    };
    let start = format!("{}-work", h.r.branch);
    for n in 1..1000 {
        let name = match n {
            1 => start.clone(),
            n => format!("{start}-{n}"),
        };
        let r = format!("refs/heads/{name}");
        match g.id(&r) {
            // Tried before.
            Some(i) if g.id(&format!("{i}^{{tree}}")).as_deref() == Some(tree) => return Ok(name),
            Some(_) => {}
            None => {
                g.run(&["update-ref", &r, &c, &"0".repeat(c.len())])?;
                return Ok(name);
            }
        }
    }
    Err("there are too many branches with work from this copy".into())
}

// ----------------------------------------------------------------- the end

/// Move the copy's folder aside and see that it is still what `tree` and `tip`
/// say. From then on nobody finds it, and it can go. False: it was changed
/// meanwhile, and is back.
fn move_away(h: &Held, shelf: &Path, tree: &str, tip: &str) -> Result<bool> {
    let (at, aside) = (Path::new(&h.r.at), h.r.aside());
    let until = Instant::now() + Duration::from_secs(if cfg!(windows) { 5 } else { 0 });
    while let Err(e) = fs::rename(at, &aside) {
        if Instant::now() > until {
            return Err(format!(
                "Something still has the copy open: a terminal, an editor or a server that was \
                 started there. Close it and try again. ({e})"
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    step("aside")?;
    let same = || {
        let mut g = h.inside(shelf, &aside)?;
        Ok::<_, String>(
            snap::tree(&mut g, "")? == tree && g.id("HEAD^{commit}").as_deref() == Some(tip),
        )
    };
    let r = same();
    if !matches!(r, Ok(true)) {
        fs::rename(&aside, at).map_err(|e| {
            format!(
                "the copy is in {} now and can't be moved back: {e}",
                aside.display()
            )
        })?;
    }
    r
}

const BUSY: &str = "Files in the copy keep changing. Stop what runs there and try again.";

/// Delete the folder, which is aside, and what git knew of it. All of it is
/// safe by now. Windows takes seconds for thousands of files, and nobody
/// needs to wait for that.
fn sweep(h: Held) -> Result<()> {
    if cfg!(windows) && !cfg!(test) {
        std::thread::spawn(move || swept(h));
        return Ok(());
    }
    swept(h)
}

fn swept(mut h: Held) -> Result<()> {
    let aside = h.r.aside();
    let leaving = h.r.far == Far::Leaving;
    let tip = if leaving && h.r.kept.is_empty() {
        h.r.tip.clone()
    } else {
        String::new()
    };
    // First, so that its branch can be used in the project's folder.
    drop_git(&h.r, &tip);
    if let Err(e) = remove(&aside) {
        // `tidy` tries again.
        eprintln!("mellifer: {} is still there: {e}", aside.display());
        return Ok(());
    }
    step("deleted")?;
    if !leaving {
        h.forget();
        return Ok(());
    }
    h.r.far = Far::Gone;
    h.save()
}

fn no_inside(odd: &aside::Odd) -> Result<()> {
    let all: Vec<String> = odd.new.iter().map(|n| show(n)).collect();
    match all.is_empty() {
        true => Ok(()),
        false => Err(format!(
            "There are repositories in the copy that git can't keep: {}. Move them somewhere \
             else first.",
            crate::staying::few(&all)
        )),
    }
}

/// Commit everything in the copy on its branch and delete the folder. Returns
/// the branch, and the files with work that can't be on it because git ignores
/// them: they can come back with [`restore`].
pub fn keep_branch(shelf: &Path, id: &str, message: &str) -> Result<(String, Vec<String>)> {
    let mut h = Held::open(shelf, id, Duration::from_secs(20))?;
    ready(&h.r)?;
    for _ in 0..3 {
        let mut g = h.inside(shelf, Path::new(&h.r.at))?;
        let (tree, odd) = snap::tree_and(&mut g, "")?;
        no_inside(&odd)?;
        whole(&odd)?;
        let base = readable(&g, &h.r);
        let now = as_at_home(&h, &mut g, &base, &tree)?;
        let ignored = said(ignored_work(&h, &g, &now)?, &h.r.files);
        // A link that leads into the copy would lead nowhere.
        let mut lines = Vec::new();
        for (name, here, home) in h.r.swaps() {
            if here.mode == LINK && now.all.get(name).is_none_or(|(_, e)| *e == home) {
                lines.extend(home.line(name));
            }
        }
        for (name, home) in &now.links {
            lines.extend(home.line(name));
        }
        let whole = match lines.is_empty() {
            true => tree.clone(),
            false => with_lines(&mut g, &tree, &lines)?,
        };
        let old = g.id("HEAD^{commit}").ok_or("the copy has no commit")?;
        let new = commit_all(&h, &mut g, &whole, message)?;
        let tip = new.clone().unwrap_or(old.clone());
        let branch = match branch_of(&g) {
            Some(b) => {
                if new.is_some() {
                    g.run(&["update-ref", &format!("refs/heads/{b}"), &tip, &old])?;
                    // If the copy stays after all, git must not take the
                    // commit for undone.
                    g.run(&["read-tree", &tip])?;
                }
                b
            }
            // An agent left the branch: the work gets one again.
            None => {
                let b = put_aside(&h, &mut g, &whole)?;
                g.run(&["symbolic-ref", "HEAD", &format!("refs/heads/{b}")])?;
                b
            }
        };
        let tip = g.id("HEAD^{commit}").unwrap_or(tip);
        let (work, own) = match ignored.is_empty() {
            true => Default::default(),
            false => {
                h.hold()?;
                let s = save_work(&h, shelf, false)?;
                (s.work, s.own)
            }
        };
        if !move_away(&h, shelf, &tree, &tip)? {
            continue;
        }
        h.r.far = Far::Dropping;
        if !work.is_empty() {
            h.r.gone = now_secs();
            (h.r.tip, h.r.work, h.r.kept) = (tip, work, "y".into());
            h.r.own = own;
            h.r.far = Far::Leaving;
        }
        h.save()?;
        step("dropping")?;
        sweep(h)?;
        return Ok((branch, ignored));
    }
    Err(BUSY.into())
}

/// Delete the copy and its branch. Its work is kept for 30 days. `anyway`:
/// also what can't be kept goes, see [`Stand::inside`] and [`Stand::trouble`].
/// True if it can come back.
pub fn delete(shelf: &Path, id: &str, anyway: bool) -> Result<bool> {
    let mut h = Held::open(shelf, id, Duration::from_secs(20))?;
    ready(&h.r)?;
    if !there(Path::new(&h.r.at)) {
        // Somebody deleted the folder by hand. The commits are on the branch.
        drop_git(&h.r, "");
        h.forget();
        return Ok(false);
    }
    for _ in 0..3 {
        let saved = save_work(&h, shelf, anyway).and_then(|s| {
            h.hold()?;
            Ok(s)
        });
        let s = match saved {
            Ok(s) => s,
            Err(_) if anyway => {
                let aside = h.r.aside();
                fs::rename(&h.r.at, &aside).map_err(|e| {
                    format!("Something still has the copy open. Close it and try again. ({e})")
                })?;
                h.r.far = Far::Dropping;
                h.save()?;
                sweep(h)?;
                return Ok(false);
            }
            Err(e) => return Err(e),
        };
        step("saved")?;
        if !move_away(&h, shelf, &s.tree, &s.tip)? {
            continue;
        }
        h.r.gone = now_secs();
        (h.r.tip, h.r.work, h.r.kept) = (s.tip, s.work, String::new());
        h.r.own = s.own;
        h.r.far = Far::Leaving;
        h.save()?;
        step("leaving")?;
        sweep(h)?;
        return Ok(true);
    }
    Err(BUSY.into())
}

/// Forget the copy and leave its folder where it is: for a project that isn't
/// there any more, when git can't keep anything. Returns the folder.
pub fn let_be(shelf: &Path, id: &str) -> Result<String> {
    let h = Held::open(shelf, id, Duration::from_secs(20))?;
    ready(&h.r)?;
    if !there(Path::new(&h.r.at)) {
        return Err("the folder of this copy isn't there any more".into());
    }
    let at = h.r.folder().to_string_lossy().into_owned();
    h.forget();
    Ok(at)
}

struct Saved {
    tree: String,
    tip: String,
    work: String,
    /// For [`Record::own`].
    own: String,
}

/// The copy as it is, in `objects`: its tree, its last commit, and a commit on
/// that with the tree.
fn save_work(h: &Held, shelf: &Path, anyway: bool) -> Result<Saved> {
    let mut g = h.inside(shelf, Path::new(&h.r.at))?;
    let (tree, odd) = snap::tree_and(&mut g, "")?;
    if !anyway {
        no_inside(&odd)?;
    }
    let tip = g.id("HEAD^{commit}").ok_or("the copy has no commit")?;
    let base = readable(&g, &h.r);
    let now = as_at_home(h, &mut g, &base, &tree)?;
    let work = note_commit(&mut g, &now.tree, &tip, "A copy that was deleted")?;
    h.keep(&g, &work, &h.r.head)?;
    let own = save_files(h, &mut g, &now, &tip)?;
    Ok(Saved {
        tree,
        tip,
        work,
        own,
    })
}

/// Copy what git doesn't have, or wouldn't write as it is: files that it
/// ignores, and those with other line ends than it would give them. Returns
/// what there is to note of the ignored ones.
fn save_files(h: &Held, g: &mut Git, now: &AtHome, tip: &str) -> Result<String> {
    let to = h.files();
    let _ = fs::remove_dir_all(&to);
    let mut w = ignored_work(h, g, now)?;
    let mut own = String::new();
    for l in h.r.own.lines() {
        let Some((was, n)) = l.split_once(' ') else {
            continue;
        };
        let gone = was != MANY && !there(&g.top.join(n));
        let l = if gone {
            format!("{GONE} {n}")
        } else {
            l.into()
        };
        own.push_str(&format!("{l}\n"));
    }
    for l in w.many.iter().map(|m| format!("{MANY} {}", m.0)) {
        if !own.lines().any(|o| o == l) {
            own.push_str(&format!("{l}\n"));
        }
    }
    // Nobody knows what is work in these: all of it.
    let mut names = std::mem::take(&mut w.names);
    names.append(&mut w.unsure);
    let many: Vec<&str> = w.many.iter().map(|m| &m.0[..]).collect();
    let many = walk(&g.top, &many, usize::MAX).unwrap_or_default();
    names.extend(
        many.into_iter()
            .filter(|n| !crate::files::is_login(&g.top.join(n))),
    );
    let mut lines = Vec::new();
    let mut other = Vec::new();
    for (n, (_, new)) in differ(g, &format!("{tip}^{{tree}}"), &now.tree)? {
        if new.is_file() && !crate::files::is_login(&g.path(&n)) {
            lines.extend(new.line(&n));
            other.push(n);
        }
    }
    if !other.is_empty() {
        let out = Temp::new(&h.at, "ends");
        let made = undo::export(g, &lines, &out.0);
        for n in &other {
            let (is, new) = (fs::read(g.path(n)), fs::read(out.0.join(as_path(n))));
            if let (Ok(is), Ok(new)) = (is, new)
                && is != new
                && undo::plain(&is) == undo::plain(&new)
            {
                names.push(show(n));
            }
        }
        let _ = fs::remove_dir_all(&out.0);
        made?;
    }
    if names.is_empty() {
        return Ok(own);
    }
    private(&to)?;
    let names: Vec<PathBuf> = names.into_iter().map(PathBuf::from).collect();
    spread::files(&g.top, &to, &names, &AtomicBool::new(false))?;
    Ok(own)
}

/// What git ignores in a copy that is made again: as it came along just now,
/// and files with work, `kept`, as they were at the first start. What was
/// deleted there goes again.
fn own_again(at: &Path, old: &Record, kept: &[String]) -> String {
    let kept: HashSet<&str> = kept.iter().map(|n| &n[..]).collect();
    let name = |l: &str| l.split_once(' ').map_or("", |l| l.1).to_string();
    let (many, was): (Vec<&str>, Vec<&str>) = old.own.lines().partition(|l| l.starts_with(MANY));
    let (gone, was): (Vec<&str>, Vec<&str>) = was
        .into_iter()
        .partition(|l| l.split(' ').next() == Some(GONE));
    for n in gone.iter().map(|l| at.join(name(l))) {
        // With the folders that are empty then.
        if fs::remove_file(&n).is_ok() {
            let above = n.ancestors().skip(1).take_while(|d| *d != at);
            let _ = above.map(fs::remove_dir).take_while(|r| r.is_ok()).count();
        }
    }
    let new = noted(at, &old.files, was.iter().map(|l| name(l)).collect());
    let its = |l: &&str| kept.contains(&*name(l));
    let mut all: Vec<&str> = new.lines().filter(|l| !its(l)).collect();
    all.extend(was.into_iter().filter(its));
    // Which files of these are other, nobody could say.
    all.extend(many);
    all.extend(gone.into_iter().filter(|l| !its(l)));
    all.iter().map(|l| format!("{l}\n")).collect()
}

/// Make a deleted copy again, as it was.
pub fn restore(shelf: &Path, id: &str) -> Result<Made> {
    // Its old folder may be on its way out still.
    let mut h = Held::open(shelf, id, Duration::from_secs(120))?;
    if h.r.far != Far::Gone {
        return Err("this copy is still there".into());
    }
    if !is_id(&h.r.work) || !is_id(&h.r.tip) {
        return Err("nothing was kept of this copy".into());
    }
    let mut g = h.home(shelf)?;
    // A test may put it on another disk; a name that is taken gets a number.
    let old = h.r.clone();
    moves::give_from(&g, &old.tip, &h.at)?;
    let at = Path::new(&old.at);
    let root = at.parent().ok_or("this copy had no folder")?;
    let name = at
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    // While it is made, a crash must not cost the work: the record stays as it
    // is until all is there.
    let half = Record {
        far: Far::Making,
        head: old.tip.clone(),
        admin: String::new(),
        at: String::new(),
        ..old.clone()
    };
    let mut new = Held::new(shelf, half)?;
    let made = (|| {
        let at = found(&mut new, &g, root, &name)?;
        g.index = None;
        let mut inside = g.clone();
        inside.top.clone_from(&at);
        inside.set_dirs(PathBuf::from(&new.r.admin), PathBuf::from(&old.common));
        inside.run(&["read-tree", "--reset", "-u", &old.work])?;
        inside.run(&["read-tree", &old.tip])?;
        let go = AtomicBool::new(false);
        // What the project has now, and on that what was other in the copy.
        // A folder that was kept whole comes from there alone.
        let whole = |f: &&str| {
            let l = format!("{MANY} {}", f.trim_end_matches('/'));
            old.own.lines().any(|o| o == l)
        };
        let files = old.files.lines().filter(|f| !whole(f));
        let files: Vec<String> = files.map(String::from).collect();
        let notes = extras(&g, &at, &files, false, &go)?;
        let kept = crate::shelf::names(&h.files());
        let kept: Vec<&str> = kept.iter().map(|n| &n[..]).collect();
        let kept = walk(&h.files(), &kept, usize::MAX).unwrap_or_default();
        let own = own_again(&at, &old, &kept);
        let kept: Vec<PathBuf> = kept.into_iter().map(PathBuf::from).collect();
        for n in &kept {
            // One that is a link by now isn't written through.
            let _ = fs::remove_file(at.join(n));
        }
        spread::files(&h.files(), &at, &kept, &go)?;
        // Links lead home there. Those of the chat are its work; the others
        // only are other because this is a copy.
        let work = differ(&g, &readable(&g, &old), &old.work)?;
        let swaps = old.swaps().map(|s| s.0.to_vec());
        let swaps: HashSet<Vec<u8>> = swaps.filter(|n| !work.contains_key(n)).collect();
        let made = work.iter().filter(|(_, (_, e))| e.mode == LINK);
        let made = made.map(|(n, _)| as_path(n)).collect();
        spread::own_links(Path::new(&old.top), &at, made, true);
        let links = swaps.iter().map(|n| as_path(n)).collect();
        let other = spread::Odd {
            moved: spread::own_links(Path::new(&old.top), &at, links, false),
            out: Vec::new(),
        };
        let swaps = settle(&mut inside, &format!("{}^{{tree}}", old.work), &other)?;
        let _ = inside.run(&["update-index", "-q", "--refresh"]);
        Ok::<_, String>((notes, swaps, own))
    })();
    let (notes, swaps, own) = match made {
        Ok(n) => n,
        Err(e) => {
            throw_away(new);
            return Err(e);
        }
    };
    h.r = Record {
        far: Far::Ready,
        at: new.r.at.clone(),
        admin: new.r.admin.clone(),
        branch: new.r.branch.clone(),
        note: notes.join("; "),
        gone: String::new(),
        tip: String::new(),
        work: String::new(),
        kept: String::new(),
        swaps,
        own,
        ..old
    };
    h.save()?;
    new.r.held.clear();
    new.forget();
    Ok(h.r.made(&h.id))
}

// ------------------------------------------------------------------- on a box

fn pack(all: &[&str]) -> String {
    all.iter().map(|w| w.replace('\0', "") + "\0").collect()
}

fn unpack(t: &str) -> std::str::SplitTerminator<'_, char> {
    t.split_terminator('\0')
}

impl Ask {
    /// For the other end; the folder goes with it.
    pub fn text(&self, dir: &str) -> String {
        let ports: Vec<_> = self.ports.iter().map(u16::to_string).collect();
        let changes = if self.changes { "y" } else { "n" };
        let first = [
            dir,
            &self.name,
            &self.mine,
            &self.chat,
            changes,
            &self.setup,
            &ports.join(" "),
        ];
        let files: Vec<&str> = self.files.iter().map(String::as_str).collect();
        pack(&first) + &pack(&files)
    }

    fn parse(t: &str) -> Option<(String, Ask)> {
        let mut w = unpack(t).map(String::from);
        let dir = w.next()?;
        let ask = Ask {
            name: w.next()?,
            mine: w.next()?,
            chat: w.next()?,
            changes: w.next()? == "y",
            setup: w.next()?,
            ports: w.next()?.split(' ').flat_map(str::parse).collect(),
            files: w.collect(),
        };
        Some((dir, ask))
    }
}

impl Made {
    fn text(&self) -> String {
        let note = self.note.as_deref().unwrap_or_default();
        let port = self.port.map(|p| p.to_string()).unwrap_or_default();
        pack(&[&self.id, &self.path, &self.branch, note, &port])
    }

    pub fn parse(t: &str) -> Option<Made> {
        let mut w = unpack(t).map(String::from);
        Some(Made {
            id: w.next().filter(|i| id_ok(i))?,
            path: w.next().filter(|p| p.starts_with('/'))?,
            branch: w.next()?,
            note: w.next().filter(|n| !n.is_empty()),
            port: w.next().and_then(|p| p.parse().ok()),
        })
    }
}

impl Stand {
    fn words(&self) -> Vec<String> {
        vec![
            self.branch.clone(),
            self.changed.to_string(),
            self.commits.to_string(),
            self.inside.join("\n"),
            self.trouble.clone().unwrap_or_default(),
            self.ignored.join("\n"),
        ]
    }

    fn read(w: &mut impl Iterator<Item = String>) -> Option<Stand> {
        Some(Stand {
            branch: w.next()?,
            changed: w.next()?.parse().ok()?,
            commits: w.next()?.parse().ok()?,
            inside: w.next()?.lines().map(String::from).collect(),
            trouble: w.next().filter(|t| !t.is_empty()),
            ignored: w.next()?.lines().map(String::from).collect(),
        })
    }

    pub fn parse(t: &str) -> Option<Stand> {
        Stand::read(&mut unpack(t).map(String::from))
    }
}

impl Found {
    fn words(&self) -> Vec<String> {
        let mut w = vec![
            self.id.clone(),
            self.chat.clone(),
            self.dir.clone(),
            self.path.clone(),
            self.branch.clone(),
            self.made.to_string(),
            self.gone.map(|g| g.to_string()).unwrap_or_default(),
            self.bytes.to_string(),
        ];
        w.extend(self.stand.words());
        w
    }

    pub fn parse_all(t: &str) -> Vec<Found> {
        let mut w = unpack(t).map(String::from);
        let mut all = Vec::new();
        while let Some(id) = w.next() {
            let one = || {
                Some(Found {
                    id,
                    chat: w.next()?,
                    dir: w.next()?,
                    path: w.next()?,
                    branch: w.next()?,
                    made: w.next()?.parse().ok()?,
                    gone: w.next()?.parse().ok(),
                    bytes: w.next()?.parse().ok()?,
                    stand: Stand::read(&mut w)?,
                })
            };
            let Some(f) = one() else { break };
            all.push(f);
        }
        all
    }
}

impl Brought {
    fn text(&self) -> String {
        match self {
            Brought::Done(n) => pack(&["done", &n.to_string()]),
            Brought::Part(n, links) => {
                let links: Vec<&str> = links.iter().map(String::as_str).collect();
                pack(&["part", &n.to_string()]) + &pack(&links)
            }
            Brought::Nothing => pack(&["nothing"]),
            Brought::Changed => pack(&["changed"]),
            Brought::Conflict { files, branch } => {
                let files: Vec<&str> = files.iter().map(String::as_str).collect();
                pack(&["conflict", branch]) + &pack(&files)
            }
        }
    }

    pub fn parse(t: &str) -> Option<Brought> {
        let mut w = unpack(t);
        Some(match w.next()? {
            "done" => Brought::Done(w.next()?.parse().ok()?),
            "part" => Brought::Part(w.next()?.parse().ok()?, w.map(String::from).collect()),
            "nothing" => Brought::Nothing,
            "changed" => Brought::Changed,
            "conflict" => Brought::Conflict {
                branch: w.next()?.into(),
                files: w.map(String::from).collect(),
            },
            _ => return None,
        })
    }
}

/// `mellifer-box review copy …`. `asked` is what came on stdin.
pub(crate) fn serve(args: &[&str], asked: impl FnOnce() -> Result<String>) -> Result<String> {
    let shelf = crate::review::shelf();
    let store = expand("~/.mellifer/undo");
    match args {
        ["make"] => {
            let (dir, ask) = Ask::parse(&asked()?).ok_or("the question makes no sense")?;
            private(&copies(&shelf))?;
            let at = stop_at(&shelf, &ask.mine, &ask.chat);
            let _ = fs::remove_file(&at);
            let (stop, done) = (AtomicBool::new(false), AtomicBool::new(false));
            let made = std::thread::scope(|s| {
                s.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        if fs::remove_file(&at).is_ok() {
                            stop.store(true, Ordering::Relaxed);
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                });
                let made = make(&expand(&dir), &shelf, &ask, &stop);
                done.store(true, Ordering::Relaxed);
                made
            });
            Ok(made?.text())
        }
        ["stop", mine, chat] => {
            private(&copies(&shelf))?;
            File::create(stop_at(&shelf, mine, chat)).map_err(text)?;
            Ok(String::new())
        }
        ["wanted", dir] => {
            let all = wanted(&expand(dir))?;
            Ok(pack(&all.iter().map(String::as_str).collect::<Vec<_>>()))
        }
        ["stand", id] => {
            let w = stand(&shelf, id)?.words();
            Ok(pack(&w.iter().map(String::as_str).collect::<Vec<_>>()))
        }
        ["list", mine, sizes] => {
            let all = list(&shelf, mine, *sizes == "y").into_iter();
            let w: Vec<String> = all.flat_map(|f| f.words()).collect();
            Ok(pack(&w.iter().map(String::as_str).collect::<Vec<_>>()))
        }
        ["bring", id, key] => Ok(bring(&shelf, id, (&store, key))?.text()),
        ["keep", id] => {
            let (branch, ignored) = keep_branch(&shelf, id, &asked()?)?;
            Ok(pack(&[&branch, &ignored.join("\n")]))
        }
        ["leave", id] => let_be(&shelf, id),
        ["delete", id, anyway] => Ok(delete(&shelf, id, *anyway == "y")?.to_string()),
        ["restore", id] => Ok(restore(&shelf, id)?.text()),
        _ => Err("unknown copy command".into()),
    }
}

/// Somebody wants the copy that is being made there for a chat to stop.
fn stop_at(shelf: &Path, mine: &str, chat: &str) -> PathBuf {
    let name = version(format!("{mine} {chat}").as_bytes());
    copies(shelf).join(format!("stop-{name}"))
}

/// What [`keep_branch`] says on a box.
pub fn read_kept(t: &str) -> Option<(String, Vec<String>)> {
    let mut w = unpack(t);
    let branch = w.next()?.into();
    Some((branch, w.next()?.lines().map(String::from).collect()))
}

/// Files of [`wanted`] on a box.
pub fn read_wanted(t: &str) -> Vec<String> {
    unpack(t).map(String::from).collect()
}

#[cfg(test)]
mod tests;
