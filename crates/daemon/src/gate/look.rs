//! Looks for what would start with an agent in a folder.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mellifer_keep::starts::{DIRS, FILES, GITHUB};
use sha2::{Digest, Sha256};

use super::read::{Named, Said, read};
use super::shell::{self, At, VAR, Word};
use super::{hex, lock};

/// More than this isn't read. It then can't be told from other content, and
/// a yes is good for one start.
const MAX_FILES: usize = 4000;
pub(super) const MAX_BYTES: u64 = 256 << 20;
const DEEP: usize = 12;
/// Settings up to here are read, and up to here a file counts as the same
/// with other line ends.
const MAX_TEXT: u64 = 4 << 20;
/// What stands for a file that could not be read.
const UNKNOWN: &str = "?";

/// Files that belong together: a yes is for all of them.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Part {
    /// Names from the repository's folder on, whole ones outside of it, and a
    /// sum over the content.
    pub items: BTreeMap<String, String>,
    /// As they are in the settings.
    pub commands: Vec<String>,
    /// What else the files allow.
    pub also: Vec<String>,
    /// Scripts that a command names and that aren't watched.
    pub lost: Vec<String>,
    /// The folder that the names are from, if it isn't the agent's.
    pub from: String,
    /// Those of `items` that were built, not written.
    pub programs: BTreeSet<String>,
    /// What is different from the last yes that was nearly this one.
    pub news: Vec<String>,
}

impl Part {
    pub fn print(&self) -> String {
        let mut h = Sha256::new();
        for (name, sum) in &self.items {
            h.update(format!("{}:{name}{sum};", name.len()));
        }
        hex(&h.finalize())
    }

    pub fn unknown(&self) -> bool {
        self.items.values().any(|s| s == UNKNOWN)
    }

    /// Names what changed since the yes that is the most like this.
    pub fn compare(&mut self, all: &[BTreeMap<String, String>]) {
        let differs = |yes: &BTreeMap<String, String>| {
            let mine = self.items.iter().filter(|(n, s)| yes.get(*n) != Some(*s));
            let gone = yes.keys().filter(|n| !self.items.contains_key(*n));
            let news = mine.map(|m| m.0).chain(gone).cloned();
            news.collect::<Vec<_>>()
        };
        let near = all.iter().map(differs).min_by_key(Vec::len);
        // Not when next to nothing is the same.
        self.news = near
            .filter(|n| n.len() < self.items.len())
            .unwrap_or_default();
    }

    /// Is this what the user said yes to? A worktree doesn't have the files
    /// that git ignores, such as `settings.local.json`. Any other file that is
    /// gone may have held an agent back.
    pub fn is_in(&self, yes: &BTreeMap<String, String>) -> bool {
        let same = |(n, s): (&String, &String)| s != UNKNOWN && yes.get(n) == Some(s);
        let may_go = |n: &String| self.items.contains_key(n) || n.contains(".local.");
        self.items.iter().all(same) && yes.keys().all(may_go)
    }
}

/// What a folder's files would start. The user has to have said yes to each
/// part, not to all at once: a worktree has its own files and the main ones.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Starts {
    /// The repository, which all its worktrees share.
    pub(super) repo: String,
    pub(super) parts: Vec<Part>,
    /// See [`Seen::hooks_off`].
    pub(super) hooks_off: bool,
}

impl Starts {
    pub(super) fn print(&self) -> String {
        let mut h = Sha256::new();
        for p in &self.parts {
            h.update(p.print());
        }
        hex(&h.finalize())
    }

    pub(super) fn unknown(&self) -> bool {
        self.parts.iter().any(Part::unknown)
    }
}

/// The top of the repository `dir` is in, and the folder that all its
/// worktrees share. Without git: starting it takes too long here.
pub(super) fn repo_of(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    for top in dir.ancestors() {
        let git = top.join(".git");
        let Ok(m) = fs::metadata(&git) else { continue };
        if m.is_dir() {
            return Some((top.into(), git));
        }
        let text = fs::read_to_string(&git).ok()?;
        let own = top.join(text.strip_prefix("gitdir:")?.trim());
        let common = match fs::read_to_string(own.join("commondir")) {
            Ok(c) => own.join(c.trim()),
            Err(_) => own,
        };
        return Some((top.into(), common));
    }
    None
}

/// What [`look`] finds.
#[derive(Debug, Default)]
pub(super) struct Seen {
    /// `None`: nothing would start.
    pub starts: Option<Starts>,
    /// Hooks are off here, and with them the one of `frozen`. Also when a
    /// settings file can't be read.
    pub hooks_off: bool,
}

