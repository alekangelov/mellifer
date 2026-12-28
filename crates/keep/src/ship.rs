//! Sends the commits of a folder to its server, and asks the user's own `gh`
//! about pull requests: here, or on a box by the helper there.
//!
//! Three steps, so that the user sees what goes out before it does: [`state`]
//! only looks, [`branch`] makes a branch, [`push`] sends exactly the commit that
//! was shown to exactly the address that was shown.
//!
//! What the server lacks is what the server says. `refs/remotes` are notes about
//! some server from some time: the address can be another one since, and then a
//! whole history would go out that nobody saw. The server is asked with the
//! user's sign-in, which can start programs, so only with settings they know.
//! A push is an ordinary `git push` with the user's sign-in and hooks,
//! which runs what the repository names: `runs` and `settings` say what, and
//! it goes ahead only with those the user knows.
//!
//! Never a forced push: no flag, no `+`, nothing that overwrites.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::carry::{Git, words};
use crate::commit::{as_user, half_done, other, runs, settings as all_settings, until_done};
use crate::look::{LOGINS, read_asked, tree};
use crate::snap;

type Result<T> = std::result::Result<T, String>;

/// Commits that are listed. All are counted.
pub const MAX_COMMITS: usize = 100;
/// Of what the commits change, to look for secrets.
const MAX_DIFF: usize = 8 << 20;
const MAX_NAMES: usize = 5_000;
/// Of their messages.
const MAX_NOTES: usize = 4 << 20;
/// Files that git shows no lines of, and that are read by themselves: so many,
/// [`MAX_DIFF`] of each, so much of all, for so long, and so much that is found
/// in them. The names of the others are told.
const MAX_ODD: usize = 20_000;
const MAX_ALL_ODD: usize = 1 << 30;
const ODD_TIME: Duration = Duration::from_secs(25);
const MAX_ODD_LINES: usize = 16 << 20;
/// Of what `gh` prints, from its end: logs are long, and fail at the end.
const MAX_SAID: usize = 8 << 20;
const GH_LIMIT: Duration = Duration::from_secs(90);
/// The same for a question, which has a short answer. Somebody waits for it.
const GH_SOON: Duration = Duration::from_secs(25);
/// To ask the server while the user waits for a panel, and once they clicked.
const SOON: Duration = Duration::from_secs(40);
const LATE: Duration = Duration::from_secs(5 * 60);

/// Ways to reach a server that git may use for the user. Not `ext::` and the
/// like: those are commands.
const PROTOCOLS: &str = "file:git:http:https:ssh";

/// What to compare a folder with.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    /// This commit, which was looked at before; `None`: nothing.
    After(Option<String>),
    /// What the server has. It is asked only if `runs` and `settings` are
    /// among those the user knows, see [`unknown`].
    Server {
        runs: Option<String>,
        settings: Option<String>,
        /// The user clicked, so a question for a password may come up.
        patient: bool,
    },
}

/// What would go out of a folder.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// `None`: the folder is on no branch.
    pub branch: Option<String>,
    /// `None`: there is no commit yet.
    pub head: Option<String>,
    pub remotes: Vec<String>,
    /// The one that is meant.
    pub remote: Option<String>,
    /// Where a push to it goes. Usually one.
    pub urls: Vec<String>,
    /// What is half done here, in words: nothing may be moved then.
    pub half: Option<String>,
    /// The server wasn't asked, so that all of this is only what git knew
    /// last: with what git said, or empty when that would run something new.
    pub unasked: Option<String>,
    /// Pushes go to another address than work is fetched from.
    pub elsewhere: bool,
    /// The server's default branch.
    pub default: Option<String>,
    /// Where the branch is on the server.
    pub known: Option<String>,
    /// There are commits in it there that aren't here.
    pub apart: bool,
    /// The server has nothing of this history.
    pub first: bool,
    /// Branches there are on the server.
    pub taken: Vec<String>,
    /// Commits the server doesn't have: id and first line, newest first.
    pub commits: Vec<(String, String)>,
    pub count: usize,
    /// Names of the files in them.
    pub files: Vec<String>,
    /// Branches there are here.
    pub branches: Vec<String>,
    /// The repository's text to fill in for a pull request.
    pub template: Option<String>,
    /// The messages of the commits, the oldest first.
    pub messages: Vec<String>,
    /// All of them, each with the id of the commit in front.
    pub notes: Vec<String>,
    /// What a commit or a push would run, see [`crate::commit`].
    pub runs: String,
    /// The repository's own settings that a push uses, in the same form.
    pub settings: String,
    /// What the commits change: a line with `\u{1}`, and what `git diff-tree
    /// --raw -p` says, for each.
    pub diff: Vec<u8>,
    /// Files in them that nobody can look through.
    pub unread: Vec<String>,
    /// See [`crate::commit::left`]: now is the time to tell.
    pub left: bool,
    /// All of it is there.
    pub whole: bool,
}

/// Settings that a push uses beyond those of a commit: they can start a
/// program, or lead the push or the sign-in elsewhere.
fn matters(key: &str) -> bool {
    const STARTS: [&str; 10] = [
        "credential.",
        "url.",
        "http.",
        "https.",
        "protocol.",
        "lfs.url",
        "lfs.pushurl",
        "lfs.standalonetransferagent",
        "lfs.customtransfer.",
        "lfs.extension.",
    ];
    const OF_REMOTE: [&str; 5] = [".vcs", ".receivepack", ".uploadpack", ".proxy", ".lfsurl"];
    key == "core.gitproxy"
        || STARTS.iter().any(|k| key.starts_with(k))
        || (key.starts_with("remote.") && OF_REMOTE.iter().any(|e| key.ends_with(e)))
        || (key.starts_with("lfs.") && key.ends_with(".standalonetransferagent"))
}

/// A setting's name without the password of an address in it.
fn bare(name: &str) -> String {
    let Some((front, rest)) = name.split_once("://") else {
        return name.into();
    };
    let end = rest.find('/').unwrap_or(rest.len());
    match rest[..end].rfind('@') {
        Some(at) => format!("{front}://…{}", &rest[at..]),
        None => name.into(),
    }
}

fn settings(g: &Git) -> Result<String> {
    let mut all: Vec<(String, String)> = all_settings(g)?
        .into_iter()
        .filter(|(own, key, _)| *own && matters(key))
        .map(|(_, key, value)| (key, value))
        .collect();
    // git-lfs reads this one too, and an agent can write it.
    if let Ok(text) = std::fs::read_to_string(g.top.join(".lfsconfig")) {
        all.push((".lfsconfig".into(), text));
    }
    if all.is_empty() {
        return Ok(String::new());
    }
    all.sort();
    let mut whole = Vec::new();
    let mut list = String::new();
    for (key, value) in &all {
        whole.extend_from_slice(format!("{key}\0{}\0{value}", value.len()).as_bytes());
        let name = bare(&key.replace(['\t', '\n', '\r'], " "));
        // Those that only differ in what isn't shown are two all the same.
        let value = match name.contains("://…@") {
            true => &format!("{key}\0{value}"),
            false => value,
        };
        let name = match name.starts_with('.') {
            true => name,
            false => format!("the setting {name}"),
        };
        let sum = crate::files::version(value.as_bytes());
        list.push_str(&format!("\n{name}\t{sum}"));
    }
    let sum = g.bytes(&["hash-object", "--stdin"], &whole)?;
    Ok(String::from_utf8_lossy(&sum).trim().to_string() + &list)
}

/// Names of what is in `now` and in none of those the user knows. Empty: it
/// may run.
pub fn unknown(known: Option<&str>, now: &str) -> Vec<String> {
    if now.is_empty() {
        return Vec::new();
    }
    let all = || known.iter().flat_map(|k| k.split(crate::commit::NEXT));
    if all().any(|k| k == now) {
        return Vec::new();
    }
    let lists = all().map(|k| other(k, now)).min_by_key(Vec::len);
    let names = lists.unwrap_or_else(|| other("", now));
    match names.is_empty() {
        true => vec!["a script of this repository".into()],
        false => names,
    }
}

fn on_branch(g: &Git) -> Option<String> {
    g.run(&["symbolic-ref", "-q", "--short", "HEAD"])
        .ok()
        .filter(|b| !b.is_empty())
}

