//! The files in which claude and codex keep their chats: where they are, whose
//! folder each is about, and reading them. Nothing here writes, follows a
//! link, or opens any other file of the agents.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use mellifer_core::SessionKind;
use mellifer_core::history::{About, Count, Event, Reader};
use mellifer_protocol::start::{FoundProject, Looked};

/// Longer lines are passed over.
const MAX_LINE: usize = 32 << 20;
/// Of a file's beginning, to see what it is about.
const HEAD_BYTES: u64 = 1 << 20;
const HEAD_LINES: usize = 60;
/// More files than anybody has.
const MAX_FILES: usize = 300_000;
/// Folders with git that are offered without having any chats.
const MAX_EMPTY: usize = 60;
/// Nobody waits longer than this for a list.
const LOOK_FOR: Duration = Duration::from_secs(40);

/// Where the agents keep their chats. Those of a box would be another one.
#[derive(Debug, Clone, Default)]
pub struct Places {
    /// `~/.claude/projects`
    pub claude: PathBuf,
    /// `~/.codex/sessions`
    pub codex: PathBuf,
    /// Where folders with git are looked for.
    pub home: Option<PathBuf>,
    /// What is under it is Mellifer's own.
    pub ours: PathBuf,
}

impl Places {
    /// As the agents themselves find them. `MELLIFER_HISTORY` names a folder
    /// with `claude`, `codex` and `home` in it instead, for trying things out.
    pub fn from_env(ours: &Path) -> Self {
        let ours = ours.to_path_buf();
        if let Some(all) = std::env::var_os("MELLIFER_HISTORY").map(PathBuf::from) {
            return Self {
                claude: all.join("claude/projects"),
                codex: all.join("codex/sessions"),
                home: Some(all.join("home")),
                ours,
            };
        }
        let home = mellifer_sys::user_home();
        let own = |var: &str, usual: &str| {
            let set = std::env::var_os(var).filter(|v| !v.is_empty());
            set.map(PathBuf::from)
                .or_else(|| Some(home.as_ref()?.join(usual)))
                .unwrap_or_default()
        };
        Self {
            claude: own("CLAUDE_CONFIG_DIR", ".claude").join("projects"),
            codex: own("CODEX_HOME", ".codex").join("sessions"),
            home,
            ours,
        }
    }
}

/// One chat's file.
#[derive(Debug, Clone, PartialEq)]
pub struct Chat {
    pub kind: SessionKind,
    /// The agent's name for the chat.
    pub id: String,
    pub file: PathBuf,
    pub size: i64,
    /// Seconds.
    pub changed: i64,
    pub cwd: PathBuf,
    pub not_theirs: bool,
}

pub(crate) fn size_and_time(m: &std::fs::Metadata) -> (i64, i64) {
    let at = m.modified().ok();
    let at = at.and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    (m.len() as i64, at.map_or(0, |d| d.as_secs() as i64))
}

/// What is in `dir`, without what only links to somewhere else.
fn inside(dir: &Path) -> Vec<(PathBuf, std::fs::Metadata)> {
    let Ok(all) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    all.flatten()
        .filter_map(|e| Some((e.path(), e.path().symlink_metadata().ok()?)))
        .filter(|(_, m)| !m.file_type().is_symlink())
        .take(MAX_FILES)
        .collect()
}

fn name(p: &Path) -> &str {
    p.file_name().and_then(|n| n.to_str()).unwrap_or_default()
}

/// Every chat's file, the one written last first.
fn files(at: &Places) -> Vec<(SessionKind, PathBuf, i64, i64)> {
    let mut out = Vec::new();
    let mut add = |kind, p: PathBuf, m: &std::fs::Metadata| {
        let (size, changed) = size_and_time(m);
        if m.is_file() && size > 0 && out.len() < MAX_FILES {
            out.push((kind, p, size, changed));
        }
    };
    for (dir, m) in inside(&at.claude) {
        if !m.is_dir() {
            continue;
        }
        for (p, m) in inside(&dir) {
            // `<id>.jsonl`; what has more dots was set aside by claude.
            let chat = name(&p).strip_suffix(".jsonl");
            if chat.is_some_and(|n| !n.contains('.')) {
                add(SessionKind::Claude, p, &m);
            }
        }
    }
    // Year, month, day.
    let mut dirs = vec![(at.codex.clone(), 0)];
    while let Some((dir, deep)) = dirs.pop() {
        for (p, m) in inside(&dir) {
            if m.is_dir() && deep < 3 {
                dirs.push((p, deep + 1));
            } else if name(&p).starts_with("rollout-") && name(&p).ends_with(".jsonl") {
                add(SessionKind::Codex, p, &m);
            }
        }
    }
    out.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| a.1.cmp(&b.1)));
    out
}