/// One file as it was read.
#[derive(Debug)]
struct Known {
    sum: String,
    /// Settings only.
    said: Option<Arc<Said>>,
    program: bool,
}

/// A folder's place among the ones of an agent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Place {
    /// In one that agents search for skills and the like, at any depth.
    searched: bool,
    /// Only the texts count.
    only: bool,
    /// Agents read settings and texts here, not only what is run.
    read: bool,
}

/// What settings said, by the sum over their content. The files themselves are
/// read at every look: their size and times can be the same after a change.
#[derive(Default)]
pub(crate) struct Files(Mutex<HashMap<(String, String, String), Arc<Said>>>);

impl Files {
    /// `kind`: how it is read, if at all. That goes by the name, which for a
    /// link isn't that of `real`.
    fn known(&self, real: &Path, kind: Option<&str>, shown: &str) -> io::Result<Known> {
        const KEPT: usize = 5000;
        // A pipe would never end, and opening one waits.
        if !fs::metadata(real)?.is_file() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut f = File::open(real)?;
        if f.metadata()?.len() > MAX_TEXT {
            let (sum, program) = large(&mut f)?;
            let said = kind.map(|_| {
                Arc::new(Said {
                    runs: vec![format!(
                        "{shown} is too large to be read: it may start anything"
                    )],
                    off: true,
                    ..Said::default()
                })
            });
            return Ok(Known { sum, said, program });
        }
        let mut b = Vec::new();
        f.read_to_end(&mut b)?;
        let program = is_program(&b);
        let sum = hex(&Sha256::digest(git_text(&b)));
        let said = kind.map(|kind| {
            let key = (sum.clone(), kind.to_string(), shown.to_string());
            if let Some(s) = lock(&self.0).get(&key) {
                return s.clone();
            }
            let s = Arc::new(read(shown, kind, &b));
            let mut all = lock(&self.0);
            if all.len() >= KEPT {
                all.clear();
            }
            all.insert(key, s.clone());
            s
        });
        Ok(Known { sum, said, program })
    }
}

fn large(f: &mut File) -> io::Result<(String, bool)> {
    let (mut h, mut part, mut program) = (Sha256::new(), vec![0; 256 << 10], None);
    loop {
        let n = f.read(&mut part)?;
        if n == 0 {
            return Ok((hex(&h.finalize()), program.unwrap_or_default()));
        }
        program.get_or_insert(is_program(&part[..n]));
        h.update(&part[..n]);
    }
}

/// Built, not written.
fn is_program(b: &[u8]) -> bool {
    [
        &b"MZ"[..],
        b"\x7fELF",
        b"\xcf\xfa\xed\xfe",
        b"\xca\xfe\xba\xbe",
    ]
    .iter()
    .any(|m| b.starts_with(m))
}

fn ending(at: &Path) -> String {
    let end = at.extension().unwrap_or_default().to_string_lossy();
    end.to_lowercase()
}

fn is_settings(end: &str) -> bool {
    ["json", "jsonc", "toml", "yaml", "yml", "md", "mdc"].contains(&end)
}

/// Endings that a shell or an interpreter is given.
const SCRIPTS: [&str; 26] = [
    "sh", "bash", "zsh", "fish", "ps1", "cmd", "bat", "js", "cjs", "mjs", "ts", "cts", "mts",
    "jsx", "tsx", "py", "pyw", "rb", "pl", "php", "lua", "exe", "vbs", "wsf", "psm1", "jar",
];

/// Whether a file of this name is a script, or a program.
pub(super) fn is_script(name: &str) -> bool {
    let end = name.rsplit_once('.').map_or("", |n| n.1).to_lowercase();
    SCRIPTS.contains(&&*end)
}

/// Neither settings nor anything that runs: logs, data, pictures.
fn is_data(end: &str) -> bool {
    [
        "log",
        "lock",
        "db",
        "sqlite",
        "sqlite3",
        "db-wal",
        "db-shm",
        "db-journal",
        "jsonl",
        "tmp",
        "pid",
        "csv",
        "tsv",
        "txt",
        "png",
        "jpg",
        "jpeg",
        "gif",
        "webp",
        "ico",
        "pdf",
    ]
    .contains(&end)
}

/// Git for Windows writes other line ends into a copy than the project has,
/// and that is no reason to ask again.
fn git_text(b: &[u8]) -> Cow<'_, [u8]> {
    if !b.contains(&b'\r') || b.contains(&0) {
        return b.into();
    }
    let ends = |i: usize| b[i] == b'\r' && b.get(i + 1) == Some(&b'\n');
    let keep = (0..b.len()).filter(|i| !ends(*i));
    keep.map(|i| b[i]).collect::<Vec<_>>().into()
}