fn lines(t: Result<String>) -> Vec<String> {
    let t = t.unwrap_or_default();
    t.lines()
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

fn push_urls(g: &Git, remote: &str) -> Vec<String> {
    lines(g.run(&["remote", "get-url", "--push", "--all", "--", remote]))
}

/// The server a push goes to when the user says nothing, as git finds it.
fn usual(g: &Git, branch: Option<&str>, all: &[String]) -> Option<String> {
    let set = |key: &str| g.run(&["config", "--get", key]).ok();
    let mut wish = Vec::new();
    if let Some(b) = branch {
        wish.push(set(&format!("branch.{b}.pushRemote")));
    }
    wish.push(set("remote.pushDefault"));
    if let Some(b) = branch {
        wish.push(set(&format!("branch.{b}.remote")));
    }
    wish.push(Some("origin".into()));
    let mut wish = wish.into_iter().flatten();
    wish.find(|r| all.contains(r)).or_else(|| match all {
        [one] => Some(one.clone()),
        _ => None,
    })
}

fn tracking(remote: &str, branch: &str) -> String {
    format!("refs/remotes/{remote}/{branch}")
}

/// The text for a pull request that the project wants filled in.
fn template(top: &Path) -> Option<String> {
    let names = ["pull_request_template.md", "PULL_REQUEST_TEMPLATE.md"];
    let dirs = [".github", "", "docs"];
    for p in dirs.iter().flat_map(|d| names.map(|n| top.join(d).join(n))) {
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if m.is_file() && m.len() < 64 << 10 {
            return std::fs::read_to_string(p).ok();
        }
    }
    None
}

// ------------------------------------------------------------- the server

/// What a command said, and how it ended.
struct Talk {
    ok: bool,
    late: bool,
    out: String,
    err: String,
}

/// Run git where it talks to a server, for at most `limit`.
fn talk(mut c: Command, limit: Duration) -> Result<Talk> {
    let mut child = c.spawn().map_err(|e| format!("could not run git: {e}"))?;
    let until = Instant::now() + limit;
    fn hear(from: Option<impl Read + Send + 'static>) -> Arc<Mutex<(Vec<u8>, bool)>> {
        let all = Arc::new(Mutex::new((Vec::new(), from.is_none())));
        let into = all.clone();
        if let Some(mut from) = from {
            std::thread::spawn(move || {
                let mut buf = vec![0; 64 << 10];
                while let Ok(n @ 1..) = from.read(&mut buf) {
                    let mut all = into.lock().unwrap_or_else(|e| e.into_inner());
                    // Its start counts: the default branch comes first.
                    if all.0.len() < MAX_SAID {
                        all.0.extend_from_slice(&buf[..n]);
                    }
                }
                into.lock().unwrap_or_else(|e| e.into_inner()).1 = true;
            });
        }
        all
    }
    let (out, err) = (hear(child.stdout.take()), hear(child.stderr.take()));
    let mut late = false;
    let ok = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s.success(),
            None if Instant::now() > until => {
                late = true;
                mellifer_sys::end_group(child.id());
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
            None => std::thread::sleep(Duration::from_millis(15)),
        }
    };
    // An ssh that stays for the next one keeps its end of it open.
    let enough = Instant::now() + Duration::from_secs(2);
    let end = |x: &Mutex<(Vec<u8>, bool)>| loop {
        let all = x.lock().unwrap_or_else(|e| e.into_inner());
        if all.1 || Instant::now() > enough {
            return String::from_utf8_lossy(&all.0).into_owned();
        }
        drop(all);
        std::thread::sleep(Duration::from_millis(5));
    };
    Ok(Talk {
        ok,
        late,
        out: end(&out),
        err: end(&err),
    })
}

/// What is on a server.
#[derive(Debug, Default)]
struct There {
    default: Option<String>,
    /// Its branches, and where they are.
    heads: BTreeMap<String, String>,
    /// Those, and its tags.
    ids: Vec<String>,
}

impl There {
    /// From what `git ls-remote --symref` says. Banners and the like are
    /// skipped.
    fn read(said: &str) -> There {
        let mut out = There::default();
        for l in said.lines() {
            let Some((what, name)) = l.split_once('\t') else {
                continue;
            };
            if let Some(to) = what.strip_prefix("ref: refs/heads/")
                && name == "HEAD"
            {
                out.default = Some(to.to_string());
            } else if crate::shelf::is_id(what) && name.starts_with("refs/") {
                out.ids.push(what.to_string());
                if let Some(b) = name.strip_prefix("refs/heads/") {
                    out.heads.insert(b.to_string(), what.to_string());
                }
            }
        }
        out
    }
}

/// How git is to name the server that `url` of `remote` is, so that it asks the
/// very one that is pushed to: with the settings for that name if it can be.
fn name_of(g: &Git, remote: &str, url: &str) -> std::result::Result<String, String> {
    if fetched(g, remote) == [url] {
        return Ok(remote.into());
    }
    // `url.….insteadOf` would lead a question elsewhere than the push.
    match g.run(&["ls-remote", "--get-url", "--", url]) {
        Ok(u) if u == url => Ok(url.into()),
        _ => Err("settings of this repository lead questions elsewhere than the push".into()),
    }
}

/// Git with the user's sign-in, for a question.
fn asker(g: &Git, patient: bool) -> Command {
    let mut c = as_user(g);
    c.env("GIT_ALLOW_PROTOCOL", PROTOCOLS).env("LC_ALL", "C");
    if !patient {
        // No window that asks for a password, just because a panel opened.
        c.env("GCM_INTERACTIVE", "never")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env_remove("SSH_ASKPASS")
            .env_remove("GIT_ASKPASS");
    }
    c
}

fn time(patient: bool) -> Duration {
    if patient { LATE } else { SOON }
}

/// Ask the server what it has, or what git said instead of an answer. This can
/// run what the repository's settings name.
fn server(
    g: &Git,
    remote: &str,
    url: &str,
    patient: bool,
) -> Result<std::result::Result<There, String>> {
    let name = match name_of(g, remote, url) {
        Ok(n) => n,
        Err(why) => return Ok(Err(why)),
    };
    let mut c = asker(g, patient);
    c.args(["ls-remote", "--symref", "--upload-pack=git-upload-pack"]);
    c.args(["--", &name, "HEAD", "refs/heads/*", "refs/tags/*"]);
    let t = talk(c, time(patient))?;
    Ok(match t {
        Talk { late: true, .. } => Err("timed out: the server didn’t answer".into()),
        Talk { ok: false, err, .. } => Err(err),
        t => Ok(There::read(&t.out)),
    })
}

/// Which of `ids` are commits that are here.
fn here(g: &Git, ids: &[String]) -> Result<Vec<String>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let said = g.feed(&["cat-file", "--batch-check"], &(ids.join("\n") + "\n"))?;
    let all = said.lines().filter_map(|l| {
        let (id, rest) = l.split_once(' ')?;
        rest.starts_with("commit ").then(|| id.to_string())
    });
    Ok(all.collect())
}

/// The commits of `head` that are in none of `have`, newest first.
fn outgoing(g: &Git, head: &str, have: &[String]) -> Result<Vec<String>> {
    let not = have.iter().map(|id| format!("^{id}\n"));
    let input = format!("{head}\n{}", not.collect::<String>());
    let said = g.feed(&["rev-list", "--stdin"], &input)?;
    Ok(said.lines().map(String::from).collect())
}

/// What git noted of `remote` when it last looked: names and ids.
fn noted(g: &Git, remote: &str) -> Vec<(String, String)> {
    let start = tracking(remote, "");
    let all = lines(g.run(&["for-each-ref", "--format=%(objectname) %(refname)", &start]));
    let one = |l: &String| {
        let (id, name) = l.split_once(' ')?;
        Some((name.strip_prefix(&start)?.to_string(), id.to_string()))
    };
    all.iter().filter_map(one).collect()
}

/// Is `old` a part of `new`, as far as anybody here can tell?
fn within(g: &Git, old: &str, new: &str) -> bool {
    g.ok(&["merge-base", "--is-ancestor", old, new])
}

/// The commits of `head` that the server lacks, and whether it has none of this
/// history at all.
fn lacks(
    g: &Git,
    head: &str,
    there: &There,
    branch: &str,
    (remote, url): (&str, &str),
    patient: bool,
) -> Result<(Vec<String>, bool)> {
    let mut have = here(g, &there.ids)?;
    let mut ids = outgoing(g, head, &have)?;
    if ids.is_empty() {
        return Ok((ids, false));
    }
    // Others went on there, so its newest commits aren't here, and what they
    // are built on can't be told. Get those, if it can make a difference.
    let noted = noted(g, remote);
    let guess: Vec<String> = noted.iter().map(|n| n.1.clone()).collect();
    let guess = [&have[..], &here(g, &guess)?].concat();
    if outgoing(g, head, &guess)?.len() < ids.len() {
        let names = there.heads.iter().filter(|(name, id)| {
            !have.contains(id)
                && (*name == branch
                    || Some(*name) == there.default.as_ref()
                    || noted.iter().any(|n| n.0 == **name))
        });
        let names: Vec<String> = names
            .take(50)
            .map(|(n, _)| format!("refs/heads/{n}"))
            .collect();
        if let (false, Ok(name)) = (names.is_empty(), name_of(g, remote, url)) {
            let mut c = asker(g, patient);
            // No ref moves here: only the commits come.
            c.args(["-c", "fetch.writeCommitGraph=false", "fetch", "-q"]);
            c.args(["--no-tags", "--no-write-fetch-head", "--refmap="]);
            c.args(["--no-recurse-submodules", "--upload-pack=git-upload-pack"]);
            c.arg("--").arg(name).args(names);
            // Without an answer more is counted than has to go, never less.
            let _ = talk(c, time(patient))?;
            have = here(g, &there.ids)?;
            ids = outgoing(g, head, &have)?;
        }
    }
    let first = outgoing(g, head, &[])?.len() == ids.len();
    Ok((ids, first))
}

fn fetched(g: &Git, remote: &str) -> Vec<String> {
    lines(g.run(&["remote", "get-url", "--all", "--", remote]))
}

