//! From a chat's changes to a merged pull request, with the user's own `git`
//! and `gh`, here or on the project's box.
//!
//! [`plan`] says what would go out, [`go`] does exactly that and nothing if it
//! is different by then, and [`watch`] looks after the pull request as long as
//! somebody may want to know. What git and GitHub say is read by
//! `mellifer_core::ship`; the work in the folder is `mellifer_keep::ship`.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mellifer_core::review::{self as read, holds_secrets};
use mellifer_core::ship::{
    self as rules, AUTO_OFF, AUTO_ON, PR_QUERY, Place, REPO_QUERY, Repo, Service, Why,
};
use mellifer_core::{BoxHost, Id, Project};
use mellifer_keep::commit::NEXT;
use mellifer_keep::link::Trouble;
use mellifer_keep::ship::{self as keep, Ask, Gh, Push, Sent, State};
use mellifer_protocol::review::{CommitParams, Committed, FileState, FlagKind, ReviewOf, Since};
use mellifer_protocol::ship::{
    CheckState, CommitPart, FixParams, GoParams, LookParams, MergeParams, Merging, OutCommit,
    PlanParams, PrPart, PrState, PullRequest, RemarksParams, ShipLook, ShipPlan, Shipped,
    StopParams, Warning,
};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch as signal};

use crate::acts::{self, blocking, on_box, project_of, shown};
use crate::review::{Pinned, hash, pinned};
use crate::{Daemon, Error, Result, box_files, chats, merge as crews, snapshots};

/// What a message waits for, as in "Waiting for …".
const SHIP: &str = "what is being sent from this folder";
/// Logs that go to the agent at once, and letters of all of them.
const LOGS: usize = 5;
const LOG_LETTERS: usize = 12_000;
/// After a push the checks take a moment to begin.
const SOON: Duration = Duration::from_secs(120);

fn said(why: impl Into<String>) -> Error {
    Error::Invalid(why.into())
}

// ------------------------------------------------------------ what is known

#[derive(Default)]
pub(crate) struct Ships {
    /// Taken before the store, never after it.
    all: Mutex<All>,
    changed: signal::Sender<u64>,
    /// The watcher has something new to look after.
    poke: Notify,
}

#[derive(Default)]
struct All {
    read: bool,
    live: HashMap<Id, Live>,
    /// GitHub has had enough questions until then.
    rest: Option<Instant>,
    /// It will have soon.
    slow: bool,
}

#[derive(Default)]
struct Live {
    version: u64,
    pr: Option<PullRequest>,
    changed: i64,
    doing: Option<String>,
    /// A button was pressed whose work isn't done.
    busy: bool,
    asked: i64,
    tried: Option<Instant>,
    looked: Option<Instant>,
    soon: Option<Instant>,
    failures: u32,
    trouble: Option<String>,
    /// The commit whose failed checks went to the agent.
    fixed: Option<String>,
}

fn all(d: &Daemon) -> MutexGuard<'_, All> {
    let mut a = d.inner.ships.all.lock().unwrap_or_else(|p| p.into_inner());
    if !a.read {
        a.read = true;
        for (id, pr, changed) in d.db(|s| s.followed_prs()).unwrap_or_default() {
            let l = a.live.entry(id).or_default();
            (l.pr, l.changed) = (Some(pr), changed);
        }
    }
    a
}

/// Change what is known of a chat, and tell whoever looks.
fn tell(d: &Daemon, id: Id, f: impl FnOnce(&mut Live)) {
    let mut a = all(d);
    let l = a.live.entry(id).or_default();
    f(l);
    // Never one that an app has from before this service started.
    let floor = u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or(0);
    d.inner.ships.changed.send_modify(|v| {
        *v = (*v + 1).max(floor);
        l.version = *v;
    });
}

fn followed(d: &Daemon, id: Id) -> Result<PullRequest> {
    let pr = all(d).live.get(&id).and_then(|l| l.pr.clone());
    pr.ok_or_else(|| said("This chat has no pull request."))
}

/// Shows a step until it is over, also when it goes wrong.
struct Doing<'a>(&'a Daemon, Id);

impl<'a> Doing<'a> {
    fn begin(d: &'a Daemon, id: Id) -> Result<Doing<'a>> {
        let mut had = false;
        tell(d, id, |l| {
            had = l.doing.is_some();
            l.doing.get_or_insert_with(|| "Looking once more".into());
        });
        match had {
            true => Err(said("It is on its way already.")),
            false => Ok(Doing(d, id)),
        }
    }

    fn at(&self, step: String) {
        tell(self.0, self.1, |l| l.doing = Some(step));
    }
}

impl Drop for Doing<'_> {
    fn drop(&mut self) {
        tell(self.0, self.1, |l| l.doing = None);
    }
}

/// Two clicks do one thing.
struct Busy<'a>(&'a Daemon, Id);