fn low(p: &Path) -> String {
    let n = p.file_name().unwrap_or_default();
    n.to_string_lossy().to_lowercase()
}

/// Folders in which agents look for skills and the like at any depth.
fn is_searched(name: &str) -> bool {
    ["skills", "agents", "commands"].contains(&name)
}

/// What claude keeps in `.claude` for itself, and changes all the time.
fn is_own(dir: &Path, name: &str) -> bool {
    low(dir) == ".claude" && (name == "worktrees" || name.starts_with("agent-memory"))
}

/// What claude reads in a project's `.claude`, from its program (2.1.358). A
/// text elsewhere in there is a note of somebody's, such as the last state of
/// a hook.
fn is_read(name: &str) -> bool {
    let dirs = [
        "skills",
        "agents",
        "commands",
        "rules",
        "output-styles",
        "workflows",
        "plugins",
        "routines",
        "claude.md",
        "agents.md",
        "loop.md",
        "scheduled_tasks.json",
        "keybindings.json",
    ];
    dirs.contains(&name) || name.starts_with("settings.") || name.starts_with("claude.")
}

/// Whether a file that isn't read there could be a part of what is run.
fn runs_there(name: &str, end: &str) -> bool {
    let compiled = ["pyc", "pyd", "so", "dll", "dylib", "node", "wasm", "pth"];
    is_script(name) || compiled.contains(&end) || (end.is_empty() && !name.starts_with('.'))
}

/// The same for other agents, which are less known: whether one could read a
/// file of this name as settings.
fn is_named_as_settings(at: &Path) -> bool {
    let name = low(at);
    let begin = [
        "settings",
        "config",
        "hooks",
        "mcp",
        ".mcp",
        "plugin",
        "marketplace",
        "claude",
        "agents",
        "gemini",
        "qwen",
        "opencode",
        "skill",
        "rules",
    ];
    let dirs = ["skills", "agents", "commands", "rules", "prompts", "hooks"];
    begin.iter().any(|b| name.starts_with(b))
        || at.ancestors().skip(1).any(|a| dirs.contains(&&*low(a)))
}

/// Programs and scripts of the system: they change with its updates.
fn is_system(at: &Path) -> bool {
    let at = at.to_string_lossy().replace('\\', "/").to_lowercase();
    [
        "/bin/", "/usr/", "/sbin/", "/nix/", "/system/", "/opt/", "/dev/", "/proc/",
    ]
    .iter()
    .any(|s| at.starts_with(s))
        || at.get(1..).is_some_and(|a| a.starts_with(":/windows/"))
}

/// `\\server\share`: only to look at it would sign the user in there.
fn is_far(name: &str) -> bool {
    let mut c = name.trim_start().chars();
    let mut sign = || c.next().is_some_and(|c| c == '/' || c == '\\');
    sign() && sign()
}

struct Look<'a> {
    files: &'a Files,
    top: PathBuf,
    cwd: PathBuf,
    /// Every home of the user: what is in there is their own.
    homes: &'a [PathBuf],
    out: Part,
    named: Vec<(PathBuf, Named)>,
    /// Folders that were looked at, by their real names.
    done: HashSet<(PathBuf, Place)>,
    /// Files by their real names, and as they are called in `out`.
    called: HashMap<PathBuf, String>,
    /// Those that were read as settings, and as which kind.
    told: HashSet<(PathBuf, String)>,
    ran: HashSet<PathBuf>,
    written: HashSet<PathBuf>,
    /// Bytes that may still be read.
    left: u64,
    tries: usize,
    /// Files that a command names and that nobody may run, and their names.
    seen: Vec<(PathBuf, String)>,
    /// What is in folders, in small letters. `None`: it can't be told.
    dirs: HashMap<PathBuf, Option<HashSet<String>>>,
}