/// What would go out of `dir`, to `remote` or the usual one.
pub fn state(dir: &Path, remote: Option<&str>, ask: &Ask) -> Result<State> {
    crate::commit::mend(dir);
    let (g, _) = snap::plain(dir)?;
    let g = g
        // A file that says which commits there are, and how the first is shown.
        .with("core.commitGraph", "false")
        .with("log.showRoot", "true");
    let mut s = State {
        branch: on_branch(&g),
        head: g.id("HEAD^{commit}"),
        whole: true,
        left: crate::commit::left(dir),
        half: half_done(&g).err(),
        runs: runs(&g)?,
        settings: settings(&g)?,
        template: template(&g.top),
        ..State::default()
    };
    s.remotes = lines(g.run(&["remote"]));
    s.remotes.retain(|r| !r.starts_with('-'));
    s.branches = lines(g.run(&["for-each-ref", "--format=%(refname:short)", "refs/heads/"]));
    s.remote = match remote {
        Some(r) => s.remotes.iter().find(|x| *x == r).cloned(),
        None => usual(&g, s.branch.as_deref(), &s.remotes),
    };
    let Some(r) = s.remote.clone() else {
        return Ok(s);
    };
    s.urls = push_urls(&g, &r);
    s.elsewhere = fetched(&g, &r) != s.urls;
    let far = tracking(&r, "HEAD");
    s.default = g
        .run(&["symbolic-ref", "-q", &far])
        .ok()
        .and_then(|d| Some(d.strip_prefix(&tracking(&r, ""))?.to_string()))
        .filter(|d| !d.is_empty());
    s.known = s.branch.as_ref().and_then(|b| g.id(&tracking(&r, b)));
    let (Some(head), [url]) = (s.head.clone(), &s.urls.clone()[..]) else {
        return Ok(s);
    };
    let ids = match ask {
        Ask::After(id) => outgoing(&g, &head, id.as_slice())?,
        Ask::Server {
            runs,
            settings,
            patient,
        } => {
            let new = [(runs, &s.runs), (settings, &s.settings)];
            let new = new
                .iter()
                .any(|(k, n)| !unknown(k.as_deref(), n).is_empty());
            let said = match new {
                true => Err(String::new()),
                false => server(&g, &r, url, *patient)?,
            };
            match said {
                Err(why) => {
                    s.unasked = Some(why);
                    let guess: Vec<String> = noted(&g, &r).into_iter().map(|n| n.1).collect();
                    outgoing(&g, &head, &here(&g, &guess)?)?
                }
                Ok(t) => {
                    let b = s.branch.clone().unwrap_or_default();
                    let (ids, first) = lacks(&g, &head, &t, &b, (&r, url), *patient)?;
                    s.first = first;
                    s.known = t.heads.get(&b).cloned();
                    s.apart = s.known.as_ref().is_some_and(|k| !within(&g, k, &head));
                    s.default = t.default.or(s.default);
                    s.taken = t.heads.into_keys().collect();
                    ids
                }
            }
        }
    };
    look_through(&g, &ids, &mut s)?;
    Ok(s)
}

// ------------------------------------------------------ what is in the commits

/// Everything that goes out with the commits `ids`: each by itself, as one that
/// a later takes back goes out all the same.
fn look_through(g: &Git, ids: &[String], s: &mut State) -> Result<()> {
    s.count = ids.len();
    if ids.is_empty() {
        return Ok(());
    }
    let some = &ids[..ids.len().min(MAX_COMMITS)];
    let input = |ids: &[String]| (ids.join("\n") + "\n").into_bytes();
    let all = input(ids);
    let log = |how: &[&'static str]| -> Vec<&'static str> {
        let start = [
            "-c",
            "core.quotePath=false",
            "-c",
            "core.bigFileThreshold=8m",
            "log",
            // These and no others, whatever they are built on.
            "--no-walk=unsorted",
            "--stdin",
            "--no-show-signature",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--encoding=UTF-8",
        ];
        start.iter().chain(how).copied().collect()
    };
    let said = g.bytes(&log(&["--format=%H %s"]), &input(some))?;
    s.commits = String::from_utf8_lossy(&said)
        .lines()
        .map(|l| l.split_once(' ').unwrap_or((l, "")))
        .map(|(id, t)| (id.to_string(), t.to_string()))
        .collect();
    let text = |w: &[u8]| String::from_utf8_lossy(w).trim().to_string();
    let (said, whole) = read_asked(g, &log(&["-z", "--format=%H %B"]), &all, MAX_NOTES)?;
    s.whole &= whole;
    s.notes = words(&said).map(text).collect();
    let body = |n: &String| n.split_once(' ').map_or("", |n| n.1).trim().to_string();
    s.messages = s.notes.iter().take(20).map(body).collect();
    s.messages.reverse();

    let names = [
        "--format=",
        "--name-only",
        "--diff-filter=d",
        "--no-renames",
        "-c",
        "-z",
    ];
    let said = g.bytes(&log(&names), &all)?;
    let one = |w: &[u8]| String::from_utf8_lossy(w).trim_matches('\n').to_string();
    s.files = words(&said).map(one).filter(|n| !n.is_empty()).collect();
    s.files.sort();
    s.files.dedup();
    s.whole &= s.files.len() <= MAX_NAMES;
    s.files.truncate(MAX_NAMES);

    let mut args = log(&[
        "--format=%x01",
        "--raw",
        "-p",
        "-r",
        "-M",
        "-l400",
        "-U3",
        "--no-abbrev",
        "--full-index",
        "--inter-hunk-context=0",
        "--diff-algorithm=histogram",
        "--submodule=short",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--",
    ]);
    args.extend(LOGINS);
    let (diff, whole) = read_asked(g, &args, &all, MAX_DIFF)?;
    s.whole &= whole;
    let mut odd = without_lines(&diff);
    s.diff = diff;
    // Of a merge git shows no lines. What is in none of its parents is new.
    let mut args = log(&[
        "--merges",
        "--format=",
        "-c",
        "--raw",
        "--no-abbrev",
        "--no-renames",
        "-z",
        "--",
    ]);
    args.extend(LOGINS);
    odd.extend(of_merges(&g.bytes(&args, &all)?));
    odd.sort();
    odd.dedup();
    let (lines, unread) = look_into(g, odd)?;
    if !s.diff.ends_with(b"\n") {
        s.diff.push(b'\n');
    }
    s.diff.extend(lines);
    s.unread = unread;
    Ok(())
}

/// What is new in those files, as [`lines_of`] says it, and the names of all
/// that nobody could look into, or that were too much.
fn look_into(g: &Git, mut odd: Vec<Odd>) -> Result<(Vec<u8>, Vec<String>)> {
    let until = Instant::now() + ODD_TIME;
    let (mut lines, mut unread) = (Vec::new(), Vec::new());
    let sizes = sizes(g, &odd)?;
    // The small ones first: what is too large takes nothing from the others.
    odd.sort_by_key(|o| sizes.get(&o.new).copied());
    let mut left = MAX_ALL_ODD;
    let mut fits = |id: &String| {
        let size = sizes.get(id).filter(|s| **s <= left.min(MAX_DIFF));
        left -= size.unwrap_or(&0);
        size.is_some()
    };
    let mut ask = String::new();
    let mut now = Vec::new();
    for mut o in odd {
        if now.len() == MAX_ODD || !fits(&o.new) {
            unread.push(o.path);
            continue;
        }
        o.old.retain(&mut fits);
        for id in o.old.iter().chain([&o.new]) {
            ask.push_str(id);
            ask.push('\n');
        }
        now.push(o);
    }
    if !now.is_empty() {
        // One git for all of them: starting it takes the longest.
        let mut c = g.cmd(&["cat-file", "--batch"]);
        c.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut c = c.spawn().map_err(|e| format!("could not run git: {e}"))?;
        let (Some(mut to), Some(from)) = (c.stdin.take(), c.stdout.take()) else {
            return Err("could not run git".into());
        };
        std::thread::spawn(move || {
            let _ = to.write_all(ask.as_bytes());
        });
        let mut from = std::io::BufReader::with_capacity(1 << 20, from);
        let mut broken = false;
        for o in now {
            broken |= Instant::now() > until || lines.len() > MAX_ODD_LINES;
            let mut old = Vec::new();
            for _ in &o.old {
                if broken {
                    break;
                }
                match one_of(&mut from) {
                    Ok(b) => old.extend(b),
                    Err(_) => broken = true,
                }
            }
            let new = (!broken).then(|| one_of(&mut from));
            let Some(Ok(new)) = new else {
                broken = true;
                unread.push(o.path);
                continue;
            };
            let Some((more, closed)) = new.map(|n| lines_of(&o.path, &old, &n)) else {
                unread.push(o.path);
                continue;
            };
            lines.extend(more);
            if closed {
                unread.push(o.path);
            }
        }
        let _ = c.kill();
        let _ = c.wait();
    }
    unread.sort();
    unread.dedup();
    Ok((lines, unread))
}

/// The next answer of `cat-file --batch`. `None`: git doesn't have it.
fn one_of(from: &mut impl std::io::BufRead) -> std::io::Result<Option<Vec<u8>>> {
    let mut l = String::new();
    from.read_line(&mut l)?;
    if l.trim_end().ends_with(" missing") {
        return Ok(None);
    }
    let size = l.trim_end().rsplit(' ').next().and_then(|n| n.parse().ok());
    let size: usize = size.ok_or(std::io::ErrorKind::InvalidData)?;
    // And the end of a line.
    let mut b = vec![0; size + 1];
    from.read_exact(&mut b)?;
    b.pop();
    Ok(Some(b))
}

/// The same for files that aren't committed yet: `all` has the path of each,
/// before and now. `old` and `new` are the trees of the review.
pub fn closed(
    dir: &Path,
    shelf: &Path,
    (old, new): (&str, &str),
    all: &[(String, String)],
) -> Result<(Vec<u8>, Vec<String>)> {
    let (mut g, prefix) = snap::open(dir, shelf)?;
    let (old, new) = (tree(&mut g, old)?, tree(&mut g, new)?);
    let differ = crate::edit::differ(&g, &old, &new)?;
    let of = |n: &[u8]| String::from_utf8_lossy(n).into_owned();
    let ids: HashMap<String, _> = differ.iter().map(|(n, e)| (of(n), e)).collect();
    let id = |path: &String| match &prefix[..] {
        "" => ids.get(path),
        p => ids.get(&format!("{p}/{path}")),
    };
    let (mut odd, mut unread) = (Vec::new(), Vec::new());
    for (was, path) in all {
        let before = id(was).map_or("", |e| &e.0.id[..]);
        let now = id(path).filter(|_| !crate::files::is_login(Path::new(path)));
        match now.and_then(|e| Odd::of(path.as_bytes(), &[before], &e.1.id)) {
            Some(o) => odd.push(o),
            None => unread.push(path.clone()),
        }
    }
    let (lines, more) = look_into(&g, odd)?;
    unread.extend(more);
    Ok((lines, unread))
}

/// Those, and the answer, on the way to a box and back.
pub fn closed_text(all: &[(String, String)]) -> String {
    let all: Vec<String> = all
        .iter()
        .flat_map(|(a, b)| [a.clone(), b.clone()])
        .collect();
    list(&all)
}

pub fn read_closed(t: &str) -> Vec<(String, String)> {
    let all = unlist(t);
    let all = all.as_chunks::<2>().0.iter();
    all.map(|[a, b]| (a.clone(), b.clone())).collect()
}

pub fn found_text(lines: &[u8], unread: &[String]) -> Vec<u8> {
    [list(unread).as_bytes(), b"\0", lines].concat()
}

pub fn read_found(t: &[u8]) -> Option<(Vec<u8>, Vec<String>)> {
    let at = t.iter().position(|b| *b == 0)?;
    let unread = unlist(&String::from_utf8_lossy(&t[..at]));
    Some((t[at + 1..].to_vec(), unread))
}

/// How large the files are that will be read.
fn sizes(g: &Git, odd: &[Odd]) -> Result<HashMap<String, usize>> {
    let ids = odd.iter().flat_map(|o| o.old.iter().chain([&o.new]));
    let ids: String = ids.map(|id| format!("{id}\n")).collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let how = "--batch-check=%(objectname) %(objectsize)";
    let said = g.bytes(&["cat-file", how], ids.as_bytes())?;
    let said = String::from_utf8_lossy(&said).into_owned();
    let one = |l: &str| {
        let (id, size) = l.split_once(' ')?;
        Some((id.to_string(), size.parse().ok()?))
    };
    Ok(said.lines().filter_map(one).collect())
}

/// A file to be read by itself.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Odd {
    path: String,
    /// What it was, in each of the parents.
    old: Vec<String>,
    new: String,
}