impl<'a> Busy<'a> {
    fn begin(d: &'a Daemon, id: Id) -> Result<Busy<'a>> {
        let mut a = all(d);
        let l = a.live.entry(id).or_default();
        if std::mem::replace(&mut l.busy, true) {
            return Err(said("That is being done already."));
        }
        Ok(Busy(d, id))
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        if let Some(l) = all(self.0).live.get_mut(&self.1) {
            l.busy = false;
        }
    }
}

// ------------------------------------------------------------------ asking

type Told<T> = std::result::Result<T, (Why, String)>;

/// Run `gh` where the project is, in a folder that has nothing to do with it.
async fn gh(
    d: &Daemon,
    on: Option<&BoxHost>,
    args: Vec<String>,
    input: String,
) -> std::result::Result<Gh, String> {
    let Some(h) = on else {
        let (bin, home) = (d.inner.cfg.gh_bin.clone(), d.inner.cfg.home.clone());
        return blocking(move || keep::gh(&bin, &home, &args, &input)).await;
    };
    let input = mellifer_keep::review::asked(&keep::gh_text(&args, &input));
    let r = on_box(d, h, vec!["gh".into()], input, |r| {
        let rest = r.rest(17 << 20)?;
        let rest = String::from_utf8_lossy(&rest);
        let (err, out) = rest.split_once('\0').unwrap_or((&rest, ""));
        Ok(Gh {
            ok: r.word(1) == "true",
            out: out.into(),
            err: err.into(),
        })
    });
    r.await.map_err(|t| box_files::words(h, t))
}

fn wrong(host: &str, on: Option<&BoxHost>, err: &str) -> (Why, String) {
    rules::gh_words(err, host, on.map(|h| &h.name[..]))
}

/// Ask GitHub one question.
async fn graphql(
    d: &Daemon,
    on: Option<&BoxHost>,
    host: &str,
    query: &str,
    with: Value,
) -> Told<Value> {
    let args = ["api", "graphql", "--input=-"].map(String::from);
    let mut args = args.to_vec();
    args.push(format!("--hostname={host}"));
    let input = json!({"query": query, "variables": with}).to_string();
    let r = gh(d, on, args, input).await.map_err(|e| (Why::Net, e))?;
    let answer: Value = serde_json::from_str(&r.out).unwrap_or_default();
    if let Some((left, _)) = rules::allowance(&answer) {
        all(d).slow = left < 500;
    }
    if !r.ok || answer["data"].is_null() {
        let why = wrong(host, on, &r.err);
        if why.0 == Why::Limit {
            all(d).rest = Some(Instant::now() + Duration::from_secs(15 * 60));
        }
        return Err(why);
    }
    Ok(answer)
}

fn halves(repo: &str) -> (&str, &str) {
    repo.split_once('/').unwrap_or((repo, ""))
}

/// Which repository that is for the user, and the branch's pull request.
async fn facts(d: &Daemon, on: Option<&BoxHost>, at: &Place, branch: &str) -> Told<Repo> {
    let (owner, name) = halves(&at.repo);
    let with = json!({"owner": owner, "name": name, "branch": branch});
    let r = graphql(d, on, &at.host, REPO_QUERY, with).await?;
    rules::read_repo(&r).ok_or_else(|| wrong(&at.host, on, "not found"))
}

async fn one(
    d: &Daemon,
    on: Option<&BoxHost>,
    host: &str,
    repo: &str,
    number: u64,
) -> Told<PullRequest> {
    let (owner, name) = halves(repo);
    let with = json!({"owner": owner, "name": name, "number": number});
    let r = graphql(d, on, host, PR_QUERY, with).await?;
    rules::read_pr(&r, host).ok_or_else(|| wrong(host, on, "not found"))
}

async fn state(
    d: &Daemon,
    id: Id,
    p: &Project,
    on: Option<&BoxHost>,
    remote: Option<&str>,
    ask: Ask,
) -> std::result::Result<State, String> {
    let s = state_of(d, p, on, remote, ask).await?;
    if s.left {
        acts::tell_untidy(d, id);
    }
    Ok(s)
}

async fn state_of(
    d: &Daemon,
    p: &Project,
    on: Option<&BoxHost>,
    remote: Option<&str>,
    ask: Ask,
) -> std::result::Result<State, String> {
    let remote = remote.map(String::from);
    let Some(h) = on else {
        let dir = PathBuf::from(&p.path);
        return blocking(move || keep::state(&dir, remote.as_deref(), &ask)).await;
    };
    let remote = remote.map_or("-".into(), |r| format!("+{r}"));
    let args = vec!["ship-state".into(), p.path.clone(), remote];
    let ask = mellifer_keep::review::asked(&ask.text());
    let r = on_box(d, h, args, ask, |r| {
        let rest = r.rest(64 << 20)?;
        State::read(&rest).ok_or_else(|| io::Error::other("the box gave no sensible answer"))
    });
    r.await.map_err(|t| box_files::words(h, t))
}

/// To compare with what the server has: with the scripts and settings that the
/// user knows, and no others.
async fn asking(d: &Daemon, p: &Project, on: Option<&BoxHost>, patient: bool) -> Result<Ask> {
    let (place, runs) = snapshots::runs(d, p, on).await?;
    let settings = d.db(|s| s.runs_before(&settings_of(&place)))?;
    Ok(Ask::Server {
        runs,
        settings,
        patient,
    })
}

/// Where the settings of a push are noted for.
fn settings_of(place: &str) -> String {
    format!("push\n{place}")
}

// -------------------------------------------------------------- what goes out

/// Stands for what the user saw.
fn print(s: &State) -> String {
    let mut all = vec![
        s.head.as_deref().unwrap_or_default(),
        s.branch.as_deref().unwrap_or_default(),
        s.remote.as_deref().unwrap_or_default(),
        s.known.as_deref().unwrap_or_default(),
    ];
    all.extend(s.urls.iter().map(String::as_str));
    all.push("");
    let n = s.count.to_string();
    all.push(&n);
    all.extend(s.commits.iter().map(|c| &c.0[..]));
    hash(&all)
}

fn line(text: &str) -> String {
    let t = rules::visible(text, 300);
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Something in it looks like a password or a key, by the rules for files too.
fn private(text: &str) -> bool {
    crews::redact(text) != text || read::holds_secret(text)
}

/// The same text without those.
fn clean(text: &str) -> String {
    let text = crews::redact(text);
    if !read::holds_secret(&text) {
        return text;
    }
    let hide = |l| {
        if read::holds_secret(l) {
            read::HIDDEN
        } else {
            l
        }
    };
    text.split('\n').map(hide).collect::<Vec<_>>().join("\n")
}

/// The change takes it away, so it was there before.
fn gone(flag: &str) -> bool {
    flag.contains("removed here")
}

const KIND: &str = "Files of this kind usually hold passwords or keys.";
const CLOSED: &str = "It can’t be looked through for passwords, as it isn’t plain text.";
/// Closed files that are named one by one.
const FEW: usize = 8;
/// Other lines that are listed.
const MANY: usize = 200;
const IN_NAME: &str = "Its name has something in it that looks like a password or key.";

/// The parts of a diff of commits that have a file each, or more.
fn flags(diff: &[u8], whole: bool, mut add: impl FnMut(&str, &str)) {
    // Each commit by itself: what a later one takes away goes out too.
    let mut from = 0;
    let mut chunks = Vec::new();
    let marks = diff.windows(2).enumerate();
    for (i, _) in marks.filter(|(_, w)| w == b"\n\x01") {
        chunks.push(&diff[from..=i]);
        from = i + 1;
    }
    chunks.push(&diff[from..]);
    for c in chunks {
        let c = c.strip_prefix(b"\x01").unwrap_or(c);
        for f in read::read(c.trim_ascii_start(), whole) {
            let of_hunks = f.hunks.iter().flat_map(|h| &h.flags);
            for flag in f.flags.iter().chain(of_hunks) {
                if flag.kind == read::FlagKind::Secret && !gone(&flag.text) {
                    add(&f.path, &flag.text);
                }
            }
        }
    }
}

/// Nothing of this was ever there.
fn all_new(to: &str, n: usize) -> Warning {
    let text = match n {
        1 => "This is the first commit that goes there, for the first time.".into(),
        n => format!("All {n} commits go out there for the first time."),
    };
    Warning {
        path: String::new(),
        text: format!("{to} has none of this yet. {text}"),
    }
}

/// For the user, who reads no list of hundreds: what isn't named is counted.
fn fewer(all: &[Warning]) -> Vec<Warning> {
    let (closed, others): (Vec<_>, Vec<_>) = all.iter().cloned().partition(|w| w.text == CLOSED);
    let told = |text: String| Warning {
        path: String::new(),
        text,
    };
    let rest = others.len().saturating_sub(MANY);
    let mut out: Vec<Warning> = others.into_iter().take(MANY).collect();
    if rest > 0 {
        out.push(told(format!("There are {rest} more like these.")));
    }
    if closed.len() <= FEW {
        out.extend(closed);
    } else {
        let some: Vec<&str> = closed.iter().take(3).map(|w| &w.path[..]).collect();
        out.push(told(format!(
            "{} files weren’t looked through for passwords, as they aren’t plain text or are too \
             much: {} and {} more.",
            closed.len(),
            some.join(", "),
            closed.len() - some.len()
        )));
    }
    out
}

/// What in the commits looks as if it shouldn't go out. All of it.
fn warnings(s: &State) -> Vec<Warning> {
    let mut out: Vec<Warning> = Vec::new();
    let mut had = HashSet::new();
    let mut add = |path: &str, text: &str| {
        let w = Warning {
            path: line(&clean(path)),
            text: line(text),
        };
        if had.insert((w.path.clone(), w.text.clone())) {
            out.push(w);
        }
    };
    for f in s.files.iter().filter(|f| holds_secrets(f)) {
        add(f, KIND);
    }
    for f in s.files.iter().filter(|f| private(f)) {
        add(f, IN_NAME);
    }
    for n in s.notes.iter().filter(|n| private(n)) {
        let id: String = n.chars().take(7).collect();
        let title = n.lines().next().and_then(|l| l.split_once(' '));
        let title = line(&clean(title.map_or("", |t| t.1)));
        add(
            "",
            &format!(
                "The message of the commit {id} “{title}” has something in it that looks like a \
                 password or key."
            ),
        );
    }
    flags(&s.diff, s.whole, &mut add);
    for f in &s.unread {
        add(f, CLOSED);
    }
    if !s.whole {
        add(
            "",
            "There is too much in these commits to look all of it through for passwords.",
        );
    }
    out
}

/// What is new in files that are no text, and those nobody can look into.
async fn closed(
    d: &Daemon,
    id: Id,
    now: &Pinned,
    all: Vec<(String, String)>,
) -> std::result::Result<(Vec<u8>, Vec<String>), String> {
    let (p, on) = project_of(d, id).map_err(|e| e.to_string())?;
    let (old, new) = (now.old.clone(), now.new.clone());
    let Some(h) = &on else {
        let (dir, shelf) = (PathBuf::from(&p.path), snapshots::shelf(d));
        return blocking(move || keep::closed(&dir, &shelf, (&old, &new), &all)).await;
    };
    let args = vec!["ship-closed".into(), p.path.clone(), old, new];
    let ask = mellifer_keep::review::asked(&keep::closed_text(&all));
    let r = on_box(d, h, args, ask, |r| {
        let rest = r.rest(64 << 20)?;
        keep::read_found(&rest).ok_or_else(|| io::Error::other("the box gave no sensible answer"))
    });
    r.await.map_err(|t| box_files::words(h, t))
}

/// The same for what is still to be committed.
async fn in_changes(d: &Daemon, id: Id, c: &CommitPart) -> Result<Option<Vec<Warning>>> {
    let of = ReviewOf::Session(id);
    let mut now = pinned(d, of, Since::Base, false, &c.version).await?;
    if now.is_none() {
        now = pinned(d, of, Since::Base, true, &c.version).await?;
    }
    let Some(now) = now else {
        return Ok(None);
    };
    let whole = c.hunks.is_empty() && c.files.is_empty();
    let mut out = Vec::new();
    let mut had = HashSet::new();
    let mut add = |path: &str, text: &str| {
        let w = Warning {
            path: line(&clean(path)),
            text: line(text),
        };
        if had.insert((w.path.clone(), w.text.clone())) {
            out.push(w);
        }
    };
    let mut odd = Vec::new();
    for f in &now.review.files {
        let file = whole || c.files.contains(&f.path);
        let hunks = f.hunks.iter().filter(|h| file || c.hunks.contains(&h.id));
        let hunks: Vec<_> = hunks.collect();
        if !file && hunks.is_empty() {
            continue;
        }
        if holds_secrets(&f.path) {
            add(&f.path, KIND);
        }
        if private(&f.path) {
            add(&f.path, IN_NAME);
        }
        // Those that git shows no lines of are read by themselves.
        if file && f.binary && f.state != FileState::Deleted {
            let was = f.was.as_ref().unwrap_or(&f.path);
            odd.push((was.clone(), f.path.clone()));
        }
        let all = f.flags.iter().chain(hunks.iter().flat_map(|h| &h.flags));
        for flag in all.filter(|f| f.kind == FlagKind::Secret && !gone(&f.text)) {
            add(&f.path, &flag.text);
        }
    }
    if !odd.is_empty() {
        match closed(d, id, &now, odd.clone()).await {
            Ok((lines, unread)) => {
                flags(&lines, true, &mut add);
                unread.iter().for_each(|f| add(f, CLOSED));
            }
            Err(e) => {
                eprintln!("files that are no text were not looked through: {e}");
                odd.iter().for_each(|(_, f)| add(f, CLOSED));
            }
        }
    }
    Ok(Some(out))
}

/// A name for a branch that isn't taken, neither here nor there.
fn free_name(s: &State, title: &str) -> String {
    let base = format!("mellifer/{}", mellifer_worktree::slugify(title));
    let mut all = (2..).map(|n| format!("{base}-{n}"));
    let mut name = base.clone();
    let taken = |n: &String| s.branches.contains(n) || s.taken.contains(n);
    while taken(&name) {
        name = all.next().unwrap_or_default();
    }
    name
}

/// What the agent said last, for the text of a pull request.
fn last_words(d: &Daemon, id: Id) -> Result<String> {
    let events = d.db(|s| s.session_events(id, (s.last_session_seq(id)? - 60).max(0), 100))?;
    let events: Vec<Value> = events
        .iter()
        .filter_map(|e| serde_json::from_str(&e.json).ok())
        .collect();
    let told = mellifer_core::ends::told(&events, "");
    Ok(rules::visible(&told.last, 4000))
}

/// A title and a text to begin with.
fn words(d: &Daemon, id: Id, chat: &str, s: &State) -> Result<(String, String)> {
    let first = |m: &String| m.lines().next().unwrap_or_default().to_string();
    let rest = |m: &String| {
        let rest: Vec<&str> = m.lines().skip(1).collect();
        rest.join("\n").trim().to_string()
    };
    let title = match &s.messages[..] {
        [one] => first(one),
        _ => chat.to_string(),
    };
    let mut body = match &s.messages[..] {
        [one] if !rest(one).is_empty() => rest(one),
        _ => last_words(d, id)?,
    };
    if s.messages.len() > 1 {
        let list = s.messages.iter().map(|m| format!("- {}", first(m)));
        let list = list.collect::<Vec<_>>().join("\n");
        body = format!("{}\n\n{list}", body.trim()).trim().to_string();
    }
    if let Some(t) = &s.template {
        body = format!("{}\n\n{}", body.trim(), t.trim());
    }
    // What the text of an agent may have picked up from the project.
    let clean = |t: &str| clean(&rules::visible(t, 20_000));
    Ok((crews::short_title(&line(&clean(&title))), clean(&body)))
}

/// Where the pull requests of a place are, as the user can hear it.
fn elsewhere(at: &Place) -> Option<String> {
    match at.service {
        Service::GitHub => None,
        Service::Other(name) => Some(format!(
            "Mellifer opens pull requests only on GitHub, and this is {name}. It can push the \
             branch; then you open the request on {name}’s page."
        )),
        Service::Unknown => None,
        Service::None => {
            Some("The work goes to a place without pages, so there are no pull requests.".into())
        }
    }
}

/// What would go out.
pub async fn plan(d: &Daemon, p: PlanParams) -> Result<ShipPlan> {
    let id = p.session;
    let session = d.db(|s| s.session(id))?;
    if !session.kind.is_chat() {
        return Err(said("A terminal has no changes of its own."));
    }
    let (project, on) = project_of(d, id)?;
    let on = on.as_ref();
    let mut out = ShipPlan::default();
    let ask = asking(d, &project, on, false).await?;
    let s = match state(d, id, &project, on, p.remote.as_deref(), ask).await {
        Ok(s) => s,
        Err(e) => {
            out.stuck = Some(shown(&e, 600).trim().to_string());
            return Ok(out);
        }
    };
    let first = |(id, t): &(String, String)| OutCommit {
        id: id.clone(),
        title: line(&clean(t)),
    };
    out.print = print(&s);
    out.branch = s.branch.clone();
    out.default_branch = s.default.clone();
    out.remotes = s.remotes.clone();
    out.commits = s.commits.iter().map(first).collect();
    out.count = s.count;
    if let Some(why) = &s.half {
        out.stuck = Some(half(why));
        return Ok(out);
    }
    out.warnings = fewer(&warnings(&s));
    let w = words(d, id, &session.title, &s)?;
    (out.title, out.body) = w;
    let free = free_name(&s, &out.title);
    if s.remotes.is_empty() {
        out.stuck = Some(
            "This project isn’t connected to a server yet. Make an empty repository on GitHub, \
             then run “git remote add origin” with its address in the project’s folder."
                .into(),
        );
        return Ok(out);
    }
    let Some(remote) = s.remote.clone() else {
        out.stuck = Some("This project knows several servers. Pick the one it goes to.".into());
        return Ok(out);
    };
    out.remote = remote;
    let [url] = &s.urls[..] else {
        out.stuck = Some(format!(
            "“{}” stands for several addresses at once. Push to those in a terminal.",
            line(&out.remote)
        ));
        return Ok(out);
    };
    let at = Place::of(url);
    out.url = rules::shown_url(url);
    out.place = shown_place(&at, url);
    out.elsewhere = s.elsewhere;
    let b = s.branch.as_deref().unwrap_or("HEAD");
    out.unasked = s.unasked.as_ref().map(|why| match why.trim() {
        "" => format!(
            "{} wasn’t asked yet what it has: git would run or use something new for that. You \
             are shown it before anything is sent. Until then this list is only what git knew \
             last.",
            out.place
        ),
        why => format!(
            "{} Until it says what it has, this list is only what git knew last, and nothing is \
             sent.",
            not_asked(why, url, &at, b, on)
        ),
    });
    if s.first {
        out.warnings.insert(0, all_new(&out.place, s.count));
    }
    if s.apart {
        out.stuck = rules::push_words("fetch first", &at.host, b, None);
        return Ok(out);
    }
    let mut merged = false;
    out.missing = elsewhere(&at);
    if out.missing.is_none() {
        let branch = s.branch.as_deref().unwrap_or("HEAD");
        let r = facts(d, on, &at, branch).await;
        gh_works(d, &project, &r);
        match r {
            Err((Why::NoGh | Why::SignIn | Why::Net, _)) if at.service == Service::Unknown => {
                out.missing = Some(format!(
                    "gh doesn’t know {} as a GitHub, so Mellifer can only push the branch there.",
                    at.host
                ));
            }
            Err((_, why)) => out.missing = Some(why),
            Ok(r) => {
                let own = r.targets.iter().find(|t| !t.parent);
                if let Some(t) = own.filter(|t| !t.base.is_empty()) {
                    out.default_branch = Some(t.base.clone());
                }
                if r.archived {
                    out.missing = Some(format!(
                        "{} is archived: it is only there to be read.",
                        r.name
                    ));
                } else if !r.can_push {
                    out.missing = Some(format!(
                        "The account gh is signed in with may not push to {}. Make a fork (“gh \
                         repo fork --remote” in a terminal) and pick it here.",
                        r.name
                    ));
                } else {
                    out.targets = r.targets;
                }
                if let Some((repo, n, state)) = r.pr {
                    merged = state == PrState::Merged;
                    if state == PrState::Open {
                        match one(d, on, &at.host, &repo, n).await {
                            Ok(pr) => out.pr = Some(pr),
                            Err((_, why)) => out.missing = Some(why),
                        }
                    }
                }
            }
        }
    }
    let shared = |b: &str| {
        let all = [&out.default_branch, &s.default];
        all.iter().any(|d| keep::shared(b, d.as_deref()))
    };
    let new = match &s.branch {
        None => Some("The folder is on no branch.".to_string()),
        Some(b) if shared(b) => Some(format!("{b} is the branch everybody shares.")),
        Some(b) if merged => Some(format!(
            "The pull request of {b} is merged already, so new work needs a new branch."
        )),
        _ => None,
    };
    if let Some(why) = new {
        (out.new_branch, out.why_new) = (Some(free), why);
    }
    Ok(out)
}

// ------------------------------------------------------------------- sending

/// Send what the user saw. It goes on to its end also when the app that asked
/// is closed.
pub async fn go(d: &Daemon, p: GoParams) -> Result<Shipped> {
    let d = d.clone();
    let r = tokio::spawn(async move { send(&d, p).await });
    r.await
        .map_err(|_| said("It broke off in the middle. Look again at what is there."))?
}

const LOOK_AGAIN: &str = "There are other commits, or another branch or server, than you saw.";

/// What became of the steps so far, for when a later one doesn't work.
#[derive(Default)]
struct Steps(Vec<String>);

impl Steps {
    fn stop(self, why: impl Into<String>) -> Result<Shipped> {
        let why = why.into();
        match self.0.is_empty() {
            true => Err(said(why)),
            false => Ok(Shipped::Part {
                done: self.0.join(" "),
                why,
            }),
        }
    }

    fn changed(self, why: &str) -> Result<Shipped> {
        match self.0.is_empty() {
            true => Ok(Shipped::Changed { why: why.into() }),
            false => self.stop(why),
        }
    }
}

async fn make_branch(
    d: &Daemon,
    p: &Project,
    on: Option<&BoxHost>,
    name: &str,
    head: Option<String>,
) -> std::result::Result<bool, String> {
    let Some(h) = on else {
        let (dir, name) = (PathBuf::from(&p.path), name.to_string());
        return blocking(move || keep::branch(&dir, &name, head.as_deref())).await;
    };
    let head = head.map_or("-".into(), |h| format!("+{h}"));
    let args = [
        "ship-branch".into(),
        p.path.clone(),
        format!("+{name}"),
        head,
    ];
    let r = on_box(d, h, args.to_vec(), Vec::new(), |r| {
        r.rest(0)?;
        Ok(r.word(0) == "true")
    });
    r.await.map_err(|t| box_files::words(h, t))
}

async fn push(
    d: &Daemon,
    p: &Project,
    on: Option<&BoxHost>,
    w: Push,
) -> std::result::Result<Sent, String> {
    let Some(h) = on else {
        let dir = PathBuf::from(&p.path);
        return blocking(move || keep::push(&dir, &w)).await;
    };
    let args = vec!["ship-push".into(), p.path.clone()];
    let input = mellifer_keep::review::asked(&w.text());
    let r = on_box(d, h, args, input, |r| {
        let rest = r.rest(2 << 20)?;
        let rest = String::from_utf8_lossy(&rest).into_owned();
        Sent::read(r.word(0), rest)
            .ok_or_else(|| io::Error::other("the box gave no sensible answer"))
    });
    r.await.map_err(|t| match t {
        Trouble::Cut(e) => format!(
            "{}. It may have been pushed or not: look again.",
            box_files::words(h, Trouble::Cut(e))
        ),
        t => box_files::words(h, t),
    })
}

/// Why nothing can be moved in the folder now.
fn half(why: &str) -> String {
    let why = shown(why, 600);
    let end = if why.trim_end().ends_with('.') {
        ""
    } else {
        "."
    };
    format!("{}{end} Nothing was changed or sent.", why.trim_end())
}

fn shown_place(at: &Place, url: &str) -> String {
    match at.service {
        Service::None => rules::shown_url(url),
        _ => format!("{}/{}", at.host, at.repo),
    }
}

/// Why the server didn't say what it has.
fn not_asked(text: &str, url: &str, at: &Place, branch: &str, on: Option<&BoxHost>) -> String {
    let text = text.replace(url, &rules::shown_url(url));
    if let Some(why) = rules::push_words(&text, &at.host, branch, on.map(|h| &h.name[..])) {
        return why;
    }
    let own = shown(&clean(&text), 1500).trim().to_string();
    format!("git couldn’t find out what is there. This is what was said:\n{own}")
}

/// Why it wasn't pushed: in plain words if they are known, and git's own.
fn not_pushed(text: &str, at: &Place, branch: &str, on: Option<&BoxHost>) -> String {
    let own = shown(&clean(text), 1500).trim().to_string();
    match rules::push_words(text, &at.host, branch, on.map(|h| &h.name[..])) {
        Some(why) => why,
        // A hook of the user, most of the time: its lines say it best.
        None if own.is_empty() => "git didn’t push, and didn’t say why.".into(),
        None => format!("It wasn’t pushed. This is what was said:\n{own}"),
    }
}

async fn send(d: &Daemon, p: GoParams) -> Result<Shipped> {
    let id = p.session;
    let (project, host) = project_of(d, id)?;
    let on = host.as_ref();
    if let Some(pr) = &p.pr
        && pr.title.trim().is_empty()
    {
        return Err(said("A pull request needs a title."));
    }
    if p.commit
        .as_ref()
        .is_some_and(|c| c.message.trim().is_empty())
    {
        return Err(said("A commit needs a message."));
    }
    let doing = Doing::begin(d, id)?;
    let Some(guard) = acts::begin(d, project.box_name.as_deref(), &project.path, SHIP)? else {
        return Ok(Shipped::Busy);
    };
    let look = |ask: Ask| state(d, id, &project, on, p.remote.as_deref(), ask);
    let ask = async || -> Result<State> {
        let s = look(asking(d, &project, on, true).await?).await;
        let s = s.map_err(|e| said(shown(&e, 600).trim()))?;
        match &s.half {
            Some(why) => Err(said(half(why))),
            None => Ok(s),
        }
    };
    let mut s = ask().await?;
    let (Some(remote), [url]) = (s.remote.clone(), &s.urls.clone()[..]) else {
        return Ok(Shipped::Changed {
            why: LOOK_AGAIN.into(),
        });
    };
    if print(&s) != p.print {
        return Ok(Shipped::Changed {
            why: LOOK_AGAIN.into(),
        });
    }
    let at = Place::of(url);
    let to = shown_place(&at, url);
    if let Some(pr) = &p.pr {
        let there = Place::of(&format!("https://{}/{}", at.host, pr.repo));
        if there.repo != pr.repo || pr.base.trim().is_empty() {
            return Err(said("Pick where the pull request goes."));
        }
    }
    let Some(branch) = p.branch.clone().or(s.branch.clone()) else {
        return Err(said("The folder is on no branch. Give it a new one."));
    };
    if keep::shared(&branch, s.default.as_deref()) && !p.onto_default {
        return Ok(Shipped::Default {
            branch: line(&branch),
        });
    }

    // What git would run, and whether the user knows it.
    let (place, known) = snapshots::runs(d, &project, on).await?;
    let own = settings_of(&place);
    let set = d.db(|s| s.runs_before(&own))?;
    let mut names = keep::unknown(known.as_deref(), &s.runs);
    names.extend(keep::unknown(set.as_deref(), &s.settings));
    if !names.is_empty() {
        let print = hash(&[&s.runs, &s.settings]);
        if p.hooks != print {
            let names = names.iter().take(500).map(|n| line(n)).collect();
            return Ok(Shipped::Hooks { names, print });
        }
        d.db(|x| {
            if !s.runs.is_empty() {
                x.accept_runs(&place, &s.runs, NEXT)?;
            }
            if !s.settings.is_empty() {
                x.accept_runs(&own, &s.settings, NEXT)?;
            }
            Ok(())
        })?;
    }
    if s.unasked.as_deref() == Some("") {
        // Only now can the server be asked.
        s = ask().await?;
        if print(&s) != p.print || s.urls != [url.clone()] {
            return Ok(Shipped::Changed {
                why: format!(
                    "{to} was asked for the first time, and more goes out than was shown."
                ),
            });
        }
    }
    if let Some(why) = &s.unasked {
        return Err(said(not_asked(why, url, &at, &branch, on)));
    }
    let new = p
        .branch
        .as_ref()
        .is_some_and(|b| Some(b) != s.branch.as_ref());
    if new && s.taken.contains(&branch) {
        return Err(said(format!(
            "There is a branch {} at {to} already. Take another name.",
            line(&branch)
        )));
    }
    if s.apart && !new {
        let why = rules::push_words("fetch first", &at.host, &branch, None);
        return Err(said(why.unwrap_or_default()));
    }

    // What shouldn't leave this computer.
    let mut bad = warnings(&s);
    if s.first {
        bad.insert(0, all_new(&to, s.count + usize::from(p.commit.is_some())));
    }
    if let Some(c) = &p.commit {
        let Some(more) = in_changes(d, id, c).await? else {
            return Ok(Shipped::Changed {
                why: "The files are different from what you saw.".into(),
            });
        };
        bad.extend(
            more.into_iter()
                .filter(|w| !bad.contains(w))
                .collect::<Vec<_>>(),
        );
    }
    let title = p.pr.as_ref().map(|t| &t.title[..]).unwrap_or_default();
    let body = p.pr.as_ref().map(|t| &t.body[..]).unwrap_or_default();
    let note = p.commit.as_ref().map(|c| &c.message[..]);
    for (text, what) in [
        (title, "The title"),
        (body, "The text"),
        (note.unwrap_or_default(), "The message of the commit"),
        (&branch, "The name of the branch"),
    ] {
        if private(text) {
            bad.push(Warning {
                text: format!("{what} has something in it that looks like a password or key."),
                ..Warning::default()
            });
        }
    }
    if !bad.is_empty() {
        let each = bad.iter().flat_map(|w| [&w.path[..], &w.text[..]]);
        let print = hash(&each.collect::<Vec<_>>());
        if p.secrets != print {
            return Ok(Shipped::Secrets {
                warnings: fewer(&bad),
                print,
            });
        }
    }

    // What is new wasn't seen when the user said that it may be merged.
    let there = s.known.clone().filter(|_| !new);
    let merges = there.is_some() && elsewhere(&at).is_none();
    let mut unsure = false;
    if merges {
        doing.at("Asking GitHub about the branch".into());
        if let Err(q) = by_itself(d, on, &project, id, &at, &branch).await {
            // Where there is no gh, a question at every push would only teach
            // to click it away.
            let own = no_gh(&project);
            let known = q.once && d.db(|s| s.runs_before(&own))?.is_some();
            let was = if q.was { "on" } else { "" };
            let once = if q.once { "once" } else { "" };
            let print = hash(&["unsure", url, &branch, was, once]);
            if !known && p.unsure != print {
                return Ok(Shipped::Unsure { why: q.why, print });
            }
            if q.once {
                d.db(|s| s.note_runs(&own, "1"))?;
            }
            unsure = true;
        }
    }
    // The user knows these. The commit can change them.
    let used = (s.runs.clone(), s.settings.clone());

    let mut done = Steps::default();
    if new {
        doing.at(format!("Making the branch {}", line(&branch)));
        let made = make_branch(d, &project, on, &branch, s.head.clone()).await;
        match made {
            Ok(true) => done
                .0
                .push(format!("The branch {} is made.", line(&branch))),
            Ok(false) => return done.changed(LOOK_AGAIN),
            Err(e) => return done.stop(shown(&e, 600).trim()),
        }
    }
    let (mut commit, mut left) = (None, Vec::new());
    if let Some(c) = &p.commit {
        doing.at("Committing".into());
        let c = CommitParams {
            review: ReviewOf::Session(id),
            version: c.version.clone(),
            message: c.message.clone(),
            hunks: c.hunks.clone(),
            files: c.files.clone(),
            hooks: String::new(),
        };
        match acts::commit_in(d, &guard, &project, host.clone(), c).await {
            Ok(Committed::Done {
                commit: c,
                left: l,
                more,
                note,
            }) => {
                done.0.push("Your changes are committed.".into());
                if !more.is_empty() {
                    let n = more.len().saturating_sub(8);
                    let mut names = more[..more.len() - n].join(", ");
                    if n > 0 {
                        names += &format!(" and {n} more");
                    }
                    let back = s.head.as_ref().map_or(String::new(), |h| {
                        let h: String = h.chars().take(10).collect();
                        format!(" If not, “git reset --soft {h}” in a terminal takes it back.")
                    });
                    return done.stop(format!(
                        "A script of this project committed something that you left out: {names}. \
                         Nothing was pushed. If that is right, push it now.{back} {note}"
                    ));
                }
                if !note.is_empty() {
                    return done.stop(format!("{note} Nothing was pushed."));
                }
                (commit, left) = (Some(c), l);
            }
            Ok(Committed::Busy) => return done.stop("An agent works in this folder."),
            Ok(_) => return done.changed("The files are different from what you saw."),
            Err(e) => return done.stop(e.to_string()),
        }
    }
    let count = s.count;
    if p.branch.is_some() || commit.is_some() {
        let before = (s.head.clone(), s.urls.clone());
        s = match look(Ask::After(before.0.clone())).await {
            Ok(s) => s,
            Err(e) => return done.stop(shown(&e, 600).trim()),
        };
        // Exactly what was shown, and the new commit on top of it.
        let same = s.branch.as_ref() == Some(&branch)
            && s.urls == before.1
            && s.count == usize::from(commit.is_some())
            && match &commit {
                Some(c) => s.head.as_ref() == Some(c),
                None => s.head == before.0,
            };
        if !same {
            return done.changed(LOOK_AGAIN);
        }
        if (&s.runs, &s.settings) != (&used.0, &used.1) {
            return done.changed(
                "Scripts or settings that git uses for a push are others since the commit. \
                 Nothing was pushed.",
            );
        }
        // A hook can put more into the commit than was picked.
        let more = warnings(&s);
        if let Some(w) = more.iter().find(|w| !bad.contains(w)) {
            return done.stop(format!(
                "The commit has something in it that wasn’t there before. {} {}",
                w.path, w.text
            ));
        }
    }
    let Some(head) = s.head.clone() else {
        return done.stop("There is no commit yet that could be pushed.");
    };

    let mut auto_off = false;
    if merges && !unsure {
        match not_by_itself(d, on, &project, id, &at, &branch).await {
            Err(why) => return done.stop(why),
            Ok(None) => {}
            Ok(Some(n)) => {
                auto_off = true;
                done.0
                    .push(format!("“Merge when checks pass” is off for #{n} now."));
            }
        }
    }

    doing.at(format!("Pushing to {to}"));
    let w = Push {
        branch: branch.clone(),
        head,
        remote,
        url: url.clone(),
        known: there,
        count: count + usize::from(commit.is_some()),
        runs: used.0,
        settings: used.1,
        onto_default: p.onto_default,
    };
    let words = match push(d, &project, on, w).await {
        Err(e) => return done.stop(shown(&e, 1500).trim()),
        Ok(Sent::Changed(why)) => return done.changed(&why),
        Ok(Sent::Default(b)) if done.0.is_empty() => {
            return Ok(Shipped::Default { branch: line(&b) });
        }
        Ok(Sent::Default(b)) => {
            let b = line(&b);
            return done.stop(format!("{b} is the branch everybody shares."));
        }
        Ok(Sent::No(t)) => {
            let why = not_pushed(&t, &at, &branch, on);
            return done.stop(why);
        }
        Ok(Sent::Done(t)) => t,
    };
    done.0
        .push(format!("The branch {} is at {to}.", line(&branch)));

    let mut pr = None;
    if let Some(w) = &p.pr {
        doing.at("Opening the pull request".into());
        match open(d, on, &at, &branch, w).await {
            Ok(it) => pr = Some(it),
            Err(why) => return done.stop(why),
        }
    } else if elsewhere(&at).is_none() && !unsure {
        // The one there is already shows these commits now.
        pr = existing(d, on, &at, &branch).await;
    }
    if let Some(pr) = &pr {
        follow(d, id, pr.clone())?;
    }
    Ok(Shipped::Done {
        commit,
        left,
        branch,
        pr: pr.map(Box::new),
        page: rules::offered_page(&words, &at.host),
        auto_off,
    })
}

/// Where it is noted that the user knows what is missing without gh.
fn no_gh(p: &Project) -> String {
    let on = p.box_name.as_deref().unwrap_or_default();
    format!("nogh\n{on}\n{}", p.path)
}

/// gh gave an answer, so when it is gone again, that is news.
fn gh_works<T>(d: &Daemon, p: &Project, r: &Told<T>) {
    if matches!(r, Ok(_) | Err((Why::NotFound, _)))
        && let Err(e) = d.db(|s| s.forget_runs(&no_gh(p)))
    {
        eprintln!("could not note that gh works: {e}");
    }
}

/// Nobody can say whether GitHub merges by itself.
struct Unknown {
    why: String,
    /// It did when it was last asked.
    was: bool,
    /// For want of gh or of a sign-in, so it stays like that.
    once: bool,
}

/// GitHub merges what is in a pull request when its checks pass, also commits
/// that came later. Those of the branch where that is on.
async fn by_itself(
    d: &Daemon,
    on: Option<&BoxHost>,
    p: &Project,
    id: Id,
    at: &Place,
    branch: &str,
) -> std::result::Result<Vec<(String, PullRequest)>, Unknown> {
    let had = followed(d, id).ok();
    let had = had.filter(|p| p.state == PrState::Open && p.branch == branch && p.host == at.host);
    let was = had.as_ref().filter(|p| p.auto.is_some());
    let no = |(kind, why): (Why, String)| {
        let without = match kind {
            Why::NoGh => Some("isn’t installed"),
            Why::SignIn => Some("isn’t signed in"),
            _ => None,
        };
        // Where it was on, that is known, and worth the question each time.
        if let Some(what) = without.filter(|_| was.is_none()) {
            let on = on.map_or(String::new(), |h| format!(" on {}", h.name));
            return Unknown {
                why: format!(
                    "GitHub’s own program, gh, {what}{on}, so Mellifer can’t see whether GitHub \
                     merges this branch by itself once its checks pass. For this project you are \
                     asked only once."
                ),
                was: false,
                once: true,
            };
        }
        let start = match was {
            Some(p) => format!("“Merge when checks pass” was on for #{}. {why}", p.number),
            None => format!("{why} “Merge when checks pass” may be on for this branch."),
        };
        let end = "If it is, GitHub merges the new commits by itself, before you have looked.";
        Unknown {
            why: format!("{start} {end}"),
            was: was.is_some(),
            once: false,
        }
    };
    let mut all: Vec<(String, u64)> = had.iter().map(|p| (p.repo.clone(), p.number)).collect();
    let r = facts(d, on, at, branch).await;
    gh_works(d, p, &r);
    match r.map(|r| r.pr) {
        Ok(Some((repo, n, PrState::Open))) if !all.contains(&(repo.clone(), n)) => {
            all.push((repo, n));
        }
        Ok(_) => {}
        // Nobody says that this is a GitHub.
        Err((Why::NoGh | Why::SignIn, _)) if at.service == Service::Unknown && all.is_empty() => {}
        Err(e) => return Err(no(e)),
    }
    let mut out = Vec::new();
    for (repo, n) in all {
        let pr = one(d, on, &at.host, &repo, n).await;
        let pr = pr.map_err(no)?;
        if pr.auto.is_some() && pr.state == PrState::Open {
            out.push((repo, pr));
        }
    }
    Ok(out)
}

/// Off with that; the number of the pull request if it was on.
async fn not_by_itself(
    d: &Daemon,
    on: Option<&BoxHost>,
    p: &Project,
    id: Id,
    at: &Place,
    branch: &str,
) -> std::result::Result<Option<u64>, String> {
    let mut off = None;
    let all = by_itself(d, on, p, id, at, branch).await;
    for (repo, pr) in all.map_err(|e| format!("{} Nothing was pushed.", e.why))? {
        let n = pr.number;
        let r = graphql(d, on, &at.host, AUTO_OFF, json!({"id": pr.node})).await;
        match one(d, on, &at.host, &repo, n).await {
            Ok(now) if now.auto.is_none() => {
                off = Some(n);
                if followed(d, id).is_ok_and(|p| p.number == n && p.repo == repo) {
                    keep_pr(d, id, now);
                }
            }
            now => {
                let why = r.err().or(now.err()).map_or(String::new(), |e| e.1 + " ");
                return Err(format!(
                    "“Merge when checks pass” is on for #{n} and couldn’t be switched off, so \
                     GitHub could merge the new commits before you have looked. {why}Nothing was \
                     pushed."
                ));
            }
        }
    }
    Ok(off)
}

/// The branch's open pull request, if it can be found out.
async fn existing(
    d: &Daemon,
    on: Option<&BoxHost>,
    at: &Place,
    branch: &str,
) -> Option<PullRequest> {
    let r = facts(d, on, at, branch).await.ok()?;
    let (repo, n, _) = r.pr.filter(|p| p.2 == PrState::Open)?;
    one(d, on, &at.host, &repo, n).await.ok()
}

/// Open it, or say in words why not.
async fn open(
    d: &Daemon,
    on: Option<&BoxHost>,
    at: &Place,
    branch: &str,
    w: &PrPart,
) -> std::result::Result<PullRequest, String> {
    let head = match w.repo.eq_ignore_ascii_case(&at.repo) {
        true => branch.to_string(),
        // Out of a fork.
        false => format!("{}:{branch}", halves(&at.repo).0),
    };
    let mut args = ["pr", "create"].map(String::from).to_vec();
    args.extend([
        format!("--repo={}/{}", at.host, w.repo),
        format!("--head={head}"),
        format!("--base={}", w.base),
        format!("--title={}", w.title.trim().replace(['\n', '\r'], " ")),
        "--body-file=-".into(),
    ]);
    if w.draft {
        args.push("--draft".into());
    }
    let r = gh(d, on, args, w.body.clone()).await;
    let url = r.as_ref().ok().filter(|r| r.ok);
    let url = url.and_then(|r| crews::pr_url(&r.out));
    let start = format!("https://{}/{}/pull/", at.host, w.repo).to_lowercase();
    let number = url.as_ref().and_then(|u| {
        let n = u.to_lowercase().strip_prefix(&start)?.parse::<u64>();
        n.ok()
    });
    if let (Some(number), Some(url)) = (number, url) {
        // It is there, also if GitHub doesn't say more right now.
        let little = PullRequest {
            host: at.host.clone(),
            repo: w.repo.clone(),
            number,
            url,
            title: line(&w.title),
            draft: w.draft,
            branch: branch.into(),
            base: w.base.clone(),
            merge_note: "GitHub is still finding out whether it can be merged.".into(),
            ..PullRequest::default()
        };
        let more = one(d, on, &at.host, &w.repo, number).await;
        return Ok(more.unwrap_or(little));
    }
    // It was opened before, or the answer got lost.
    if let Some(pr) = existing(d, on, at, branch).await {
        return Ok(pr);
    }
    Err(match r {
        Err(e) => e,
        Ok(r) if r.err.contains("No commits between") => format!(
            "There is nothing new for {} in this branch, so there is no pull request.",
            line(&w.base)
        ),
        Ok(r) => wrong(&at.host, on, &r.err).1,
    })
}

fn follow(d: &Daemon, id: Id, pr: PullRequest) -> Result<()> {
    keep_pr(d, id, pr);
    let mut a = all(d);
    let l = a.live.entry(id).or_default();
    l.soon = Some(Instant::now() + SOON);
    l.tried = Some(Instant::now());
    drop(a);
    d.inner.ships.poke.notify_one();
    Ok(())
}

/// What GitHub says now is what is known.
fn keep_pr(d: &Daemon, id: Id, mut pr: PullRequest) {
    let now = mellifer_store::now();
    let mut store = false;
    let mut kept = None;
    tell(d, id, |l| {
        if let Some(had) = &l.pr {
            for r in &mut pr.remarks {
                r.sent = had.remarks.iter().any(|h| h.id == r.id && h.sent);
            }
        }
        if l.pr.as_ref() != Some(&pr) {
            (l.changed, store) = (now, true);
            l.pr = Some(pr);
        }
        (l.asked, l.failures, l.trouble) = (now, 0, None);
        kept = l.pr.clone().map(|p| (p, l.changed));
    });
    if let (true, Some((pr, at))) = (store, kept)
        && let Err(e) = d.db(|s| s.follow_pr(id, &pr, at))
    {
        eprintln!("could not note a pull request: {e}");
    }
}

// ------------------------------------------------------------ looking after it

/// Seconds until the next question. `running`: checks are, or will be soon.
/// `looked`: seconds since somebody saw it here. `quiet`: since anything in it
/// was different. `None`: nobody seems to want to know any more.
fn pace(running: bool, looked: u64, quiet: u64) -> Option<u64> {
    const DAY: u64 = 24 * 60 * 60;
    Some(match looked <= 90 {
        true if running => 20,
        true => 60,
        false if looked > 7 * DAY && quiet > 7 * DAY => return None,
        false if quiet > DAY => 30 * 60,
        false if running => 60,
        false => 5 * 60,
    })
}

/// The chat whose turn it is, and how long until then.
fn next(a: &All) -> Option<(Duration, Id)> {
    let now = mellifer_store::now();
    let due = |l: &Live| {
        let pr = l.pr.as_ref().filter(|p| p.state == PrState::Open)?;
        let quiet = u64::try_from(now - l.changed).unwrap_or(0);
        let looked = l.looked.map_or(u64::MAX, |t| t.elapsed().as_secs());
        let soon = l.soon.is_some_and(|t| t > Instant::now());
        let mut wait = pace(soon || pr.pending() > 0, looked, quiet)?;
        if a.slow {
            wait *= 4;
        }
        if l.failures > 0 {
            wait = wait.max(15 << l.failures.min(6)).min(15 * 60);
        }
        // After a restart: not all at once, but soon.
        let tried = l.tried.map_or(u64::MAX, |t| t.elapsed().as_secs());
        Some(Duration::from_secs(wait.saturating_sub(tried).max(1)))
    };
    let all = a.live.iter().filter_map(|(id, l)| Some((due(l)?, *id)));
    let (wait, id) = all.min()?;
    let rest = a.rest.map(|t| t.saturating_duration_since(Instant::now()));
    Some((wait.max(rest.unwrap_or_default()), id))
}

/// Ask GitHub how the followed ones stand, one after the other, and never more
/// often than somebody can use it.
pub(crate) async fn watch(d: Daemon) {
    loop {
        let next = next(&all(&d));
        let poke = d.inner.ships.poke.notified();
        let Some((wait, id)) = next else {
            poke.await;
            continue;
        };
        tokio::select! {
            () = tokio::time::sleep(wait) => { let _ = refresh(&d, id).await; }
            () = poke => {}
        }
    }
}

/// Ask now. What it was before stays if there is no answer.
async fn refresh(d: &Daemon, id: Id) -> Result<PullRequest> {
    let had = followed(d, id)?;
    let (_, on) = match project_of(d, id) {
        Ok(p) => p,
        Err(e) => {
            // The chat was removed, or its box.
            all(d).live.remove(&id);
            return Err(e);
        }
    };
    if let Some(l) = all(d).live.get_mut(&id) {
        l.tried = Some(Instant::now());
    }
    let r = one(d, on.as_ref(), &had.host, &had.repo, had.number).await;
    // The user can have let go of it meanwhile.
    let now = followed(d, id)?;
    if (&now.repo, now.number) != (&had.repo, had.number) {
        return Err(said("The chat has another pull request by now."));
    }
    match r {
        Ok(pr) => {
            keep_pr(d, id, pr);
            followed(d, id)
        }
        Err((_, why)) => {
            tell(d, id, |l| {
                l.failures += 1;
                l.trouble = Some(why.clone());
            });
            Err(said(why))
        }
    }
}

pub async fn look(d: &Daemon, p: LookParams) -> Result<ShipLook> {
    let id = p.session;
    d.db(|s| s.session(id))?;
    let mut changed = d.inner.ships.changed.subscribe();
    if p.now && followed(d, id).is_ok() {
        let _ = refresh(d, id).await;
    }
    let until = tokio::time::Instant::now() + Duration::from_secs(p.wait.min(30).into());
    loop {
        {
            let mut a = all(d);
            let version = match a.live.get_mut(&id) {
                None => 0,
                Some(l) => {
                    let far = l.looked.is_none_or(|t| t.elapsed().as_secs() > 90);
                    l.looked = Some(Instant::now());
                    if far && l.pr.is_some() {
                        // Nobody looked for a while, so it may be asked sooner.
                        d.inner.ships.poke.notify_one();
                    }
                    l.version
                }
            };
            if p.seen != Some(version) {
                let Some(l) = a.live.get(&id) else {
                    return Ok(ShipLook::default());
                };
                let head = l.pr.as_ref().map(|p| &p.head);
                return Ok(ShipLook {
                    version,
                    same: false,
                    pr: l.pr.clone(),
                    doing: l.doing.clone(),
                    at: l.asked,
                    trouble: l.trouble.clone(),
                    fix_sent: head.is_some() && l.fixed.as_ref() == head,
                });
            }
        }
        let same = ShipLook {
            version: p.seen.unwrap_or(0),
            same: true,
            ..ShipLook::default()
        };
        match tokio::time::timeout_at(until, changed.changed()).await {
            Ok(Ok(())) => {}
            _ => return Ok(same),
        }
    }
}

// ------------------------------------------------------------- the buttons

/// The part of a check's log that says why.
async fn log(d: &Daemon, on: Option<&BoxHost>, pr: &PullRequest, job: u64, max: usize) -> String {
    let args = vec![
        "run".into(),
        "view".into(),
        format!("--repo={}/{}", pr.host, pr.repo),
        format!("--job={job}"),
        "--log-failed".into(),
    ];
    let first = gh(d, on, args, String::new()).await;
    let mut text = first.ok().filter(|r| r.ok).map_or(String::new(), |r| r.out);
    if text.trim().is_empty() {
        // Before the whole run is over there is only this one.
        let args = vec![
            "api".into(),
            format!("--hostname={}", pr.host),
            format!("repos/{}/actions/jobs/{job}/logs", pr.repo),
        ];
        let more = gh(d, on, args, String::new()).await;
        text = more.ok().filter(|r| r.ok).map_or(String::new(), |r| r.out);
    }
    rules::failing_part(&text, max)
}

/// Let the agent read why the checks failed.
pub async fn fix(d: &Daemon, p: FixParams) -> Result<ShipLook> {
    let id = p.session;
    let _busy = Busy::begin(d, id)?;
    let (_, on) = project_of(d, id)?;
    let pr = refresh(d, id).await?;
    let failed = pr.checks.iter().filter(|c| c.state == CheckState::Failed);
    let failed: Vec<_> = failed.take(20).collect();
    if failed.is_empty() {
        return Err(said("No check has failed any more."));
    }
    let max = LOG_LETTERS / failed.len().min(LOGS);
    let mut logs = Vec::new();
    for (i, c) in failed.iter().enumerate() {
        let mut text = match c.job.filter(|_| i < LOGS) {
            Some(job) => log(d, on.as_ref(), &pr, job, max).await,
            None => String::new(),
        };
        if text.trim().is_empty() {
            text = crews::redact(&rules::visible(&c.said, 2000));
            if let Some(url) = &c.url {
                text = format!("{text}\nMore at {url}").trim().to_string();
            }
        }
        logs.push((c.name.clone(), text));
    }
    chats::send(d, id, rules::checks_message(&pr, &logs).as_str(), false)?;
    tell(d, id, |l| l.fixed = Some(pr.head.clone()));
    look(d, seen(id)).await
}

fn seen(session: Id) -> LookParams {
    LookParams {
        session,
        ..LookParams::default()
    }
}

/// Let the agent read what others wrote.
pub async fn remarks(d: &Daemon, p: RemarksParams) -> Result<ShipLook> {
    let id = p.session;
    let _busy = Busy::begin(d, id)?;
    let pr = followed(d, id)?;
    let all = pr.remarks.iter().filter(|r| match p.ids.is_empty() {
        true => !r.sent && !r.settled,
        false => p.ids.contains(&r.id),
    });
    let mine: Vec<_> = all.take(50).collect();
    if mine.is_empty() {
        return Err(said("There are no comments to send."));
    }
    let text = crews::redact(&rules::remarks_message(&pr, &mine));
    chats::send(d, id, text.as_str(), false)?;
    let mut now = followed(d, id)?;
    for r in &mut now.remarks {
        r.sent |= mine.iter().any(|m| m.id == r.id);
    }
    tell(d, id, |l| l.pr = Some(now.clone()));
    d.db(|s| s.follow_pr(id, &now, mellifer_store::now()))?;
    look(d, seen(id)).await
}

/// Merge it, or have GitHub do so later. Only ever because the user clicked.
pub async fn merge(d: &Daemon, p: MergeParams) -> Result<Merging> {
    let id = p.session;
    let _busy = Busy::begin(d, id)?;
    let (_, on) = project_of(d, id)?;
    let on = on.as_ref();
    let pr = refresh(d, id).await?;
    match pr.state {
        PrState::Merged => return Ok(Merging::Done),
        PrState::Closed => return Err(said("It was closed on GitHub.")),
        PrState::Open => {}
    }
    if pr.head != p.head {
        return Err(said(
            "There are newer commits in it than you saw. Look at it again.",
        ));
    }
    if !pr.ways.contains(&p.way) {
        return Err(said(format!("{} doesn’t allow this way.", pr.repo)));
    }
    if p.later {
        if !pr.can_auto {
            return Err(said(match pr.can_merge {
                true => {
                    "Nothing has to pass here before a merge, so GitHub would merge it now. Use \
                     Merge for that."
                }
                false => {
                    "GitHub doesn’t offer it for this pull request. In the repository’s settings \
                     it is called “Allow auto-merge”, and it needs a rule that checks have to pass."
                }
            }));
        }
        let with = json!({"id": pr.node, "way": p.way.as_str(), "head": pr.head});
        let r = graphql(d, on, &pr.host, AUTO_ON, with).await;
        r.map_err(|e| said(e.1))?;
        let _ = refresh(d, id).await;
        return Ok(Merging::Done);
    }
    if !pr.can_merge {
        return Err(said(pr.merge_note));
    }
    let (failed, pending) = (pr.failed(), pr.pending());
    if failed + pending > 0 && !p.anyway {
        let n = |n: usize| match n {
            1 => "1 check".to_string(),
            n => format!("{n} checks"),
        };
        let text = match (failed, pending) {
            (0, p) => format!("{} of it still running. Merge anyway?", n(p)),
            (f, 0) => format!("{} of it failed. Merge anyway?", n(f)),
            (f, p) => format!(
                "{} of it failed and {} still running. Merge anyway?",
                n(f),
                n(p)
            ),
        };
        return Ok(Merging::Ask { text });
    }
    let args = vec![
        "pr".into(),
        "merge".into(),
        pr.number.to_string(),
        format!("--repo={}/{}", pr.host, pr.repo),
        p.way.flag().into(),
        format!("--match-head-commit={}", pr.head),
    ];
    let r = gh(d, on, args, String::new()).await.map_err(said)?;
    // Whatever it said: this is how it is.
    let now = refresh(d, id).await;
    if r.ok || now.is_ok_and(|p| p.state == PrState::Merged) {
        return Ok(Merging::Done);
    }
    Err(said(wrong(&pr.host, on, &r.err).1))
}

/// Not when the checks pass, after all.
pub async fn dont_merge(d: &Daemon, p: StopParams) -> Result<ShipLook> {
    let id = p.session;
    let _busy = Busy::begin(d, id)?;
    let (_, on) = project_of(d, id)?;
    let pr = followed(d, id)?;
    let with = json!({"id": pr.node});
    let r = graphql(d, on.as_ref(), &pr.host, AUTO_OFF, with).await;
    let now = refresh(d, id).await?;
    if now.auto.is_some() {
        return Err(said(r.err().map_or(
            "GitHub still wants to merge it. Try again.".into(),
            |e| e.1,
        )));
    }
    look(d, seen(id)).await
}

/// Look no longer after it. On GitHub it stays as it is.
pub fn forget(d: &Daemon, p: StopParams) -> Result<()> {
    d.db(|s| s.forget_pr(p.session))?;
    tell(d, p.session, |l| {
        l.pr = None;
        (l.trouble, l.fixed) = (None, None);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_asked_only_as_often_as_somebody_can_use_it() {
        let (hour, day) = (3600, 24 * 3600);
        assert_eq!(pace(true, 5, 5), Some(20));
        assert_eq!(pace(false, 5, 5), Some(60));
        assert_eq!(pace(true, hour, 5), Some(60));
        assert_eq!(pace(false, hour, 5), Some(300));
        // A check that hangs.
        assert_eq!(pace(true, hour, 2 * day), Some(1800));
        assert_eq!(pace(false, 8 * day, 8 * day), None);
        assert_eq!(pace(false, u64::MAX, 8 * day), None);
        assert_eq!(pace(false, 1, 80 * day), Some(60));
    }

    #[test]
    fn whose_turn_it_is() {
        let mut a = All::default();
        assert_eq!(next(&a), None);
        let live = |state| Live {
            pr: Some(PullRequest {
                state,
                ..PullRequest::default()
            }),
            changed: mellifer_store::now(),
            tried: Some(Instant::now()),
            looked: Some(Instant::now()),
            ..Live::default()
        };
        a.live.insert(1, live(PrState::Merged));
        a.live.insert(2, Live::default());
        assert_eq!(next(&a), None, "merged, or none");
        a.live.insert(3, live(PrState::Open));
        let wait = |a: &All| next(a).unwrap().0.as_secs();
        assert_eq!((next(&a).unwrap().1, wait(&a)), (3, 60));
        a.slow = true;
        assert_eq!(wait(&a), 240);
        a.slow = false;
        for (n, secs) in [(1, 60), (3, 120), (6, 900), (90, 900)] {
            a.live.get_mut(&3).unwrap().failures = n;
            assert_eq!(wait(&a), secs, "{n}");
        }
        a.rest = Some(Instant::now() + Duration::from_secs(5000));
        assert!(wait(&a) > 4900);
    }

    #[test]
    fn a_secret_that_a_later_commit_removed_goes_out_too() {
        let key = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
        let part = |sign: &str, at: &str, from: &str, to: &str| {
            format!(
                "\u{1}\n:100644 100644 {from} {to} M\ta.ts\n\ndiff --git a/a.ts b/a.ts\nindex \
                 {from}..{to} 100644\n--- a/a.ts\n+++ b/a.ts\n@@ {at} @@\n{sign}const t = \
                 \"{key}\";\n"
            )
        };
        let (a, b) = ("1".repeat(40), "2".repeat(40));
        let diff = part("-", "-1 +0,0", &a, &b) + &part("+", "-0,0 +1", &b, &a);
        let s = State {
            diff: diff.into_bytes(),
            whole: true,
            files: vec!["a.ts".into(), "conf/.env".into()],
            ..State::default()
        };
        let w = warnings(&s);
        let got: Vec<_> = w.iter().map(|w| &w.path[..]).collect();
        assert_eq!(got, ["conf/.env", "a.ts"], "{w:?}");
        assert!(!format!("{w:?}").contains(&key));
    }

    #[test]
    fn a_name_that_is_free() {
        let mut s = State::default();
        assert_eq!(free_name(&s, "Fix the cart!"), "mellifer/fix-the-cart");
        assert_eq!(free_name(&s, "…"), "mellifer/task");
        s.branches = vec!["mellifer/task".into(), "mellifer/task-2".into()];
        assert_eq!(free_name(&s, ""), "mellifer/task-3");
    }
}