impl Look<'_> {
    fn name(&self, at: &Path) -> String {
        let at = at.strip_prefix(&self.top).unwrap_or(at);
        at.to_string_lossy().replace('\\', "/")
    }

    fn unknown(&mut self, name: String) {
        self.out.items.insert(name, UNKNOWN.into());
    }

    /// `real`: where it is when no link is followed any more.
    fn add(&mut self, at: &Path, real: &Path) {
        let name = self.name(at);
        let end = ending(at);
        let kind = Some(&*end).filter(|e| is_settings(e) && self.tells(at, e));
        // It can have two names, and be settings by only one of them.
        let known = match kind {
            Some(k) => !self.told.insert((real.into(), k.into())),
            None => self.called.contains_key(real),
        };
        if known || self.out.items.contains_key(&name) {
            return;
        }
        if self.out.items.len() >= MAX_FILES {
            return self.unknown("...".into());
        }
        let len = fs::metadata(real).map_or(0, |m| m.len());
        if len > self.left {
            return self.unknown(name);
        }
        self.left -= len;
        match self.files.known(real, kind, &name) {
            Ok(k) => {
                if k.program {
                    self.out.programs.insert(name.clone());
                }
                self.out.items.insert(name.clone(), k.sum.clone());
                if let Some(s) = &k.said {
                    self.said(real, s);
                }
            }
            Err(_) => self.unknown(name.clone()),
        }
        self.called.insert(real.into(), name);
    }

    /// Whether an agent takes this file for settings. The others in a skill's
    /// folder are its own data.
    fn tells(&self, at: &Path, end: &str) -> bool {
        let inside = at.strip_prefix(&self.top).unwrap_or(at);
        let has = |n: &str| inside.ancestors().any(|a| low(a) == n);
        let name = low(at);
        match end {
            "md" | "mdc" => true,
            "yaml" | "yml" => !has(".claude"),
            "toml" => true,
            _ => {
                !has("skills")
                    || has(".claude-plugin")
                    || ["settings", "hooks", ".mcp", "mcp", "plugin", "marketplace"]
                        .iter()
                        .any(|b| name.starts_with(b))
            }
        }
    }

    fn said(&mut self, at: &Path, s: &Said) {
        let dir = at.parent().unwrap_or(at).to_path_buf();
        self.out.commands.extend(s.runs.iter().cloned());
        self.out.also.extend(s.also.iter().cloned());
        let named = s.named.iter().cloned();
        self.named.extend(named.map(|n| (dir.clone(), n)));
        for p in s.plugins.iter().filter(|p| !is_far(p)) {
            for from in self.bases(&dir) {
                let Ok(at) = mellifer_sys::canonicalize(&from.join(p)) else {
                    continue;
                };
                if at.is_dir() && at.starts_with(&self.top) && at != self.top {
                    self.all_of(&at, DEEP);
                }
            }
        }
    }

    /// Everything in `at`, a file or a folder. Links are followed, as the
    /// agents do.
    fn all_of(&mut self, at: &Path, deep: usize) {
        let name = low(at);
        let place = Place {
            searched: is_searched(&name),
            only: false,
            read: name != ".claude",
        };
        self.follow(at, deep, place);
    }

    fn follow(&mut self, at: &Path, deep: usize, place: Place) {
        match mellifer_sys::canonicalize(at) {
            Ok(real) => self.inside(at, &real, deep, place),
            Err(e) => {
                // A link to nothing, or one that may not be looked at.
                let gone = matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                );
                if !gone || fs::symlink_metadata(at).is_ok() {
                    self.unknown(self.name(at));
                }
            }
        }
    }

    fn inside(&mut self, at: &Path, real: &Path, deep: usize, place: Place) {
        let Ok(m) = fs::metadata(real) else {
            return self.unknown(self.name(at));
        };
        if !m.is_dir() {
            let end = ending(at);
            let read = place.read || runs_there(&low(at), &end);
            if read && !is_data(&end) && (!place.only || end == "md") {
                self.add(at, real);
            }
            return;
        }
        // Links can go in a circle.
        if !self.done.insert((real.into(), place)) {
            return;
        }
        let name = self.name(at) + "/";
        let all = fs::read_dir(real).and_then(Iterator::collect::<io::Result<Vec<_>>>);
        let Some(mut all) = all.ok().filter(|_| deep > 0) else {
            return self.unknown(name);
        };
        // The same order everywhere, for what is found by two names.
        all.sort_by_key(fs::DirEntry::file_name);
        for e in all {
            let file = e.file_name().to_string_lossy().to_lowercase();
            if !place.searched && is_own(at, &file) {
                continue;
            }
            let mut inner = place;
            if file == "node_modules" || file == ".git" {
                // Packages. But claude takes skills and agents from there too:
                // all of a skill with this name, and texts below any other.
                if !place.searched {
                    continue;
                }
                inner.only |= low(at) != "skills";
            }
            inner.searched |= is_searched(&file);
            inner.read |= place.searched || (low(at) == ".claude" && is_read(&file));
            if self.out.items.len() >= MAX_FILES {
                return self.unknown(name);
            }
            let path = at.join(e.file_name());
            match e.file_type() {
                Ok(t) if !t.is_symlink() => {
                    self.inside(&path, &real.join(e.file_name()), deep - 1, inner);
                }
                _ => self.follow(&path, deep - 1, inner),
            }
        }
    }

    /// Where a relative name can start from, for settings in `dir`.
    fn bases(&self, dir: &Path) -> Vec<PathBuf> {
        let mut all = vec![self.cwd.clone(), self.top.clone()];
        // `${CLAUDE_PLUGIN_ROOT}` and the like are somewhere above.
        let inside = dir.starts_with(&self.top);
        let up = dir.ancestors();
        let up = up.take_while(|a| !inside || a.starts_with(&self.top));
        all.extend(up.take(if inside { 8 } else { 2 }).map(Path::to_path_buf));
        let mut seen = HashSet::new();
        all.retain(|a| seen.insert(a.clone()));
        all
    }

    /// The scripts that settings name.
    fn scripts(&mut self) {
        let mut next = 0;
        let (mut seen, mut places) = (HashSet::new(), Vec::<Vec<PathBuf>>::new());
        // One script can be settings too, and name others.
        while let Some((dir, named)) = self.named.get(next).cloned() {
            next += 1;
            let mut from = self.bases(&dir);
            let dirs = named.words.iter().filter(|w| w.at == At::Dir);
            let dirs = named.cwd.iter().chain(dirs.map(|w| &w.w));
            for d in dirs.take(50) {
                let more = self.find(&from, d, false);
                from.extend(more.into_iter().filter(|m| m.is_dir()).take(50));
            }
            let place = places.iter().position(|p| *p == from).unwrap_or_else(|| {
                places.push(from.clone());
                places.len() - 1
            });
            for w in named.words {
                if self.tries >= 20 * MAX_FILES || self.out.items.len() >= MAX_FILES {
                    return self.unknown("...".into());
                }
                if seen.insert((place, named.runs, w.clone())) {
                    self.word(&from, &w, named.runs);
                }
            }
        }
        // What is only written to changes all the time.
        for w in &self.written {
            let end = ending(w);
            let mine = w.strip_prefix(&self.top).unwrap_or(w);
            let read =
                is_settings(&end) && (is_named_as_settings(mine) || mine.starts_with(".claude"));
            if self.ran.contains(w) || read || SCRIPTS.contains(&&*end) {
                continue;
            }
            if let Some(name) = self.called.remove(w) {
                self.out.items.remove(&name);
            }
        }
        for (real, name) in std::mem::take(&mut self.seen) {
            if !self.called.contains_key(&real) && !self.is_foreign(&real) {
                self.out.lost.push(name);
            }
        }
    }

    /// Of the system, and not of a project that is in such a folder itself,
    /// like `/opt/shop`.
    fn is_foreign(&self, at: &Path) -> bool {
        !at.starts_with(&self.top) && is_system(at)
    }

    /// `runs`: it is a word of a command.
    fn word(&mut self, from: &[PathBuf], w: &Word, runs: bool) {
        match w.at {
            At::Dir => return,
            At::Npm => return self.npm(from, &w.w),
            At::Written => {
                for f in self.find(from, &w.w, false) {
                    self.written.extend(mellifer_sys::canonicalize(&f));
                }
                return;
            }
            At::Module => return self.module(from, &w.w),
            At::Unclear => return self.out.lost.push(w.w.clone()),
            At::Code => return self.out.commands.push(format!("in code: {}", w.w)),
            At::Runs | At::Plain | At::Arg | At::Guess => {}
        }
        let ran = w.at == At::Runs;
        let last = w.w.rsplit('/').next().unwrap_or(&w.w);
        let path = w.w.contains('/') || last.contains('.');
        if w.w.contains("://") || w.w.starts_with('@') || w.w.len() > 1000 {
            return;
        }
        // A pattern counts when what it stands for is run.
        let glob = w.w.trim_start_matches(VAR).contains(['*', '?', '[', VAR]);
        if glob && !ran {
            if runs && w.at != At::Guess && self.find(from, &w.w, false).iter().any(|f| f.is_file())
            {
                self.out.lost.push(w.w.replace(VAR, "…"));
            }
            return;
        }
        let mut hit = false;
        for f in self.find(from, &w.w, ran || (path && w.at != At::Arg)) {
            if f.is_file() {
                hit = true;
                let end = ending(&f);
                // Of a program that isn't known, or one that settings name.
                let may = path
                    && w.at != At::Arg
                    && (end.is_empty()
                        || SCRIPTS.contains(&&*end)
                        || (!runs && is_settings(&end) && end != "md"));
                if ran || may {
                    self.file(&f, ran);
                } else if runs {
                    let real = mellifer_sys::canonicalize(&f).unwrap_or(f);
                    let name = self.name(&real);
                    self.seen.push((real, name));
                }
            } else if ran {
                // node and python start what a folder has for that.
                for n in [
                    "index.js",
                    "index.mjs",
                    "index.cjs",
                    "index.ts",
                    "__main__.py",
                ] {
                    if self.there(&f.join(n)) {
                        hit = true;
                        self.file(&f.join(n), true);
                    }
                }
            }
        }
        let known = w.w.contains(char::is_alphanumeric);
        // Without a folder a program is looked for among the installed ones.
        let installed = !w.w.contains('/') && ending(Path::new(last)) == "exe";
        let looks =
            (is_script(last) && !installed) || (ran && (w.w.contains('/') || w.w.contains(VAR)));
        // A whole command as one word is read once more, word by word.
        let line =
            w.w.contains(|c: char| c.is_whitespace() || "(;|&".contains(c))
                && (!is_script(last) || w.w.contains(['>', '<', '|', '&', ';']));
        let looks = looks && !line && matches!(w.at, At::Runs | At::Plain);
        if runs && looks && !hit && !self.is_foreign(Path::new(&w.w)) {
            self.out.lost.push(match known {
                true => w.w.trim_start_matches([VAR, '/']).replace(VAR, "…"),
                false => "what a variable names".into(),
            });
        }
    }

    /// `python -m a.b`. One that isn't found is an installed one.
    fn module(&mut self, from: &[PathBuf], name: &str) {
        let path = name.replace('.', "/");
        let first = path.split('/').next().unwrap_or_default();
        for f in [
            format!("{path}.py"),
            format!("{path}/__main__.py"),
            format!("{path}/__init__.py"),
            format!("{first}/__init__.py"),
        ] {
            for f in self.find(from, &f, false) {
                self.file(&f, true);
            }
        }
    }

    /// The command that `npm run name` starts.
    fn npm(&mut self, from: &[PathBuf], name: &str) {
        for dir in from {
            let Ok(real) = mellifer_sys::canonicalize(&dir.join("package.json")) else {
                continue;
            };
            let shown = self.name(&real);
            let Ok(k) = self.files.known(&real, Some("json"), &shown) else {
                continue;
            };
            let Some(s) = &k.said else { continue };
            for (n, v) in &s.scripts {
                let part = n.strip_prefix("pre").or(n.strip_prefix("post"));
                let mine = n == name || name == "*" || part == Some(name);
                let item = format!("{shown} ({n})");
                let line = v.as_str().filter(|_| mine);
                let line = line.filter(|_| !self.out.items.contains_key(&item));
                let Some(line) = line else { continue };
                let sum = hex(&Sha256::digest(line.as_bytes()));
                self.out.items.insert(item, sum);
                self.out.commands.push(format!("npm run {n}: {line}"));
                let named = Named {
                    words: shell::words(line),
                    cwd: None,
                    runs: true,
                };
                self.named.push((dir.clone(), named));
            }
        }
    }

    fn file(&mut self, at: &Path, ran: bool) {
        let real = mellifer_sys::canonicalize(at).unwrap_or(at.into());
        if ran {
            self.ran.insert(real.clone());
        }
        if self.is_foreign(&real) {
            return;
        }
        if !real.starts_with(&self.top) {
            // A program that is installed here changes with its updates.
            if fs::metadata(&real).is_ok_and(|m| m.len() > MAX_TEXT) {
                return self.out.lost.push(self.name(&real));
            }
        }
        self.add(&real, &real);
    }

    /// Whether there is something at `at`. Most names are looked for in vain in
    /// the same few folders, so these are listed once.
    fn there(&mut self, at: &Path) -> bool {
        let (Some(dir), Some(name)) = (at.parent(), at.file_name()) else {
            return at.exists();
        };
        let name = name.to_string_lossy().to_lowercase();
        // Windows knows more names for a file than the one that is listed.
        if name.contains(['~', ':']) || name.ends_with(['.', ' ']) {
            return at.exists();
        }
        if !self.dirs.contains_key(dir) {
            let all = match fs::read_dir(dir) {
                Ok(all) => {
                    let low = |e: fs::DirEntry| e.file_name().to_string_lossy().to_lowercase();
                    let all = all.map(|e| e.map(low)).collect::<io::Result<HashSet<_>>>();
                    all.ok()
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => Some(HashSet::new()),
                Err(_) => None,
            };
            self.dirs.insert(dir.into(), all);
        }
        match &self.dirs[dir] {
            Some(all) => all.contains(&name) && at.exists(),
            None => at.exists(),
        }
    }

    /// What `word` can be, from any of the folders `from`. `more`: also
    /// without its ending, as node and Windows take it.
    fn find(&mut self, from: &[PathBuf], word: &str, more: bool) -> Vec<PathBuf> {
        let word = word.trim_start_matches("file://");
        // `$DIR/x` is looked for as `x`, from everywhere.
        let var = word.strip_prefix(VAR).filter(|r| r.starts_with('/'));
        let var = var.map(|r| r.trim_start_matches('/'));
        let home = var.or(word.strip_prefix("~/"));
        let mut rest = home.unwrap_or(word).replace(VAR, "*");
        let b = rest.as_bytes();
        // `/c/x` of Git Bash.
        if cfg!(windows) && b.len() > 2 && b[0] == b'/' && b[2] == b'/' {
            rest = format!("{}:{}", char::from(b[1]), &rest[2..]);
        }
        let glob = rest.contains(['*', '?', '[']);
        if rest.is_empty()
            || is_far(&rest)
            || rest.contains('\0')
            || (glob && !rest.contains(char::is_alphanumeric))
        {
            return Vec::new();
        }
        let homes = self.homes.iter().filter(|_| home.is_some());
        let all: Vec<PathBuf> = from.iter().chain(homes).cloned().collect();
        let mut out = Vec::new();
        for f in all {
            self.tries += 1;
            if glob {
                let root = f.ancestors().last().filter(|_| rest.starts_with('/'));
                spread(root.unwrap_or(&f), &rest, &mut 2000, &mut out);
                continue;
            }
            let at = f.join(&rest);
            let there = self.there(&at);
            if there {
                out.push(at.clone());
            }
            if more && !(there && at.is_file()) {
                const ENDS: [&str; 12] = [
                    "js", "mjs", "cjs", "ts", "mts", "py", "sh", "ps1", "cmd", "bat", "exe", "rb",
                ];
                for e in ENDS {
                    let mut p = at.clone().into_os_string();
                    p.push(format!(".{e}"));
                    let p = PathBuf::from(p);
                    if self.there(&p) && p.is_file() {
                        out.push(p);
                    }
                }
            }
            if Path::new(&rest).is_absolute() {
                break;
            }
        }
        out
    }
}