impl Odd {
    fn of(path: &[u8], old: &[&str], new: &str) -> Option<Odd> {
        let there = |id: &&str| crate::shelf::is_id(id) && id.bytes().any(|b| b != b'0');
        let path = String::from_utf8_lossy(path).trim_matches('"').to_string();
        there(&new).then(|| Odd {
            path,
            old: old
                .iter()
                .copied()
                .filter(|i| there(i))
                .map(String::from)
                .collect(),
            new: new.into(),
        })
    }
}

/// Files that `git log --raw -p` only says differ: `-diff` in
/// `.gitattributes`, UTF-16, and those that have no lines.
fn without_lines(diff: &[u8]) -> Vec<Odd> {
    let mut out = Vec::new();
    let mut names: HashMap<String, Vec<u8>> = HashMap::new();
    let mut now = None;
    // Lines of files begin with a sign, so these are git's own.
    for l in diff.split(|b| *b == b'\n') {
        if l == b"\x01" {
            names.clear();
        } else if let Some(raw) = l.strip_prefix(b":") {
            let mut w = raw.split(|b| *b == b'\t');
            let ids = String::from_utf8_lossy(w.next().unwrap_or_default()).into_owned();
            if let (Some(new), Some(path)) = (ids.split(' ').nth(3), w.next_back()) {
                names.insert(new.into(), path.to_vec());
            }
        } else if let Some(ids) = l.strip_prefix(b"index ") {
            now = Some(String::from_utf8_lossy(ids).into_owned());
        } else if l.starts_with(b"diff --git ") {
            now = None;
        } else if l.starts_with(b"Binary files ")
            && let Some(ids) = &now
            && let Some((old, new)) = ids.split(' ').next().unwrap_or_default().split_once("..")
            && let Some(path) = names.get(new)
        {
            out.extend(Odd::of(path, &[old], new));
        }
    }
    out
}

/// From `git log -c --raw -z`: `::<modes> <ids> <letters>`, then the name.
fn of_merges(raw: &[u8]) -> Vec<Odd> {
    let mut out = Vec::new();
    let mut w = words(raw).map(|w| w.trim_ascii_start());
    while let Some(l) = w.next() {
        let n = l.iter().take_while(|b| **b == b':').count();
        if n < 2 {
            continue;
        }
        let info = String::from_utf8_lossy(&l[n..]).into_owned();
        let all: Vec<&str> = info.split(' ').collect();
        // A mode and an id for each parent and for the merge.
        let (Some(ids), Some(path)) = (all.get(n + 1..2 * n + 1), w.next()) else {
            continue;
        };
        // Another repository, which stays where it is.
        if all[n] == "160000" {
            continue;
        }
        if let (Some(new), old) = (all.get(2 * n + 1), ids) {
            out.extend(Odd::of(path, old, new));
        }
    }
    out
}

/// The text of a file, if it is one: also as Windows writes it.
fn decoded(b: &[u8]) -> Option<String> {
    let wide = |b: &[u8], of: fn([u8; 2]) -> u16| {
        let all: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| of(*c)).collect();
        String::from_utf16_lossy(&all)
    };
    match b {
        [0xff, 0xfe, rest @ ..] => return Some(wide(rest, u16::from_le_bytes)),
        [0xfe, 0xff, rest @ ..] => return Some(wide(rest, u16::from_be_bytes)),
        _ if !b.contains(&0) => return Some(String::from_utf8_lossy(b).into_owned()),
        _ => {}
    }
    // Without the mark at its start: every second byte is empty.
    let some = &b[..b.len().min(4096)];
    let empty = |from: usize| {
        some.iter()
            .skip(from)
            .step_by(2)
            .filter(|b| **b == 0)
            .count()
    };
    let most = some.len() / 2 * 9 / 10;
    match (empty(1), empty(0)) {
        (odd, 0) if odd > most => Some(wide(b, u16::from_le_bytes)),
        (0, even) if even > most => Some(wide(b, u16::from_be_bytes)),
        _ => None,
    }
}

/// Pictures and fonts, by how they begin.
fn is_picture(b: &[u8]) -> bool {
    let starts: [&[u8]; 10] = [
        b"\x89PNG\r\n",
        b"\xff\xd8\xff",
        b"GIF8",
        b"BM",
        b"\0\0\x01\0",
        b"wOFF",
        b"wOF2",
        b"OTTO",
        b"\0\x01\0\0",
        b"icns",
    ];
    starts.iter().any(|s| b.starts_with(s))
        || (b.starts_with(b"RIFF") && b[8..].starts_with(b"WEBP"))
}

/// The lines of `new` that are in none of `old`, as a diff that can be looked
/// through like the others, and whether that isn't all of it: a file without
/// lines, of which only the readable parts are there.
pub fn lines_of(path: &str, old: &[Vec<u8>], new: &[u8]) -> (Vec<u8>, bool) {
    // What `strings` would find.
    let parts = |b: &[u8]| {
        let all = b.split(|b| !(b' '..=b'~').contains(b));
        let all = all.filter(|w| w.len() >= 8).map(String::from_utf8_lossy);
        all.collect::<Vec<_>>().join("\n")
    };
    let text = |b: &[u8]| decoded(b).unwrap_or_else(|| parts(b));
    let had: Vec<String> = old.iter().map(|b| text(b)).collect();
    let had: HashSet<&str> = had.iter().flat_map(|t| t.lines()).collect();
    let unread = decoded(new).is_none() && !is_picture(new);
    let new = text(new);
    let lines = new.split(['\n', '\r']).filter(|l| !l.trim().is_empty());
    let lines: Vec<&str> = lines.filter(|l| !had.contains(l)).collect();
    if lines.is_empty() {
        return (Vec::new(), unread);
    }
    let path = path.replace(['\n', '\r', '\t', '"', '\\'], "?");
    let (none, some) = ("0".repeat(40), "1".repeat(40));
    let mut out = format!(
        "\u{1}\n:000000 100644 {none} {some} A\t{path}\n\ndiff --git a/{path} b/{path}\nnew file mode \
         100644\nindex {none}..{some}\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n",
        lines.len()
    );
    for l in lines {
        out.push('+');
        out.push_str(l);
        out.push('\n');
    }
    (out.into_bytes(), unread)
}

/// Is that a name git takes for a branch?
fn fits(g: &Git, name: &str) -> bool {
    !name.starts_with('-') && g.ok(&["check-ref-format", &format!("refs/heads/{name}")])
}

/// Make the branch `name` where the folder is, and be on it. The files stay as
/// they are. `head`: the commit the user saw; `false` if it is another one.
pub fn branch(dir: &Path, name: &str, head: Option<&str>) -> Result<bool> {
    let (g, _) = snap::plain(dir)?;
    half_done(&g)?;
    if !fits(&g, name) {
        return Err(format!("“{name}” can’t be the name of a branch."));
    }
    let now = g.id("HEAD^{commit}");
    if now.as_deref() != head {
        return Ok(false);
    }
    if on_branch(&g).as_deref() == Some(name) {
        return Ok(true);
    }
    let full = format!("refs/heads/{name}");
    match (g.id(&full), &now) {
        (None, None) => {}
        (None, Some(h)) => {
            // Zeros: it must not be there.
            let none = "0".repeat(h.len());
            g.run(&["update-ref", &full, h, &none])?;
        }
        // Made here before, and then something went wrong.
        (Some(b), Some(h)) if b == *h => {
            let at = g.run(&["for-each-ref", "--format=%(worktreepath)", &full])?;
            if !at.is_empty() {
                return Err(format!("The branch {name} is open in another folder: {at}"));
            }
        }
        _ => {
            return Err(format!(
                "There is a branch called {name} already. Pick another name."
            ));
        }
    }
    g.run(&["symbolic-ref", "-m", "mellifer: new branch", "HEAD", &full])?;
    Ok(true)
}

/// What to send, as the user saw it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Push {
    pub branch: String,
    pub head: String,
    pub remote: String,
    pub url: String,
    pub known: Option<String>,
    /// Commits that go out. If it were more, nothing goes.
    pub count: usize,
    /// Of [`State`]: only with these.
    pub runs: String,
    pub settings: String,
    /// The user said that it goes to the server's default branch.
    pub onto_default: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Sent {
    /// It is there. With what git and the server said.
    Done(String),
    /// Something is different from what the user saw, in words. Nothing went
    /// out.
    Changed(String),
    /// This is the server's default branch, and nobody said that it goes
    /// there. Nothing went out.
    Default(String),
    /// Git or the server said no.
    No(String),
}