/// The next line without its end. `Some(false)`: it was too long and is gone.
fn next_line(r: &mut impl BufRead, line: &mut Vec<u8>) -> std::io::Result<Option<bool>> {
    line.clear();
    let mut good = true;
    let mut any = false;
    loop {
        let part = r.fill_buf()?;
        if part.is_empty() {
            return Ok(any.then_some(good));
        }
        any = true;
        let end = part.iter().position(|b| *b == b'\n');
        let n = end.unwrap_or(part.len());
        if line.len() + n > MAX_LINE {
            good = false;
            line.clear();
        }
        if good {
            line.extend_from_slice(&part[..n]);
        }
        r.consume(end.map_or(n, |n| n + 1));
        if end.is_some() {
            return Ok(Some(good));
        }
    }
}

/// What the beginning of a file says about it.
fn head(kind: SessionKind, file: &Path) -> Option<About> {
    let f = std::fs::File::open(file).ok()?;
    let mut f = BufReader::new(f.take(HEAD_BYTES));
    let mut r = Reader::new(kind);
    let mut line = Vec::new();
    for _ in 0..HEAD_LINES {
        match next_line(&mut f, &mut line) {
            Ok(Some(true)) => r.line(&line),
            Ok(Some(false)) => {}
            _ => break,
        }
        let known = r.about.id.is_some() && r.about.cwd.is_some();
        // Whose it is, claude only says beside a message.
        if known && (kind == SessionKind::Codex || !r.take().is_empty()) {
            break;
        }
    }
    Some(r.about)
}

/// Kept between looking and bringing in: opening tens of thousands of files
/// takes a while.
pub(crate) type Heads = HashMap<PathBuf, (i64, i64, Chat)>;

/// Every chat with a folder, the one written last first.
pub(crate) fn chats(at: &Places, heads: &mut Heads, stop: &dyn Fn() -> bool) -> Vec<Chat> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (kind, file, size, changed) in files(at) {
        if stop() {
            break;
        }
        let kept = heads.get(&file).filter(|h| (h.0, h.1) == (size, changed));
        let chat = match kept {
            Some(h) => h.2.clone(),
            None => {
                let Some(about) = head(kind, &file) else {
                    continue;
                };
                // Claude goes by the file's name.
                let id = match kind {
                    SessionKind::Claude => name(&file).strip_suffix(".jsonl").map(str::to_string),
                    _ => about.id,
                };
                let (Some(id), Some(cwd)) = (id, about.cwd) else {
                    continue;
                };
                let chat = Chat {
                    kind,
                    id,
                    file: file.clone(),
                    size,
                    changed,
                    cwd: cwd.into(),
                    not_theirs: about.not_theirs,
                };
                heads.insert(file, (size, changed, chat.clone()));
                chat
            }
        };
        // Codex can have a chat in two files; the newest has it all.
        if chat.id.len() <= 200 && seen.insert((chat.kind, chat.id.clone())) {
            out.push(chat);
        }
    }
    out
}

/// A folder on another computer: looking at it would go out to the network.
fn is_far(p: &Path) -> bool {
    let t = p.to_string_lossy();
    t.starts_with("\\\\") || t.starts_with("//") || !p.is_absolute()
}

/// The project a folder belongs to: where git is, for a worktree the
/// repository it came from. `None`: the folder isn't there.
fn root(cwd: &Path) -> Option<(PathBuf, bool)> {
    if is_far(cwd) || !cwd.is_dir() {
        return None;
    }
    let cwd = mellifer_sys::canonicalize(cwd).ok()?;
    for dir in cwd.ancestors() {
        let git = dir.join(".git");
        let Ok(m) = git.symlink_metadata() else {
            continue;
        };
        if m.is_dir() {
            return Some((dir.into(), true));
        }
        // `gitdir: /src/shop/.git/worktrees/x`
        let text = (m.len() < 4096).then(|| std::fs::read_to_string(&git).ok());
        let main = text.flatten().and_then(|t| {
            let to = PathBuf::from(t.trim().strip_prefix("gitdir:")?.trim());
            let from = to.ancestors().find(|a| name(a) == ".git")?.parent()?;
            (!is_far(from) && from.is_dir()).then(|| mellifer_sys::canonicalize(from).ok())?
        });
        return Some((main.unwrap_or_else(|| dir.into()), true));
    }
    Some((cwd, false))
}