/// The files that a name with `*` stands for. `left`: names that are still
/// looked at.
fn spread(from: &Path, name: &str, left: &mut usize, out: &mut Vec<PathBuf>) {
    let (part, rest) = match name.split_once('/') {
        Some((a, b)) => (a, Some(b)),
        None => (name, None),
    };
    if !part.contains(['*', '?', '[']) {
        let at = match part {
            "" => from.into(),
            p if p.ends_with(':') => from.join(format!("{p}/")),
            p => from.join(p),
        };
        return match rest {
            Some(r) => spread(&at, r, left, out),
            None if at.exists() => out.push(at),
            None => {}
        };
    }
    let any = part == "**";
    if let Some(r) = rest.filter(|_| any) {
        spread(from, r, left, out);
    }
    let Ok(all) = fs::read_dir(from) else { return };
    let mut all: Vec<_> = all.flatten().map(|e| e.file_name()).collect();
    all.sort();
    for n in all {
        if *left == 0 {
            return;
        }
        *left -= 1;
        let at = from.join(&n);
        if any {
            if at.is_dir() && !fs::symlink_metadata(&at).is_ok_and(|m| m.is_symlink()) {
                spread(&at, name, left, out);
            }
        } else if fits(part, &n.to_string_lossy()) {
            match rest {
                Some(r) => spread(&at, r, left, out),
                None => out.push(at),
            }
        }
    }
}