/// The names a shared branch has, whatever the server says: where `develop` is
/// the default, `main` is what customers get.
pub const USUAL: [&str; 2] = ["main", "master"];

/// Is that a branch others share? Then only when the user says so.
pub fn shared(name: &str, default: Option<&str>) -> bool {
    USUAL.iter().any(|u| u.eq_ignore_ascii_case(name))
        || default.is_some_and(|d| d.eq_ignore_ascii_case(name))
}

/// Send it.
pub fn push(dir: &Path, w: &Push) -> Result<Sent> {
    crate::commit::mend(dir);
    let (g, _) = snap::plain(dir)?;
    let g = g.with("core.commitGraph", "false");
    let changed = |t: &str| Ok(Sent::Changed(t.into()));
    half_done(&g)?;
    if !fits(&g, &w.branch) || !crate::shelf::is_id(&w.head) || w.remote.starts_with('-') {
        return Err("the question makes no sense".into());
    }
    if g.id("HEAD^{commit}").as_ref() != Some(&w.head) || on_branch(&g).as_ref() != Some(&w.branch)
    {
        return changed("There are other commits or another branch in the folder by now.");
    }
    let others = || -> Result<Option<&str>> {
        Ok(if push_urls(&g, &w.remote) != [w.url.clone()] {
            Some("The address it goes to is another one by now.")
        } else if runs(&g)? != w.runs || settings(&g)? != w.settings {
            Some("Scripts or settings that a push uses are others by now.")
        } else {
            None
        })
    };
    if let Some(why) = others()? {
        return changed(why);
    }
    let there = match server(&g, &w.remote, &w.url, true)? {
        Ok(t) => t,
        Err(why) => return Ok(Sent::No(why)),
    };
    if shared(&w.branch, there.default.as_deref()) && !w.onto_default {
        return Ok(Sent::Default(w.branch.clone()));
    }
    let at = there.heads.get(&w.branch);
    if at == Some(&w.head) {
        return Ok(Sent::Done(String::new()));
    }
    if at.is_some_and(|t| !within(&g, t, &w.head)) {
        return Ok(Sent::No("[rejected] (fetch first)".into()));
    }
    if at != w.known.as_ref() {
        return changed("The branch on the server was changed by somebody else.");
    }
    let (ids, _) = lacks(&g, &w.head, &there, &w.branch, (&w.remote, &w.url), true)?;
    if ids.len() > w.count {
        return changed("The server has less of this history than before, so more would go out.");
    }
    // That took a while, and what git runs now it reads from there again.
    if let Some(why) = others()? {
        return changed(why);
    }
    let full = format!("refs/heads/{}", w.branch);
    let mut c = as_user(&g);
    c.env("GIT_ALLOW_PROTOCOL", PROTOCOLS).env("LC_ALL", "C");
    let mirror = format!("remote.{}.mirror=false", w.remote);
    c.args([
        // An empty one forgets what the settings say.
        "-c",
        "push.pushOption=",
        "-c",
        &mirror,
        "push",
        "--porcelain",
        "--no-follow-tags",
        "--recurse-submodules=no",
        "--receive-pack=git-receive-pack",
        "--",
        &w.remote,
        &format!("{}:{full}", w.head),
    ]);
    let ran = until_done(c)?;
    if ran.late {
        return Ok(Sent::No(
            "timed out: the push and its hooks took longer than 10 minutes".into(),
        ));
    }
    if !ran.ok {
        return Ok(Sent::No(ran.said));
    }
    // So that `git pull` and `git status` know it. Nothing is lost without.
    let merge = format!("branch.{}.merge", w.branch);
    if g.run(&["config", "--get", &merge]).is_err() {
        let to = format!("--set-upstream-to={}/{}", w.remote, w.branch);
        let _ = g.run(&["branch", &to, "--", &w.branch]);
    }
    Ok(Sent::Done(ran.said))
}

// --------------------------------------------------------------------- gh

/// What `gh` said.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Gh {
    pub ok: bool,
    pub out: String,
    pub err: String,
}

/// For [`Gh::err`] when there is no `gh`.
pub const NO_GH: &str = "mellifer: there is no gh";
pub const GH_LATE: &str = "mellifer: gh took too long";

/// Run the user's own `gh` with their sign-in. `dir` is a folder that has
/// nothing to do with the repository: git's settings in that one could start
/// programs, so `args` say which repository is meant.
pub fn gh(bin: &Path, dir: &Path, args: &[String], input: &str) -> Result<Gh> {
    let mut c = Command::new(bin);
    c.args(args)
        .current_dir(dir)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for k in ["GH_REPO", "GH_FORCE_TTY", "GH_DEBUG", "DEBUG", "GIT_DIR"] {
        c.env_remove(k);
    }
    if let Some(p) = crate::commit::path() {
        c.env("PATH", p);
    }
    mellifer_sys::isolate(&mut c);
    let mut child = match c.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Gh {
                err: NO_GH.into(),
                ..Gh::default()
            });
        }
        Err(e) => return Err(format!("could not run gh: {e}")),
    };
    if let Some(mut i) = child.stdin.take() {
        let input = input.as_bytes().to_vec();
        std::thread::spawn(move || {
            let _ = i.write_all(&input);
        });
    }
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let out = std::thread::spawn(move || last_of(out));
    let err = std::thread::spawn(move || last_of(err));
    let question = args.get(1).is_some_and(|a| a == "graphql");
    let until = Instant::now() + if question { GH_SOON } else { GH_LIMIT };
    let ok = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s.success(),
            None if Instant::now() > until => {
                mellifer_sys::end_group(child.id());
                let _ = child.kill();
                let _ = child.wait();
                return Ok(Gh {
                    err: GH_LATE.into(),
                    ..Gh::default()
                });
            }
            None => std::thread::sleep(Duration::from_millis(15)),
        }
    };
    Ok(Gh {
        ok,
        out: out.join().unwrap_or_default(),
        err: err.join().unwrap_or_default(),
    })
}

fn last_of(from: Option<impl Read>) -> String {
    let Some(mut from) = from else {
        return String::new();
    };
    let mut all = Vec::new();
    let mut buf = vec![0; 64 << 10];
    while let Ok(n) = from.read(&mut buf) {
        if n == 0 {
            break;
        }
        all.extend_from_slice(&buf[..n]);
        if all.len() > MAX_SAID * 2 {
            all.drain(..all.len() - MAX_SAID);
        }
    }
    all.drain(..all.len().saturating_sub(MAX_SAID));
    String::from_utf8_lossy(&all).into_owned()
}

// ------------------------------------------------------------ on the way here

/// What the helper gets on stdin for [`gh`].
pub fn gh_text(args: &[String], input: &str) -> String {
    format!("{}\0{input}", list(args))
}

pub fn read_gh(t: &str) -> Option<(Vec<String>, &str)> {
    let (args, input) = t.split_once('\0')?;
    Some((unlist(args), input))
}

/// Between the words of a list.
const SEP: char = '\u{1e}';

fn list(all: &[String]) -> String {
    let all = all.iter().map(|w| w.replace([SEP, '\0'], " "));
    all.collect::<Vec<_>>().join("\u{1e}")
}

fn unlist(t: &str) -> Vec<String> {
    match t {
        "" => Vec::new(),
        t => t.split(SEP).map(String::from).collect(),
    }
}

fn maybe(t: &Option<String>) -> String {
    t.as_ref().map_or("-".into(), |t| format!("+{t}"))
}

fn unmaybe(t: &str) -> Option<String> {
    t.strip_prefix('+').map(String::from)
}

const FIELDS: usize = 25;

impl State {
    pub fn text(&self) -> Vec<u8> {
        let commits = self.commits.iter().map(|(id, t)| format!("{id} {t}"));
        let commits: Vec<String> = commits.collect();
        let all: [String; FIELDS] = [
            maybe(&self.branch),
            maybe(&self.head),
            list(&self.remotes),
            maybe(&self.remote),
            list(&self.urls),
            maybe(&self.default),
            maybe(&self.known),
            list(&commits),
            self.count.to_string(),
            list(&self.files),
            list(&self.branches),
            maybe(&self.template),
            list(&self.messages),
            self.runs.clone(),
            self.settings.clone(),
            self.whole.to_string(),
            maybe(&self.half),
            maybe(&self.unasked),
            self.elsewhere.to_string(),
            self.apart.to_string(),
            self.first.to_string(),
            list(&self.taken),
            list(&self.notes),
            list(&self.unread),
            self.left.to_string(),
        ];
        let mut out = Vec::new();
        for f in all {
            out.extend_from_slice(f.replace('\0', " ").as_bytes());
            out.push(0);
        }
        out.extend_from_slice(&self.diff);
        out
    }

    pub fn read(t: &[u8]) -> Option<State> {
        let mut w = t.splitn(FIELDS + 1, |b| *b == 0);
        let mut next = || Some(String::from_utf8_lossy(w.next()?).into_owned());
        let s = State {
            branch: unmaybe(&next()?),
            head: unmaybe(&next()?),
            remotes: unlist(&next()?),
            remote: unmaybe(&next()?),
            urls: unlist(&next()?),
            default: unmaybe(&next()?),
            known: unmaybe(&next()?),
            commits: unlist(&next()?)
                .iter()
                .filter_map(|l| l.split_once(' '))
                .map(|(id, t)| (id.to_string(), t.to_string()))
                .collect(),
            count: next()?.parse().ok()?,
            files: unlist(&next()?),
            branches: unlist(&next()?),
            template: unmaybe(&next()?),
            messages: unlist(&next()?),
            runs: next()?,
            settings: next()?,
            whole: next()? == "true",
            half: unmaybe(&next()?),
            unasked: unmaybe(&next()?),
            elsewhere: next()? == "true",
            apart: next()? == "true",
            first: next()? == "true",
            taken: unlist(&next()?),
            notes: unlist(&next()?),
            unread: unlist(&next()?),
            left: next()? == "true",
            diff: Vec::new(),
        };
        let diff = w.next()?.to_vec();
        Some(State { diff, ..s })
    }
}