/// [`root`] for many chats in few folders.
#[derive(Default)]
pub(crate) struct Roots(HashMap<PathBuf, Option<(PathBuf, bool)>>);

impl Roots {
    fn of(&mut self, cwd: &Path) -> Option<(PathBuf, bool)> {
        if let Some(r) = self.0.get(cwd) {
            return r.clone();
        }
        let r = root(cwd);
        self.0.insert(cwd.into(), r.clone());
        r
    }

    /// Whether a chat in `cwd` belongs to the project at `project`: it was
    /// there or further inside, or in a worktree of it.
    pub(crate) fn is_in(&mut self, cwd: &Path, project: &Path) -> bool {
        let real = |p: &Path| mellifer_sys::canonicalize(p).unwrap_or_else(|_| p.into());
        if is_far(cwd) {
            return false;
        }
        real(cwd).starts_with(project) || self.of(cwd).is_some_and(|(r, _)| r == project)
    }
}

fn has_git(dir: &Path) -> bool {
    let git = dir.join(".git").symlink_metadata();
    git.is_ok_and(|m| m.is_dir())
}

/// Folders with git beside those that are known, and where people keep them.
fn empty_ones(at: &Places, known: &[FoundProject]) -> Vec<FoundProject> {
    const USUAL: [&str; 14] = [
        "code",
        "Code",
        "dev",
        "Development",
        "Developer",
        "Documents/GitHub",
        "git",
        "GitHub",
        "projects",
        "Projects",
        "repos",
        "source/repos",
        "src",
        "work",
    ];
    let home = at.home.clone().unwrap_or_default();
    let mut dirs: Vec<PathBuf> = known
        .iter()
        .filter_map(|p| Some(Path::new(&p.path).parent()?.to_path_buf()))
        .collect();
    if at.home.is_some() {
        dirs.extend(USUAL.iter().map(|d| home.join(d)));
    }
    let mut seen: HashSet<PathBuf> = known.iter().map(|p| p.path.clone().into()).collect();
    let mut looked = HashSet::new();
    let mut out = Vec::new();
    for dir in dirs {
        let Ok(dir) = mellifer_sys::canonicalize(&dir) else {
            continue;
        };
        if dir.starts_with(&at.ours) || !looked.insert(dir.clone()) {
            continue;
        }
        for (p, m) in inside(&dir) {
            if out.len() >= MAX_EMPTY {
                return out;
            }
            if m.is_dir() && has_git(&p) && seen.insert(p.clone()) {
                out.push(FoundProject {
                    name: name(&p).into(),
                    path: p.to_string_lossy().into_owned(),
                    last_at: size_and_time(&m).1,
                    git: true,
                    ..Default::default()
                });
            }
        }
    }
    out
}

/// The folders the user works in.
pub(crate) fn look(at: &Places, heads: &mut Heads, ours: &HashSet<String>) -> Looked {
    let until = Instant::now() + LOOK_FOR;
    let mut roots = Roots::default();
    let mut all: HashMap<PathBuf, FoundProject> = HashMap::new();
    let mut gone = 0;
    let home = at.home.as_deref();
    let home = home.and_then(|h| mellifer_sys::canonicalize(h).ok());
    for c in chats(at, heads, &|| Instant::now() > until) {
        if c.not_theirs || ours.contains(&c.id) || c.cwd.starts_with(&at.ours) {
            continue;
        }
        let Some((root, git)) = roots.of(&c.cwd) else {
            gone += 1;
            continue;
        };
        // The whole home folder, or the whole disk, is no project.
        if root.starts_with(&at.ours) || Some(&root) == home.as_ref() || root.parent().is_none() {
            gone += 1;
            continue;
        }
        let p = all.entry(root.clone()).or_insert_with(|| FoundProject {
            name: name(&root).into(),
            path: root.to_string_lossy().into_owned(),
            git,
            ..Default::default()
        });
        p.last_at = p.last_at.max(c.changed);
        match c.kind {
            SessionKind::Codex => p.codex += 1,
            _ => p.claude += 1,
        }
    }
    let mut projects: Vec<FoundProject> = all.into_values().collect();
    projects.sort_by(|a, b| b.last_at.cmp(&a.last_at).then_with(|| a.path.cmp(&b.path)));
    let mut empty = empty_ones(at, &projects);
    empty.sort_by(|a, b| b.last_at.cmp(&a.last_at).then_with(|| a.path.cmp(&b.path)));
    projects.extend(empty);
    let read = [&at.claude, &at.codex].into_iter().filter(|p| p.is_dir());
    Looked {
        projects,
        read: read.map(|p| mellifer_sys::tilde(p)).collect(),
        gone,
    }
}