/// `[…]` stands for any one sign: too many files are better than too few.
fn fits(part: &str, name: &str) -> bool {
    let mut p = Vec::new();
    let mut c = part.chars();
    while let Some(ch) = c.next() {
        if ch == '[' && c.clone().any(|c| c == ']') {
            c.by_ref().take_while(|c| *c != ']').for_each(drop);
            p.push('?');
        } else {
            p.extend(ch.to_lowercase());
        }
    }
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut i, mut j, mut star) = (0, 0, None);
    while j < n.len() {
        match p.get(i) {
            Some('*') => {
                star = Some((i, j));
                i += 1;
            }
            Some(c) if *c == '?' || *c == n[j] => {
                (i, j) = (i + 1, j + 1);
            }
            _ => match &mut star {
                Some((at, from)) => {
                    *from += 1;
                    (i, j) = (*at + 1, *from);
                }
                None => return false,
            },
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

/// Whether claude's settings at `at` switch all hooks off, or can't be read.
fn hooks_off(files: &Files, at: &Path) -> bool {
    let real = match mellifer_sys::canonicalize(at) {
        Ok(real) => real,
        Err(e) => {
            return !matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            );
        }
    };
    let known = files.known(&real, Some("json"), &at.to_string_lossy());
    known.map_or(true, |k| k.said.as_ref().is_none_or(|s| s.off))
}

/// What would start with an agent in `dir`. `home` is the user's.
pub(super) fn look(dir: &Path, home: &Path, files: &Files) -> io::Result<Seen> {
    let dir = mellifer_sys::canonicalize(dir)?;
    let homes = [Some(home.to_path_buf()), mellifer_sys::user_home()];
    let homes = homes.iter().flatten();
    let homes: Vec<PathBuf> = homes
        .filter_map(|h| mellifer_sys::canonicalize(h).ok())
        .collect();
    let repo = repo_of(&dir);
    let git = repo.is_some();
    let (top, repo) = repo.unwrap_or_else(|| (dir.clone(), dir.clone()));
    let repo = mellifer_sys::canonicalize(&repo).unwrap_or(repo);
    // The user's own settings count here: a project can switch hooks on again.
    let mut off = hooks_off(files, &home.join(".claude/settings.json"));
    let mut off_in = |at: &Path| {
        for n in ["settings.json", "settings.local.json"] {
            off |= hooks_off(files, &at.join(".claude").join(n));
        }
    };
    let begin = |top: &Path, cwd: &Path| Look {
        files,
        top: top.into(),
        cwd: cwd.into(),
        homes: &homes,
        out: Part::default(),
        named: Vec::new(),
        done: HashSet::new(),
        called: HashMap::new(),
        told: HashSet::new(),
        ran: HashSet::new(),
        written: HashSet::new(),
        left: MAX_BYTES,
        tries: 0,
        seen: Vec::new(),
        dirs: HashMap::new(),
    };
    let every = |l: &mut Look, at: &Path| {
        for n in DIRS.iter().chain(FILES) {
            l.all_of(&at.join(n), DEEP);
        }
        for n in GITHUB {
            l.all_of(&at.join(".github").join(n), DEEP);
        }
        l.all_of(&at.join(".config/goose"), DEEP);
    };
    // What is in the user's home is their own.
    let ours = |at: &Path| !homes.iter().any(|h| h == at);

    let (mut own, mut above) = (begin(&top, &dir), begin(&top, &dir));
    let mut inside = true;
    for at in dir.ancestors() {
        // Without git nothing tells the agents where the project ends.
        let all = inside || !git;
        if all {
            off_in(at);
        }
        match all {
            _ if !ours(at) => {}
            true => every(&mut own, at),
            // claude goes on to the top of the disk for its servers.
            false => above.all_of(&at.join(".mcp.json"), 1),
        }
        inside &= at != top;
    }
    let mut looks = vec![own, above];
    // A worktree: claude takes skills from the main folder too.
    let main = repo.parent().filter(|_| git && repo.ends_with(".git"));
    if let Some(main) = main.filter(|m| *m != top && ours(m)) {
        let mut l = begin(main, main);
        every(&mut l, main);
        off_in(main);
        l.out.from = main.to_string_lossy().replace('\\', "/");
        looks.push(l);
    }
    for l in &mut looks {
        l.scripts();
    }
    // What the main folder's settings name is started in the worktree, so it
    // can be here as well. Whether it is there was said already.
    if let [own, _, main] = &mut looks[..] {
        let lost = own.out.lost.len();
        let named = main.named.iter().map(|(_, n)| (own.top.clone(), n.clone()));
        own.named = named.collect();
        own.scripts();
        own.out.lost.truncate(lost);
    }
    let mut parts: Vec<Part> = Vec::new();
    for l in looks {
        let mut p = l.out;
        for list in [&mut p.commands, &mut p.also, &mut p.lost] {
            let mut seen = HashSet::new();
            list.retain(|c| seen.insert(c.clone()));
        }
        if !p.items.is_empty() && !parts.iter().any(|o| o.items == p.items) {
            parts.push(p);
        }
    }
    Ok(Seen {
        starts: (!parts.is_empty()).then(|| Starts {
            repo: repo.to_string_lossy().into_owned(),
            parts,
            hooks_off: off,
        }),
        hooks_off: off,
    })
}