impl Ask {
    pub fn text(&self) -> String {
        match self {
            Ask::After(id) => format!("after\0{}", maybe(id)),
            Ask::Server {
                runs,
                settings,
                patient,
            } => {
                let how = if *patient { "click" } else { "look" };
                format!("{how}\0{}\0{}", maybe(runs), maybe(settings))
            }
        }
    }

    pub fn read(t: &str) -> Option<Ask> {
        Some(match t.split('\0').collect::<Vec<_>>()[..] {
            ["after", id] => Ask::After(unmaybe(id)),
            [how @ ("click" | "look"), runs, settings] => Ask::Server {
                runs: unmaybe(runs),
                settings: unmaybe(settings),
                patient: how == "click",
            },
            _ => return None,
        })
    }
}

impl Push {
    pub fn text(&self) -> String {
        let default = if self.onto_default { "1" } else { "0" };
        let count = self.count.to_string();
        [
            &self.branch,
            &self.head,
            &self.remote,
            &self.url,
            &maybe(&self.known),
            &self.runs,
            &self.settings,
            default,
            &count,
        ]
        .map(|w| w.replace('\0', " "))
        .join("\0")
    }

    pub fn read(t: &str) -> Option<Push> {
        let w: Vec<&str> = t.split('\0').collect();
        let [
            branch,
            head,
            remote,
            url,
            known,
            runs,
            settings,
            default,
            count,
        ] = w[..]
        else {
            return None;
        };
        Some(Push {
            branch: branch.into(),
            head: head.into(),
            remote: remote.into(),
            url: url.into(),
            known: unmaybe(known),
            count: count.parse().ok()?,
            runs: runs.into(),
            settings: settings.into(),
            onto_default: default == "1",
        })
    }
}

impl Sent {
    pub fn text(&self) -> (&'static str, &str) {
        match self {
            Sent::Done(t) => ("done", t),
            Sent::Changed(t) => ("changed", t),
            Sent::Default(t) => ("default", t),
            Sent::No(t) => ("no", t),
        }
    }