/// What a whole file came to.
#[derive(Debug, Default)]
pub struct Read1 {
    pub about: About,
    pub count: Count,
    pub events: i64,
    /// What `events` came to, see [`mark`].
    pub mark: i64,
    pub size: i64,
    pub changed: i64,
}

/// What events came to, with one more. The same in every version.
pub(crate) fn mark(before: i64, e: &Event) -> i64 {
    let mut h = before as u64 ^ 0xcbf2_9ce4_8422_2325;
    for b in e.json.bytes().chain([0]) {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    h as i64
}

/// Read a file and hand on its events in small lots, with what is known of the
/// chat so far. `false` from `each` stops it, and there is no answer then.
pub fn read(
    kind: SessionKind,
    file: &Path,
    each: &mut dyn FnMut(&About, Vec<Event>) -> crate::Result<bool>,
) -> crate::Result<Option<Read1>> {
    const LOT: usize = 200;
    const LOT_BYTES: usize = 256 << 10;
    let f = std::fs::File::open(file)?;
    let (size, changed) = size_and_time(&f.metadata()?);
    // What is added from now on comes the next time.
    let mut f = BufReader::with_capacity(1 << 16, f.take(size as u64));
    let mut r = Reader::new(kind);
    let (mut line, mut lot, mut bytes, mut events) = (Vec::new(), Vec::new(), 0, 0);
    let mut come_to = 0;
    loop {
        let more = next_line(&mut f, &mut line)?;
        match more {
            Some(true) => r.line(&line),
            Some(false) => r.too_long(),
            None => {}
        }
        for e in r.take() {
            bytes += e.json.len();
            events += 1;
            come_to = mark(come_to, &e);
            lot.push(e);
        }
        let full = lot.len() >= LOT || bytes >= LOT_BYTES;
        if !lot.is_empty() && (full || more.is_none()) {
            bytes = 0;
            if !each(&r.about, std::mem::take(&mut lot))? {
                return Ok(None);
            }
        }
        if more.is_none() {
            return Ok(Some(Read1 {
                about: r.about,
                count: r.count,
                events,
                mark: come_to,
                size,
                changed,
            }));
        }
    }
}

/// How much of all the files would be understood. Only numbers.
pub fn count(at: &Places) -> String {
    let mut out = String::new();
    let mut heads = Heads::new();
    let theirs = chats(at, &mut heads, &|| false);
    let ours = theirs.iter().filter(|c| c.not_theirs).count();
    let all = files(at);
    for (kind, what) in [
        (SessionKind::Claude, "claude"),
        (SessionKind::Codex, "codex"),
    ] {
        let (mut n, mut failed, mut empty, mut events, mut bytes) = (0u64, 0u64, 0u64, 0i64, 0i64);
        let mut c = Count::default();
        for (_, file, size, _) in all.iter().filter(|f| f.0 == kind) {
            n += 1;
            bytes += size;
            match read(kind, file, &mut |_, _| Ok(true)) {
                Ok(Some(r)) => {
                    c.add(r.count);
                    events += r.events;
                    empty += u64::from(r.events == 0);
                }
                _ => failed += 1,
            }
        }
        out.push_str(&format!(
            "{what}: {n} files, {} MB, {failed} can't be read, {empty} with nothing said\n  \
             {} lines: {} of an unknown kind, {} broken; {events} steps\n",
            bytes / 1_000_000,
            c.lines,
            c.unknown,
            c.broken
        ));
    }
    out.push_str(&format!(
        "{} chats have a folder; {ours} of them are a script's or a helper's\n",
        theirs.len()
    ));
    out
}