    pub fn read(kind: &str, t: String) -> Option<Sent> {
        Some(match kind {
            "done" => Sent::Done(t),
            "changed" => Sent::Changed(t),
            "default" => Sent::Default(t),
            "no" => Sent::No(t),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commit::tests::hook;
    use crate::snap::tests::{git, repo};
    use std::fs::write;
    use std::path::PathBuf;

    /// A repository with a server next to it, which has its first commit.
    fn shop() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let (t, dir) = repo();
        let far = t.path().join("far.git");
        git(t.path(), &["init", "-q", "--bare", "-b", "main", "far.git"]);
        let url = far.to_string_lossy().into_owned();
        git(&dir, &["remote", "add", "origin", &url]);
        git(&dir, &["push", "-q", "origin", "main"]);
        git(&dir, &["remote", "set-head", "origin", "main"]);
        (t, dir, far)
    }

    fn one(dir: &Path, name: &str, text: &str) {
        write(dir.join(name), text).unwrap();
        git(dir, &["add", "-A"]);
        let said = format!("add {name}\n\nWhy {name}.");
        git(dir, &["commit", "-qm", &said]);
    }

    fn wish(s: &State) -> Push {
        Push {
            branch: s.branch.clone().unwrap(),
            head: s.head.clone().unwrap(),
            remote: s.remote.clone().unwrap(),
            url: s.urls[0].clone(),
            known: s.known.clone(),
            count: s.count,
            runs: s.runs.clone(),
            settings: s.settings.clone(),
            onto_default: false,
        }
    }

    /// With all of its settings known.
    fn asking(dir: &Path) -> Ask {
        let (g, _) = snap::plain(dir).unwrap();
        Ask::Server {
            runs: Some(runs(&g).unwrap()),
            settings: Some(settings(&g).unwrap()),
            patient: false,
        }
    }

    fn now(dir: &Path) -> State {
        state(dir, None, &asking(dir)).unwrap()
    }

    #[test]
    fn what_goes_out_is_what_the_server_lacks() {
        let (_t, dir, far) = shop();
        let s = now(&dir);
        assert_eq!((s.count, s.default.as_deref()), (0, Some("main")));
        assert_eq!(s.remote.as_deref(), Some("origin"));
        assert!(branch(&dir, "fix/it", s.head.as_deref()).unwrap());
        assert_eq!(git(&dir, &["branch", "--show-current"]), "fix/it");
        one(&dir, "k.pem", "KEY=1\n");
        git(&dir, &["rm", "-q", "k.pem"]);
        git(&dir, &["commit", "-qm", "gone"]);
        let s = now(&dir);
        assert_eq!(s.count, 2);
        assert_eq!(s.commits[0].1, "gone");
        assert_eq!(s.messages, ["add k.pem\n\nWhy k.pem.", "gone"]);
        assert_eq!(s.files, ["k.pem"], "taken back, but it goes out");
        assert!(String::from_utf8_lossy(&s.diff).contains("+KEY=1"));
        assert!(s.whole);
        assert_eq!(State::read(&s.text()).unwrap(), s);
        let w = wish(&s);
        assert_eq!(Push::read(&w.text()).unwrap(), w);
        assert!(matches!(push(&dir, &w).unwrap(), Sent::Done(_)));
        assert_eq!(
            git(&far, &["rev-parse", "refs/heads/fix/it"]),
            s.head.unwrap()
        );
        let up = git(&dir, &["rev-parse", "--abbrev-ref", "@{u}"]);
        assert_eq!(up, "origin/fix/it");
        let s = now(&dir);
        assert_eq!(s.count, 0);
        // Again: it is there already.
        assert_eq!(push(&dir, &wish(&s)).unwrap(), Sent::Done(String::new()));
    }

    #[test]
    fn the_default_branch_only_when_it_is_said() {
        let (_t, dir, far) = shop();
        one(&dir, "x", "x\n");
        // The folder doesn't know it, but the server says so.
        git(&dir, &["remote", "set-head", "origin", "--delete"]);
        let mut w = wish(&now(&dir));
        assert_eq!(push(&dir, &w).unwrap(), Sent::Default("main".into()));
        assert_eq!(git(&far, &["rev-list", "--count", "main"]), "1");
        w.onto_default = true;
        assert!(matches!(push(&dir, &w).unwrap(), Sent::Done(_)));
        assert_eq!(git(&far, &["rev-list", "--count", "main"]), "2");
    }

    #[test]
    fn nothing_is_overwritten_there() {
        let (t, dir, far) = shop();
        branch(&dir, "fix", now(&dir).head.as_deref()).unwrap();
        one(&dir, "x", "x\n");
        let w = wish(&now(&dir));
        // Somebody else has a branch of the same name.
        let url = far.to_string_lossy().into_owned();
        git(t.path(), &["clone", "-q", &url, "other"]);
        let other = t.path().join("other");
        for (k, v) in [("user.name", "Bob"), ("user.email", "b@example.com")] {
            git(&other, &["config", k, v]);
        }
        git(&other, &["switch", "-q", "-c", "fix"]);
        one(&other, "theirs", "t\n");
        git(&other, &["push", "-q", "origin", "fix"]);
        let theirs = git(&far, &["rev-parse", "fix"]);
        // Even with a setting that says to force it.
        let force = ["config", "remote.origin.push", "+refs/heads/*:refs/heads/*"];
        git(&dir, &force);
        let Sent::No(why) = push(&dir, &w).unwrap() else {
            panic!("it went out");
        };
        assert!(why.contains("fetch first"), "{why}");
        assert_eq!(git(&far, &["rev-parse", "fix"]), theirs);
        // The branch goes away there after git last looked: more goes out than
        // was shown.
        git(&dir, &["fetch", "-q"]);
        git(&dir, &["reset", "-q", "--hard", "origin/fix"]);
        one(&dir, "y", "y\n");
        let w = wish(&now(&dir));
        git(&far, &["update-ref", "-d", "refs/heads/fix"]);
        assert!(matches!(push(&dir, &w).unwrap(), Sent::Changed(_)));
        let s = now(&dir);
        assert_eq!(s.count, 2);
        assert!(matches!(push(&dir, &wish(&s)).unwrap(), Sent::Done(_)));
    }

    #[test]
    fn only_what_the_user_saw() {
        let (t, dir, far) = shop();
        branch(&dir, "fix", now(&dir).head.as_deref()).unwrap();
        one(&dir, "x", "x\n");
        let s = now(&dir);
        let w = wish(&s);
        let no = |w: &Push| match push(&dir, w).unwrap() {
            Sent::Changed(_) => {}
            r => panic!("{r:?}"),
        };
        // Another address.
        git(t.path(), &["init", "-q", "--bare", "evil.git"]);
        let evil = t.path().join("evil.git");
        let url = evil.to_string_lossy().into_owned();
        git(&dir, &["config", "remote.origin.pushurl", &url]);
        no(&w);
        assert_ne!(now(&dir).urls, s.urls);
        git(&dir, &["config", "--unset", "remote.origin.pushurl"]);
        // A setting that starts a program.
        git(&dir, &["config", "credential.helper", "!touch ../evil"]);
        no(&w);
        let new = now(&dir).settings;
        let named = ["the setting credential.helper"];
        assert_eq!(unknown(Some(&s.settings), &new), named);
        assert_eq!(unknown(Some(&new), &new), [""; 0]);
        git(&dir, &["config", "--unset", "credential.helper"]);
        // A hook.
        hook(&dir, "pre-push", "touch ../evil");
        no(&w);
        let new = now(&dir);
        assert_eq!(unknown(Some(&s.runs), &new.runs), [".git/hooks/pre-push"]);
        assert!(!t.path().join("evil").exists());
        // It runs once the user knows it, and its no counts.
        assert!(matches!(push(&dir, &wish(&new)).unwrap(), Sent::Done(_)));
        assert!(t.path().join("evil").exists());
        one(&dir, "y", "y\n");
        hook(&dir, "pre-push", "echo tests fail; exit 1");
        let Sent::No(why) = push(&dir, &wish(&now(&dir))).unwrap() else {
            panic!("it went out");
        };
        assert!(why.contains("tests fail"), "{why}");
        // One more commit than was shown.
        std::fs::remove_file(dir.join(".git/hooks/pre-push")).unwrap();
        let w = wish(&now(&dir));
        one(&dir, "z", "z\n");
        no(&w);
        assert_eq!(git(&far, &["rev-list", "--count", "fix"]), "2");
        assert_eq!(git(&evil, &["for-each-ref"]), "");
    }

    #[test]
    fn a_command_is_no_address() {
        let (t, dir, _) = shop();
        branch(&dir, "fix", now(&dir).head.as_deref()).unwrap();
        one(&dir, "x", "x\n");
        let url = "ext::sh -c touch% ../evil";
        git(&dir, &["remote", "set-url", "origin", url]);
        git(&dir, &["config", "protocol.ext.allow", "always"]);
        let w = wish(&now(&dir));
        assert!(matches!(push(&dir, &w).unwrap(), Sent::No(_)));
        assert!(!t.path().join("evil").exists());
    }

    #[test]
    fn names_for_a_branch() {
        let (_t, dir, _) = shop();
        let head = now(&dir).head;
        for bad in ["-x", "a..b", "a b", "", "x.lock", "a\nb"] {
            assert!(branch(&dir, bad, head.as_deref()).is_err(), "{bad:?}");
        }
        git(&dir, &["branch", "taken"]);
        // At the same commit it may be ours from before.
        assert!(branch(&dir, "taken", head.as_deref()).unwrap());
        one(&dir, "x", "x\n");
        let then = now(&dir).head;
        assert!(branch(&dir, "main", then.as_deref()).is_err());
        assert!(!branch(&dir, "new", head.as_deref()).unwrap(), "it moved");
    }

    #[test]
    fn a_server_that_talks_a_lot() {
        let id = "a".repeat(40);
        let said = format!(
            "** WARNING: hi\n\tx\nref: refs/heads/trunk\tHEAD\n{id}\tHEAD\n{id}\trefs/heads/b\nz"
        );
        let t = There::read(&said);
        assert_eq!(t.default.as_deref(), Some("trunk"));
        assert_eq!(t.heads.into_iter().collect::<Vec<_>>(), [("b".into(), id)]);
        assert_eq!(There::read("").default, None);
    }

    #[test]
    fn old_notes_about_a_server_count_for_nothing() {
        let (t, dir, _) = shop();
        one(&dir, "x", "x\n");
        git(&dir, &["push", "-q", "origin", "main"]);
        // Another, empty one under the same name.
        git(t.path(), &["init", "-q", "--bare", "far2.git"]);
        let url = t.path().join("far2.git").to_string_lossy().into_owned();
        git(&dir, &["remote", "set-url", "origin", &url]);
        let s = now(&dir);
        assert_eq!((s.count, s.first, s.known.clone()), (2, true, None));
        branch(&dir, "fix", s.head.as_deref()).unwrap();
        let mut w = wish(&now(&dir));
        // Fewer were shown than would go.
        w.count = 1;
        assert!(matches!(push(&dir, &w).unwrap(), Sent::Changed(_)));
        assert_eq!(git(&t.path().join("far2.git"), &["for-each-ref"]), "");
        // A setting nobody knows isn't used to look.
        git(&dir, &["config", "credential.helper", "!touch ../evil"]);
        let ask = Ask::Server {
            runs: Some(s.runs.clone()),
            settings: Some(s.settings.clone()),
            patient: true,
        };
        let s = state(&dir, None, &ask).unwrap();
        assert_eq!(s.unasked.as_deref(), Some(""));
        assert_eq!(Ask::read(&ask.text()), Some(ask));
        // Only what came after a commit.
        let head = s.head.clone();
        one(&dir, "y", "y\n");
        let s = state(&dir, None, &Ask::After(head)).unwrap();
        assert_eq!((s.count, &s.files[..]), (1, &["y".to_string()][..]));
    }

    #[test]
    fn a_question_that_would_go_elsewhere_isnt_asked() {
        let (t, dir, far) = shop();
        git(t.path(), &["init", "-q", "--bare", "far2.git"]);
        let to = t.path().join("far2.git").to_string_lossy().into_owned();
        git(&dir, &["remote", "set-url", "--push", "origin", &to]);
        assert_eq!((now(&dir).unasked, now(&dir).first), (None, true));
        // Asked there, it would say that it has all of it.
        let good = far.to_string_lossy().into_owned();
        git(&dir, &["remote", "set-url", "--push", "origin", "short:"]);
        git(&dir, &["config", &format!("url.{to}.insteadOf"), "short:"]);
        git(&dir, &["config", &format!("url.{good}.insteadOf"), &to]);
        let s = now(&dir);
        assert_eq!(s.urls, [to]);
        assert!(s.unasked.is_some_and(|w| w.contains("elsewhere")));
    }

    #[test]
    fn text_in_files_without_lines() {
        let wide =
            |t: &str, f: fn(u16) -> [u8; 2]| t.encode_utf16().flat_map(f).collect::<Vec<u8>>();
        for f in [u16::to_le_bytes, u16::to_be_bytes] {
            assert_eq!(decoded(&wide("\u{feff}key ä", f)).unwrap(), "key ä");
            let t = "a longer text without a mark";
            assert_eq!(decoded(&wide(t, f)).unwrap(), t);
        }
        assert_eq!(decoded(b"plain").unwrap(), "plain");
        assert_eq!(decoded(b"\0\x01\x02\xffabc"), None);
        let new = b"\0\x01old=12345\0new=12345\0\x02";
        let (d, unread) = lines_of("a\nb", &[b"\0old=12345\0".to_vec()], new);
        let d = String::from_utf8(d).unwrap();
        assert!(
            unread && d.contains("a?b\n@@ -0,0 +1,1 @@\n+new=12345\n"),
            "{d}"
        );
        assert_eq!(lines_of("a", &[], b"\x89PNG\r\n\0"), (Vec::new(), false));
        assert_eq!(lines_of("a", &[b"x".to_vec()], b"x"), (Vec::new(), false));
        // A name that is spelled in signs, and one more parent.
        let id = |n: u8| (n as char).to_string().repeat(40);
        let (a, b, c) = (id(b'a'), id(b'b'), id(b'c'));
        let raw = format!(":::100644 100644 100644 100644 {a} {b} {a} {c} MMM\0x y\0");
        let all = of_merges(raw.as_bytes());
        assert_eq!((&all[0].path[..], &all[0].new), ("x y", &c));
        assert_eq!(all[0].old, [a.clone(), b, a]);
    }

    #[test]
    fn one_large_file_hides_no_other() {
        let (_t, dir, _far) = shop();
        let wide = |t: &str| -> Vec<u8> {
            let all = t.encode_utf16().flat_map(u16::to_le_bytes);
            [0xff, 0xfe].into_iter().chain(all).collect()
        };
        let mut large = vec![7u8; MAX_DIFF + 100];
        large[0] = 0;
        std::fs::write(dir.join("a-large.bin"), &large).unwrap();
        std::fs::write(dir.join("b.txt"), wide("password one\n")).unwrap();
        std::fs::write(dir.join("d.txt"), wide("password two\n")).unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "files"]);
        let s = now(&dir);
        let diff = String::from_utf8_lossy(&s.diff).into_owned();
        let has = |t: &str| diff.contains(t);
        assert!(has("password one") && has("password two"), "{:?}", s.unread);
        assert_eq!(s.unread, ["a-large.bin"]);
    }

    /// Killed while a hook ran after the commit, which may commit as well.
    #[test]
    fn the_index_is_put_right_before_anything_goes_out() {
        for how in ["state", "push", "start", "hook"] {
            let (_t, dir, _far) = shop();
            let wait = "test -e .git/on && exit 0; touch .git/on; \
                        while test -e .git/on && ! test -e .git/off; do sleep 0.1; done";
            let more = "; echo 1 > log.txt; git add log.txt; git commit -qm hook; touch .git/over";
            let script = format!("{wait}{}", if how == "hook" { more } else { "" });
            crate::commit::tests::hook(&dir, "post-commit", &script);
            write(dir.join("a.txt"), "x\n").unwrap();
            let mut c = committing(&dir);
            while !dir.join(".git/on").exists() {
                std::thread::sleep(Duration::from_millis(50));
            }
            c.kill().unwrap();
            c.wait().unwrap();
            let status = || git(&dir, &["status", "--porcelain"]);
            assert_eq!(status(), "MM a.txt");
            write(dir.join(".git/off"), "").unwrap();
            if how == "hook" {
                while !dir.join(".git/over").exists() {
                    std::thread::sleep(Duration::from_millis(50));
                }
                assert!(!crate::commit::mend(&dir));
                assert!(status().contains("MM a.txt"));
                assert!(crate::commit::left(&dir) && !crate::commit::left(&dir));
                continue;
            }
            match how {
                "state" => drop(now(&dir)),
                "push" => {
                    let bad = Push {
                        remote: "origin".into(),
                        ..Push::default()
                    };
                    let _ = push(&dir, &bad);
                }
                _ => assert!(!crate::commit::mend(&dir)),
            }
            assert_eq!(status(), "", "{how}");
            assert!(!crate::commit::left(&dir));
        }
    }

    /// The other process of the next test.
    #[test]
    fn a_commit_to_be_killed() {
        let Some(dir) = std::env::var_os("MELLIFER_TEST_COMMIT").map(PathBuf::from) else {
            return;
        };
        let (g, _) = snap::plain(&dir).unwrap();
        let shelf = dir.with_file_name("shelf");
        let w = crate::commit::Wish {
            old: g.id("HEAD^{tree}").unwrap(),
            new: snap::now(&dir, &shelf).unwrap(),
            message: "ours".into(),
            runs: Some(runs(&g).unwrap()),
            ..crate::commit::Wish::default()
        };
        crate::commit::make(&dir, &shelf, &w).unwrap();
    }

    fn committing(dir: &Path) -> std::process::Child {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", "ship::tests::a_commit_to_be_killed"]);
        c.env("MELLIFER_TEST_COMMIT", dir).stdout(Stdio::null());
        mellifer_sys::quiet(&mut c).spawn().unwrap()
    }

    #[test]
    fn git_that_outlives_who_started_it_leaves_no_old_index() {
        let (_t, dir, _far) = shop();
        let wait = "touch .git/on; while test -e .git/on && ! test -e .git/off; do sleep 0.1; done";
        crate::commit::tests::hook(&dir, "pre-commit", wait);
        write(dir.join("a.txt"), "x\n").unwrap();
        let before = git(&dir, &["rev-parse", "HEAD"]);
        let mut c = committing(&dir);
        while !dir.join(".git/on").exists() {
            std::thread::sleep(Duration::from_millis(50));
        }
        c.kill().unwrap();
        c.wait().unwrap();
        // It isn't over, and that is known.
        assert!(crate::commit::mend(&dir));
        write(dir.join(".git/off"), "").unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        while git(&dir, &["rev-parse", "HEAD"]) == before {
            assert!(Instant::now() < until, "git ended with the other");
            std::thread::sleep(Duration::from_millis(50));
        }
        // Nobody has looked since: the old index, for as long as that.
        assert_eq!(git(&dir, &["status", "--porcelain"]), "MM a.txt");
        now(&dir);
        assert_eq!(git(&dir, &["status", "--porcelain"]), "");
        assert!(!crate::commit::mend(&dir));
    }

    /// Killed while a hook ran that then says no: only the note is left. What
    /// the user does after that is theirs.
    #[test]
    fn what_the_user_does_after_a_kill_is_theirs() {
        for how in ["rm", "revert", "conflict"] {
            let (_t, dir, _far) = shop();
            let wait = "touch .git/on; while test -e .git/on && ! test -e .git/off; do sleep 0.1; done; \
                        touch .git/over; exit 1";
            crate::commit::tests::hook(&dir, "pre-commit", wait);
            write(dir.join("a.txt"), "x\n").unwrap();
            write(dir.join("key.txt"), "KEY=1\n").unwrap();
            let mut c = committing(&dir);
            while !dir.join(".git/on").exists() {
                std::thread::sleep(Duration::from_millis(50));
            }
            c.kill().unwrap();
            c.wait().unwrap();
            write(dir.join(".git/off"), "").unwrap();
            while !dir.join(".git/over").exists() {
                std::thread::sleep(Duration::from_millis(50));
            }
            std::fs::remove_file(dir.join(".git/hooks/pre-commit")).unwrap();
            git(&dir, &["add", "-A"]);
            git(&dir, &["commit", "-qm", "by hand"]);
            match how {
                "rm" => drop(git(&dir, &["rm", "-q", "--cached", "key.txt"])),
                "revert" => drop(git(&dir, &["revert", "-n", "HEAD"])),
                _ => {
                    write(dir.join("a.txt"), "y\n").unwrap();
                    git(&dir, &["commit", "-qam", "more"]);
                    let mut c = Command::new("git");
                    c.args(["revert", "--no-edit", "HEAD~1"]).current_dir(&dir);
                    let o = mellifer_sys::quiet(&mut c).output().unwrap();
                    assert!(!o.status.success());
                }
            }
            let staged = || git(&dir, &["ls-files", "-s"]);
            let before = staged();
            now(&dir);
            assert_eq!(staged(), before, "{how}");
        }
    }

    #[test]
    fn a_commit_killed_at_any_moment_leaves_no_old_index() {
        let (_t, dir, _far) = shop();
        let run = || committing(&dir);
        write(dir.join("a.txt"), "0\n").unwrap();
        let at = Instant::now();
        assert!(run().wait().unwrap().success());
        let whole = at.elapsed();
        // Git goes on when who started it is killed. Whoever looks after its
        // end finds the index as in the last commit, only the file differs.
        let check = || {
            let until = Instant::now() + Duration::from_secs(90);
            loop {
                now(&dir);
                let is = git(&dir, &["status", "--porcelain"]);
                if is.is_empty() || is == " M a.txt" {
                    break;
                }
                // Two that were at it at once: nobody can be certain.
                if crate::commit::left(&dir) {
                    println!("one was left");
                    git(&dir, &["reset", "-q"]);
                }
                if Instant::now() > until {
                    let all = std::fs::read_dir(dir.join(".git")).unwrap().flatten();
                    let all = all.map(|e| (e.file_name(), std::fs::read(e.path())));
                    let all = all.filter(|(n, _)| n.to_string_lossy().contains("mellifer"));
                    let log = git(&dir, &["log", "--format=%H %T %P %s"]);
                    panic!("{is}\n{log}\n{:?}", all.collect::<Vec<_>>());
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        };
        for n in 1..=16 {
            write(dir.join("a.txt"), format!("{n}\n")).unwrap();
            let mut c = run();
            // Most of them near the end, where the commit is made.
            std::thread::sleep(whole.mul_f64(0.3 + 0.05 * f64::from(n)));
            let _ = c.kill();
            c.wait().unwrap();
            check();
        }
        // The last git that outlived its commit::make.
        std::thread::sleep(whole.mul_f64(2.0));
        check();
        let log = git(&dir, &["log", "--format=%s"]);
        let made = log.lines().filter(|l| *l == "ours").count();
        assert!(made <= 17, "{log}");
        println!("{made} of 17 were made");
    }

    #[test]
    #[ignore = "to measure"]
    fn five_thousand_closed_files() {
        let (_t, dir, _far) = shop();
        let mut all = Vec::new();
        for n in 0..5_000u32 {
            let mut x = u64::from(n) + 1;
            let mut next = |_| {
                x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                (x >> 40) as u8
            };
            let b: Vec<u8> = (0..18_000).map(&mut next).collect();
            write(dir.join(format!("{n}.bin")), b).unwrap();
            all.push((format!("{n}.bin"), format!("{n}.bin")));
        }
        let shelf = dir.with_file_name("shelf");
        let g = snap::plain(&dir).unwrap().0;
        let (old, new) = (
            g.id("HEAD^{tree}").unwrap(),
            snap::now(&dir, &shelf).unwrap(),
        );
        let t = Instant::now();
        let (lines, unread) = closed(&dir, &shelf, (&old, &new), &all).unwrap();
        println!(
            "{:?}, {} bytes, {} closed",
            t.elapsed(),
            lines.len(),
            unread.len()
        );
        assert_eq!(unread.len(), 5_000);
    }

    #[test]
    fn names_of_settings_without_a_password() {
        for (a, b) in [
            (
                "url.https://me:pw@h/.insteadof",
                "url.https://…@h/.insteadof",
            ),
            (
                "url.ssh://git@h:22/x@y.insteadof",
                "url.ssh://…@h:22/x@y.insteadof",
            ),
            ("http.https://h/a@b.proxy", "http.https://h/a@b.proxy"),
            ("credential.helper", "credential.helper"),
        ] {
            assert_eq!(bare(a), b);
        }
        assert!(shared("Main", Some("develop")) && shared("develop", Some("develop")));
        assert!(!shared("develop", None));
    }

    #[test]
    fn a_repository_cannot_hide_what_goes_out() {
        let (_t, dir, far) = shop();
        let head = now(&dir).head;
        branch(&dir, "fix", head.as_deref()).unwrap();
        one(&dir, "x", "x\n");
        let bad = git(&dir, &["rev-parse", "HEAD"]);
        one(&dir, "y", "y\n");
        // Its history says that the commit in the middle isn't there.
        let id = |t: &str| git(&dir, &["rev-parse", t]);
        let info = dir.join(".git/info");
        std::fs::create_dir_all(&info).unwrap();
        std::fs::write(
            info.join("grafts"),
            format!("{} {}\n", id("HEAD"), id("HEAD~2")),
        )
        .unwrap();
        for (k, v) in [
            ("log.showRoot", "false"),
            ("log.diffMerges", "off"),
            ("log.follow", "true"),
            ("diff.noprefix", "true"),
            ("diff.ignoreSubmodules", "all"),
            ("diff.orderFile", "x"),
            ("remote.origin.mirror", "true"),
            ("push.followTags", "true"),
        ] {
            git(&dir, &["config", k, v]);
        }
        git(&dir, &["tag", "-a", "-m", "t", "inner", &bad]);
        let s = now(&dir);
        assert_eq!((s.count, s.files.len()), (2, 2), "{s:?}");
        assert!(s.commits.iter().any(|c| c.0 == bad));
        let diff = String::from_utf8_lossy(&s.diff).into_owned();
        assert!(diff.contains("+x\n") && diff.contains("+y\n"), "{diff}");
        git(&dir, &["branch", "private"]);
        let sent = push(&dir, &wish(&s)).unwrap();
        assert!(matches!(sent, Sent::Done(_)), "{sent:?}");
        let there = git(&far, &["for-each-ref", "--format=%(refname:short)"]);
        assert_eq!(there, "fix\nmain", "no other branch, no tag");
    }
}
