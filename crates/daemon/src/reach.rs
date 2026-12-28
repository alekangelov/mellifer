//! Telling the user something while they are away, and hearing their answer.
//!
//! Off until the user switches it on. What is worth telling is collected from
//! the database ([`collect`]) into an outbox there, and each way ([`Carrier`])
//! takes it from the outbox. Only Telegram brings answers back
//! ([`telegram::listen`]).
//!
//! Whoever holds the user's phone, or the bot's key, must be able to do as
//! little as possible:
//! - there is no open port: this computer asks, nobody can call it;
//! - one account is listened to, in its private chat. Everybody else gets no
//!   answer at all, not even that there is one;
//! - a button is a random word that works once, under its own message, for
//!   what that message showed. The bot's key alone makes no valid button;
//! - a yes is "this once", to a command that was shown to the last sign. What
//!   is allowed is decided in `core/src/reach.rs`, not here;
//! - there is no way from here to modes, settings, boxes, files or new chats.
//!   Do not add a general one: every word has its own arm in `telegram.rs`.

mod ntfy;
mod telegram;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::io::Write as _;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{Local, TimeZone, Timelike};
use mellifer_core::asks::{START, START_NOTE};
use mellifer_core::attention::{DEFAULT_DAYS, Kind, attention};
use mellifer_core::ends::How;
use mellifer_core::phone::{CODE_ABC, CODE_LEN};
use mellifer_core::reach::{self as rules, AT_ONCE, News, SAID, Settings, Way, What};
use mellifer_core::{GoalStatus, Id, Project, Session};
use mellifer_protocol::RpcError;
use mellifer_protocol::reach::{
    KeyParams, NTFY, NtfyParams, NtfyView, OFF, PAIR, ReachCode, ReachView, SET, STATUS, SetParams,
    TELEGRAM, TEST, TelegramView, WayParams,
};
use mellifer_store::{Link, Waits};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;

use crate::api::{R, ok, params};
use crate::{Daemon, Error, Result, acp};

/// Where the user says yes to what a project's files start: nowhere else.
const IN_APP: &str = "Read and allow them on your computer: in Mellifer, or with `mellifer allow`.";
/// Nobody has touched the computer for this long: they are away.
const STILL: Duration = Duration::from_secs(120);
/// News waits this many seconds for more, to be told together.
const GATHER: i64 = 2;
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// Goals are read whole, so not that often.
const GOALS_EVERY: Duration = Duration::from_secs(5);
const CODE_LIVES: Duration = Duration::from_secs(10 * 60);
/// Wrong codes from everybody together that end a code.
const CODE_TRIES: u32 = 20;
/// Lines in a message that tells of many things.
const LINES: usize = 12;

#[derive(Default)]
pub struct Reach {
    /// Held while something is put into the outbox, while what came in is
    /// checked and done, and while a way is switched on or off. Taken before
    /// the chats and the store.
    gate: Mutex<()>,
    now: Mutex<Now>,
    /// The settings changed: whoever waits looks again.
    changed: watch::Sender<u64>,
    /// The network is back.
    back: watch::Sender<u64>,
}

#[derive(Default)]
struct Now {
    settings: Option<Settings>,
    code: Option<Code>,
    trouble: BTreeMap<Way, String>,
    /// Tests: where Telegram is, and how long nobody touched the computer.
    telegram_at: Option<String>,
    idle: Option<Option<Duration>>,
}

struct Code {
    code: String,
    until: Instant,
    tries: u32,
}

fn now(d: &Daemon) -> MutexGuard<'_, Now> {
    d.inner.reach.now.lock().unwrap_or_else(|p| p.into_inner())
}

fn gate(d: &Daemon) -> MutexGuard<'_, ()> {
    d.inner.reach.gate.lock().unwrap_or_else(|p| p.into_inner())
}

fn bad(e: impl Into<String>) -> Error {
    Error::Invalid(e.into())
}

/// For tests: a Telegram on this computer.
pub fn set_telegram(d: &Daemon, at: &str) {
    now(d).telegram_at = Some(at.into());
}

/// For tests: how long nobody has touched the computer, if that can be told.
pub fn set_idle(d: &Daemon, idle: Option<Duration>) {
    now(d).idle = Some(idle);
}

// ---- settings ----

fn settings(d: &Daemon) -> Result<Settings> {
    if let Some(s) = &now(d).settings {
        return Ok(s.clone());
    }
    let s = d.db(|s| s.reach())?;
    now(d).settings = Some(s.clone());
    Ok(s)
}

/// With the gate held.
fn store(d: &Daemon, s: Settings) -> Result<()> {
    d.db(|x| x.set_reach(&s))?;
    now(d).settings = Some(s);
    tell_changed(d);
    Ok(())
}

fn tell_changed(d: &Daemon) {
    d.inner.reach.changed.send_modify(|n| *n += 1);
}

/// The first way is switched on: what is so already is no news.
fn begin(d: &Daemon, before: &Settings) -> Result<()> {
    if before.ways().is_empty() {
        let (all, goals) = so_now(d, before, true)?;
        let mut keys: Vec<String> = all.into_iter().map(|n| n.key).collect();
        keys.extend(goals);
        d.db(|s| s.begin_reach(&keys))?;
    }
    Ok(())
}

/// A bot's key or a server's password. It is in no log and no error.
#[derive(Clone)]
struct Key(String);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(…)")
    }
}

fn key_file(d: &Daemon, w: Way) -> PathBuf {
    let name = match w {
        Way::Telegram => "telegram-token",
        Way::Ntfy => "ntfy-token",
    };
    d.config().home.join(name)
}

/// Kept like the Hetzner one: a file of its own that only the user can read.
fn save_key(d: &Daemon, w: Way, key: &str) -> Result<()> {
    let to = key_file(d, w);
    if key.is_empty() {
        return forget_key(d, w);
    }
    let write = || {
        // Made for the user alone, and never half there.
        let mut f = tempfile::NamedTempFile::new_in(&d.config().home)?;
        f.write_all(key.as_bytes())?;
        f.as_file().sync_all()?;
        f.persist(&to).map_err(|e| e.error)
    };
    write().map_err(|e| bad(format!("The key couldn't be saved: {e}")))?;
    Ok(())
}

fn forget_key(d: &Daemon, w: Way) -> Result<()> {
    match std::fs::remove_file(key_file(d, w)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(bad(format!("The key couldn't be deleted: {e}")))
        }
        _ => Ok(()),
    }
}

fn key(d: &Daemon, w: Way) -> Option<Key> {
    let t = std::fs::read_to_string(key_file(d, w)).ok()?;
    let t = t.trim();
    (!t.is_empty()).then(|| Key(t.into()))
}

pub async fn handle(d: &Daemon, m: &str, p: &Value) -> Option<R> {
    async fn done(d: &Daemon, r: Result<()>) -> R {
        r?;
        ok(view(d)?)
    }
    fn read<T: serde::de::DeserializeOwned>(p: &Value) -> std::result::Result<T, RpcError> {
        params(p.clone())
    }
    let r = match m {
        STATUS => Ok(()),
        TELEGRAM => match read::<KeyParams>(p) {
            Ok(p) => telegram::set_key(d, &p.key).await,
            Err(e) => return Some(Err(e)),
        },
        PAIR => telegram::new_code(d),
        NTFY => match read::<NtfyParams>(p) {
            Ok(p) => set_ntfy(d, &p),
            Err(e) => return Some(Err(e)),
        },
        SET => match read::<SetParams>(p) {
            Ok(p) => set(d, &p),
            Err(e) => return Some(Err(e)),
        },
        TEST => match read::<WayParams>(p) {
            Ok(p) => test(d, p.way).await,
            Err(e) => return Some(Err(e)),
        },
        OFF => match read::<WayParams>(p) {
            Ok(p) => cut_off(d, p.way),
            Err(e) => return Some(Err(e)),
        },
        _ => return None,
    };
    Some(done(d, r).await)
}

pub fn view(d: &Daemon) -> Result<ReachView> {
    let set = settings(d)?;
    let waiting = |w| d.db(|s| Ok(s.outbox(w)?.len() as u32));
    let (telegram, ntfy) = (waiting(Way::Telegram)?, waiting(Way::Ntfy)?);
    let knows_away = idle(d).is_some();
    let mut n = now(d);
    if n.code.as_ref().is_some_and(|c| c.until <= Instant::now()) {
        n.code = None;
    }
    let trouble = |w| n.trouble.get(&w).cloned();
    Ok(ReachView {
        telegram: set.telegram.map(|t| TelegramView {
            code: n.code.as_ref().map(|c| ReachCode {
                code: format!("{}-{}", &c.code[..4], &c.code[4..]),
                url: format!("https://t.me/{}?start={}", t.bot, c.code),
                left: (c.until - Instant::now()).as_secs() as i64,
            }),
            bot: t.bot,
            user: t.user.map(|u| u.name),
            content: t.content,
            commands: t.commands,
            trouble: trouble(Way::Telegram),
            waiting: telegram,
        }),
        ntfy: set.ntfy.map(|n| NtfyView {
            server: n.server,
            topic: n.topic,
            content: n.content,
            trouble: trouble(Way::Ntfy),
            waiting: ntfy,
        }),
        only_away: set.only_away,
        knows_away,
        done: set.done,
        quiet: set.quiet,
    })
}

fn set(d: &Daemon, p: &SetParams) -> Result<()> {
    let _gate = gate(d);
    let mut s = settings(d)?;
    if let Some(on) = p.content {
        let there = match p.way {
            Some(Way::Telegram) => s.telegram.as_mut().map(|t| &mut t.content),
            Some(Way::Ntfy) => s.ntfy.as_mut().map(|n| &mut n.content),
            None => None,
        };
        *there.ok_or_else(|| bad("switch it on first"))? = on;
    }
    if let (Some(on), Some(t)) = (p.commands, &mut s.telegram) {
        t.commands = on;
    }
    if let Some(q) = p.quiet {
        if q.from >= 1440 || q.to > 1440 {
            return Err(bad("this is not a time of the day"));
        }
        s.quiet = q;
    }
    s.only_away = p.only_away.unwrap_or(s.only_away);
    s.done = p.done.unwrap_or(s.done);
    store(d, s)
}

fn set_ntfy(d: &Daemon, p: &NtfyParams) -> Result<()> {
    let server = rules::ntfy_server(&p.server).map_err(bad)?;
    let topic = match p.topic.trim() {
        "" => {
            // Easy to type, and nobody guesses it: 80 bits.
            let abc = b"abcdefghijkmnpqrstuvwxyz23456789";
            let r = random::<16>()?;
            let c: String = r.iter().map(|b| abc[usize::from(b % 32)] as char).collect();
            format!(
                "mellifer-{}-{}-{}-{}",
                &c[..4],
                &c[4..8],
                &c[8..12],
                &c[12..]
            )
        }
        t => t.to_string(),
    };
    if !rules::topic_ok(&topic) {
        return Err(bad(
            "A topic has letters, digits, - and _, and at most 64 of them.",
        ));
    }
    let token = p.token.trim();
    if token.len() > 200 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(bad("This is not an access token."));
    }
    let _gate = gate(d);
    let before = settings(d)?;
    save_key(d, Way::Ntfy, token)?;
    begin(d, &before)?;
    let ntfy = Some(rules::Ntfy {
        server,
        topic,
        content: false,
    });
    d.db(|s| s.add_audit("Messages through ntfy switched on"))?;
    now(d).trouble.remove(&Way::Ntfy);
    store(d, Settings { ntfy, ..before })
}

/// From here on nothing is sent this way and nothing that comes from it is
/// done, also not what is on its way right now.
pub fn cut_off(d: &Daemon, w: Way) -> Result<()> {
    let _gate = gate(d);
    let mut s = settings(d)?;
    match w {
        Way::Telegram => s.telegram = None,
        Way::Ntfy => s.ntfy = None,
    }
    d.db(|x| {
        x.cut_off(w, &s)?;
        x.add_audit(&format!("Messages through {} switched off", w.label()))
    })?;
    {
        let mut n = now(d);
        n.settings = Some(s);
        n.trouble.remove(&w);
        if w == Way::Telegram {
            n.code = None;
        }
    }
    tell_changed(d);
    forget_key(d, w)
}

async fn test(d: &Daemon, w: Way) -> Result<()> {
    if !settings(d)?.ways().contains(&w) {
        return Err(bad("switch it on first"));
    }
    let l = Letter {
        title: "It works.".into(),
        text: "Mellifer will tell you here when an agent needs you.".into(),
        loud: true,
        link: crate::phone::url(d),
        ..Default::default()
    };
    match post(d, w, l).await {
        Ok(_) => {
            now(d).trouble.remove(&w);
            d.inner.reach.back.send_modify(|n| *n += 1);
            Ok(())
        }
        Err(f) => Err(bad(f.words(w))),
    }
}

// ---- what happened ----

fn idle(d: &Daemon) -> Option<Duration> {
    let fake = now(d).idle;
    // Nobody sits at a box, whatever it says.
    let look = || (!d.inner.always_on).then(mellifer_sys::idle).flatten();
    fake.unwrap_or_else(look)
}

struct Names(HashMap<Id, (Session, Project)>);

impl Names {
    fn new(d: &Daemon) -> Result<Names> {
        d.db(|s| {
            let projects: HashMap<Id, Project> =
                s.projects()?.into_iter().map(|p| (p.id, p)).collect();
            let all = s.sessions()?.into_iter().filter(|s| s.kind.is_chat());
            Ok(Names(
                all.filter_map(|s| {
                    let p = projects.get(&s.project_id)?.clone();
                    Some((s.id, (s, p)))
                })
                .collect(),
            ))
        })
    }

    /// News about chat `id`, without what it is.
    fn news(&self, id: Id, what: What, key: impl FnOnce(i64) -> String) -> Option<News> {
        let (s, p) = self.0.get(&id)?;
        Some(News {
            key: key(s.created_at),
            what,
            place: place(p),
            agent: agent(s),
            chat: Some((id, s.created_at)),
            end: 0,
            question: None,
            ask: Default::default(),
            title: s.title.clone(),
            text: String::new(),
            resumes_at: None,
            at: mellifer_store::now(),
        })
    }
}

fn place(p: &Project) -> String {
    match &p.box_name {
        Some(b) => format!("{} on {b}", p.name),
        None => p.name.clone(),
    }
}

fn agent(s: &Session) -> String {
    s.kind.agent().map_or("", |a| a.label()).to_string()
}

/// The chat's end the user has to look at that `s.held` says: the plan's limit
/// is used up until then.
fn limits(d: &Daemon) -> Result<Vec<(Id, i64)>> {
    let held = d.db(|s| s.held())?;
    let at = |t: &str| serde_json::from_str::<Value>(t).ok()?["resume_at"].as_i64();
    Ok(held
        .into_iter()
        .filter_map(|(id, h)| Some((id, at(&h)?)))
        .collect())
}

/// What is so right now and was told or not: questions, limits, goals. The
/// second is the keys of the goals, when `goals` are to be looked at.
fn so_now(d: &Daemon, _set: &Settings, goals: bool) -> Result<(Vec<News>, HashSet<String>)> {
    let (questions, limits) = (acp::questions(d), limits(d)?);
    let mut out = Vec::new();
    if !questions.is_empty() || !limits.is_empty() {
        let names = Names::new(d)?;
        for q in questions {
            let key = |made| format!("ask:{}:{made}:{}", q.session, q.id);
            if let Some(mut n) = names.news(q.session, What::Question, key) {
                n.ask = q.kind;
                n.question = Some(q.id.clone());
                n.text = q.words();
                out.push(n);
            }
        }
        for (id, at) in limits {
            let key = |made| format!("limit:{id}:{made}:{at}");
            if let Some(mut n) = names.news(id, What::Limit, key) {
                n.resumes_at = Some(at);
                out.push(n);
            }
        }
    }
    let mut keys = HashSet::new();
    if goals {
        for n in goals_now(d)? {
            keys.insert(n.key.clone());
            out.push(n);
        }
    }
    Ok((out, keys))
}

fn goals_now(d: &Daemon) -> Result<Vec<News>> {
    let (mut goals, mut runs, mut crews) = (Vec::new(), Vec::new(), BTreeMap::new());
    d.db(|s| {
        for c in s.crews()? {
            for g in s.goals(Some(c.id), false)? {
                runs.extend(s.runs_for_goal(g.id)?);
                goals.push(g);
            }
            crews.insert(c.id, c.name);
        }
        Ok(())
    })?;
    let at = mellifer_store::now();
    let items = attention(&goals, &runs, &crews, at, DEFAULT_DAYS);
    let mut out = Vec::new();
    for i in items {
        let Some(g) = goals.iter().find(|g| g.id == i.goal_id) else {
            continue;
        };
        let by_user = g.status == GoalStatus::Paused && g.note.as_deref() == Some("paused by you");
        let until = crate::limits::waits_until(g);
        let start = g.status == GoalStatus::Paused && g.note.as_deref() == Some(START_NOTE);
        let what = match i.kind {
            Kind::GoalPaused if by_user => continue,
            Kind::GoalPaused if until.is_some() => What::Limit,
            Kind::GoalFailed | Kind::BudgetReached | Kind::GoalPaused | Kind::RunStopped => {
                What::GoalStuck
            }
            Kind::PrReady | Kind::BranchReady => What::GoalReady,
            _ => continue,
        };
        out.push(News {
            key: format!("goal:{}:{}:{}", g.id, g.created_at, i.kind.as_str()),
            what,
            place: i.place,
            agent: String::new(),
            chat: None,
            end: 0,
            question: None,
            ask: Default::default(),
            title: i.title,
            text: match start {
                true => format!("{}. {IN_APP}", i.reason),
                false => i.reason,
            },
            resumes_at: until,
            at,
        });
    }
    Ok(out)
}

/// Put what is new into the outbox. Nothing is read while nothing is on.
pub fn collect(d: &Daemon, goals: bool) -> Result<()> {
    let _gate = gate(d);
    let set = settings(d)?;
    let ways = set.ways();
    if ways.is_empty() {
        return Ok(());
    }
    let ends = d.db(|s| s.new_ends())?;
    let last = ends.last().map_or(0, |e| e.id);
    let (mut all, keys) = so_now(d, &set, goals)?;
    if !ends.is_empty() {
        let names = Names::new(d)?;
        for e in ends {
            let what = match e.how {
                How::Stopped => continue,
                How::Done if !set.done => continue,
                How::Done => What::Done,
                How::Failed => What::Failed,
                How::Asks => What::Asks,
            };
            let key = |_| format!("end:{}", e.id);
            if let Some(mut n) = names.news(e.session_id, what, key) {
                (n.end, n.text, n.at) = (e.id, e.text, e.at);
                all.push(n);
            }
        }
    }
    if all.is_empty() && last == 0 && !goals {
        return Ok(());
    }
    d.db(|s| s.add_news(&all, &ways, last, goals.then_some(&keys)))?;
    Ok(())
}

/// Whether `n` still needs the user: not looked at, not answered.
fn still_so(d: &Daemon, n: &News, limits: &[(Id, i64)]) -> Result<bool> {
    let chat = match n.chat {
        None => return d.db(|s| s.was_told(&n.key)),
        Some((id, made)) => match d.db(|s| s.session(id)) {
            Ok(s) if s.created_at == made => id,
            _ => return Ok(false),
        },
    };
    Ok(match (n.what, &n.question) {
        (What::Question, Some(q)) => question(d, chat, q).is_some(),
        (What::Limit, _) => limits
            .iter()
            .any(|l| (l.0, Some(l.1)) == (chat, n.resumes_at)),
        _ => d.db(|s| s.seen_end(chat))? < n.end,
    })
}

fn question(d: &Daemon, chat: Id, id: &str) -> Option<mellifer_core::asks::Question> {
    let mut all = acp::questions(d).into_iter();
    all.find(|q| q.session == chat && q.id == id)
}

/// What is to be sent this way now. What is over is thrown away.
fn due(d: &Daemon, w: Way) -> Result<Vec<Waits>> {
    let set = settings(d)?;
    if !set.ways().contains(&w) {
        return Ok(Vec::new());
    }
    let all = d.db(|s| s.outbox(w))?;
    if all.is_empty() {
        return Ok(all);
    }
    let limits = limits(d)?;
    // Of a chat that answered three times only the last end counts.
    let mut last: HashMap<Id, Id> = HashMap::new();
    for n in all.iter().map(|x| &x.news).filter(|n| n.end > 0) {
        if let Some((chat, _)) = n.chat {
            let e = last.entry(chat).or_default();
            *e = n.end.max(*e);
        }
    }
    let mut out = Vec::new();
    let (mut over, mut unasked) = (Vec::new(), Vec::new());
    for x in all {
        let newer = x.news.end > 0 && x.news.chat.is_some_and(|c| last[&c.0] > x.news.end);
        if !newer && still_so(d, &x.news, &limits)? {
            out.push(x);
        } else if x.news.what == What::Question && !x.trying {
            // A box may ask it again after a restart.
            unasked.push(x);
        } else {
            over.push(x);
        }
    }
    if !over.is_empty() || !unasked.is_empty() {
        d.db(|s| {
            s.end_news(&over.iter().collect::<Vec<_>>(), false)?;
            s.end_news(&unasked.iter().collect::<Vec<_>>(), true)
        })?;
    }
    let t = Local::now();
    let minute = (t.hour() * 60 + t.minute()) as u16;
    let here = set.only_away && idle(d).is_some_and(|i| i < STILL);
    let fresh = |x: &Waits| mellifer_store::now() - x.at < GATHER;
    if here || set.quiet.now(minute) || out.first().is_some_and(fresh) {
        return Ok(Vec::new());
    }
    Ok(out)
}

// ---- messages ----

/// What a button does. It is kept in the database, and all that leaves this
/// computer is a random word for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "lowercase")]
enum Does {
    /// Show all of a question.
    Show {
        question: String,
    },
    /// Answer it. A yes holds what was shown.
    Say {
        question: String,
        choice: String,
        #[serde(default)]
        yes: Option<String>,
    },
    /// Stop the answer that began after this end.
    Stop {
        end: Id,
    },
    /// A message whose chat wasn't clear.
    Send {
        text: String,
    },
    Open,
    Needs,
}

#[derive(Debug, Clone)]
struct Button {
    label: String,
    does: Does,
    chat: Option<(Id, i64)>,
}

/// A message on its way out.
#[derive(Debug, Clone, Default)]
struct Letter {
    title: String,
    text: String,
    /// Shown as it is, letter by letter.
    code: Option<String>,
    buttons: Vec<Vec<Button>>,
    /// Where a reply to it goes.
    chat: Option<(Id, i64)>,
    loud: bool,
    urgent: bool,
    /// A page that has more.
    link: Option<String>,
    /// The same for the same news, so that a service can tell a repeat.
    id: Option<String>,
    /// The message it answers.
    answers: Option<i64>,
}

/// A letter as a service gets it: each button with its random word.
struct Sealed {
    letter: Letter,
    buttons: Vec<Vec<(String, String)>>,
}

/// Why a message didn't get out.
#[derive(Debug, Clone, PartialEq)]
enum Fail {
    /// It never left.
    NotSent,
    /// The connection broke off: it may have arrived.
    Unsure,
    /// Too many messages; not before.
    Slow(Duration),
    /// The service won't have any from us until the user does something.
    Refused(String),
    /// It won't have this one.
    Bad(String),
}

impl Fail {
    fn words(&self, w: Way) -> String {
        let w = w.label();
        match self {
            Self::NotSent | Self::Unsure => {
                format!("{w} can't be reached. Is this computer online?")
            }
            Self::Slow(t) => format!(
                "{w} wants a pause of {} seconds after many messages.",
                t.as_secs()
            ),
            Self::Refused(e) | Self::Bad(e) => e.clone(),
        }
    }
}

type Sending<'a> = Pin<Box<dyn Future<Output = std::result::Result<i64, Fail>> + Send + 'a>>;

/// A service that takes messages to the user. A new one is a new file with
/// this, an arm in [`carrier`], and a [`Way`].
trait Carrier: Send + Sync {
    /// The message's number there, if it has one.
    fn send<'a>(&'a self, l: &'a Sealed) -> Sending<'a>;
    /// How long it wants between two messages.
    fn pause(&self) -> Duration;
}

fn carrier(d: &Daemon, w: Way) -> Result<Box<dyn Carrier>> {
    let off = || bad(format!("{} is switched off", w.label()));
    let set = settings(d)?;
    Ok(match w {
        Way::Telegram => {
            let user = set.telegram.and_then(|t| t.user).ok_or_else(off)?;
            Box::new(telegram::Bot::new(d)?.to(user.id))
        }
        Way::Ntfy => Box::new(ntfy::Topic::new(
            set.ntfy.ok_or_else(off)?,
            key(d, Way::Ntfy),
        )?),
    })
}

/// Without following anybody elsewhere: a key is only for who it was given to.
fn http(timeout: Duration) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent("mellifer")
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .build()
        .map_err(|_| bad("The network can't be used."))
}

/// The one way out: everything passes the filter for secrets here.
async fn post(d: &Daemon, w: Way, mut l: Letter) -> std::result::Result<i64, Fail> {
    let to = carrier(d, w).map_err(|e| Fail::Refused(e.to_string()))?;
    l.title = rules::safe(&l.title);
    l.text = rules::safe(&l.text);
    l.code = l.code.map(|c| rules::safe(&c));
    let mut links = Vec::new();
    if let Some(chat) = l.chat {
        links.push(Link {
            token: None,
            chat: Some(chat),
            does: String::new(),
        });
    }
    let mut buttons = Vec::new();
    for row in &l.buttons {
        let mut out = Vec::new();
        for b in row {
            let token = random::<16>().map_err(|e| Fail::Refused(e.to_string()))?;
            let token: String = token.iter().map(|b| format!("{b:02x}")).collect();
            links.push(Link {
                token: Some(token.clone()),
                chat: b.chat,
                does: serde_json::to_string(&b.does).unwrap_or_default(),
            });
            out.push((rules::safe(&b.label), token));
        }
        buttons.push(out);
    }
    let kept = |e: Error| Fail::Refused(e.to_string());
    let ids = match w {
        Way::Telegram => d.db(|s| s.add_links(&links)).map_err(kept)?,
        Way::Ntfy => Vec::new(),
    };
    let n = to.send(&Sealed { letter: l, buttons }).await?;
    if let Err(e) = d.db(|s| s.links_sent(&ids, n)) {
        eprintln!("melliferd: reach: {e}");
    }
    Ok(n)
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0; N];
    getrandom::fill(&mut b).map_err(|e| bad(format!("no random numbers: {e}")))?;
    Ok(b)
}

fn clock(at: Option<i64>) -> String {
    let t = at.and_then(|t| Local.timestamp_opt(t, 0).earliest());
    t.map_or("a later time".into(), |t| {
        let today = t.date_naive() == Local::now().date_naive();
        t.format(if today { "%H:%M" } else { "%a %H:%M" })
            .to_string()
    })
}

/// The end of a chat's last answer, as far as it is sent.
fn last_words(d: &Daemon, id: Id) -> Result<String> {
    let events = d.db(|s| s.session_events(id, (s.last_session_seq(id)? - 60).max(0), 100))?;
    let events: Vec<Value> = events
        .iter()
        .filter_map(|e| serde_json::from_str(&e.json).ok())
        .collect();
    let told = mellifer_core::ends::told(&events, "");
    Ok(rules::lines(&told.last, SAID))
}

fn letter(d: &Daemon, set: &Settings, w: Way, n: &News) -> Result<Letter> {
    if let (Some(chat), Some(q)) = (n.chat, &n.question) {
        return asked(d, set, w, n, chat, q, set.content(w));
    }
    let mut l = Letter {
        title: n.headline(&clock(n.resumes_at)),
        chat: n.chat,
        loud: true,
        urgent: n.what.is_urgent(),
        ..Default::default()
    };
    if set.content(w) {
        let said = match (n.what, n.chat) {
            (What::Done | What::Asks, Some((id, _))) => last_words(d, id)?,
            _ => rules::lines(&n.text, SAID),
        };
        l.text = format!("{}\n\n{said}", rules::line(&n.title)).trim().into();
    } else if n.chat.is_some() && w == Way::Telegram && n.what != What::Limit {
        l.text = "Reply to this message to go on with it.".into();
    }
    Ok(l)
}

/// A question: whole when the user wants that sent, and then with a yes.
fn asked(
    d: &Daemon,
    set: &Settings,
    w: Way,
    n: &News,
    chat: (Id, i64),
    q: &str,
    show: bool,
) -> Result<Letter> {
    let mut l = Letter {
        title: n.headline(""),
        chat: Some(chat),
        loud: true,
        urgent: true,
        ..Default::default()
    };
    let Some(q) = question(d, chat.0, q) else {
        l.text = "It was answered already.".into();
        return Ok(l);
    };
    let offer = rules::offer(&q);
    let button = |label: &str, does| Button {
        label: label.into(),
        does,
        chat: Some(chat),
    };
    let say = |choice: &String, yes: Option<String>| Does::Say {
        question: q.id.clone(),
        choice: choice.clone(),
        yes,
    };
    let mut row = Vec::new();
    let allowed = set.telegram.as_ref().is_some_and(|t| t.commands);
    let on_computer = "It can only be allowed at your computer";
    match (&offer.whole, show) {
        (Some(whole), true) => {
            // Over the block: no command can write there.
            l.text = offer.about.clone();
            l.code = Some(whole.clone());
            if let Some(once) = offer.once.as_ref().filter(|_| allowed) {
                row.push(button("Allow once", say(once, offer.seen())));
            } else if w == Way::Telegram {
                l.text += &format!("\n{on_computer}.");
            }
        }
        (Some(_), false) if w == Way::Telegram => {
            let id = q.id.clone();
            row.push(button("Show it", Does::Show { question: id }));
        }
        (None, _) if w == Way::Telegram || q.id.starts_with(START) => {
            l.text = rules::why_not(&q).into();
        }
        _ => {}
    }
    if let Some(no) = &offer.no {
        row.push(button("No", say(no, None)));
    }
    l.text = l.text.trim().into();
    l.buttons.push(row);
    Ok(l)
}

/// Many things in one message.
fn together(set: &Settings, w: Way, all: &[Waits]) -> Letter {
    let mut news: Vec<&News> = all.iter().map(|x| &x.news).collect();
    news.sort_by_key(|n| !n.what.is_urgent());
    let mut lines: Vec<String> = news
        .iter()
        .take(LINES)
        .map(|n| {
            let title = rules::line(&n.title);
            let more = if set.content(w) && !title.is_empty() {
                format!(" ({title})")
            } else {
                String::new()
            };
            format!("• {}{more}", n.headline(&clock(n.resumes_at)))
        })
        .collect();
    if news.len() > LINES {
        lines.push(format!("and {} more", news.len() - LINES));
    }
    Letter {
        title: format!("{} things happened.", news.len()),
        text: lines.join("\n"),
        buttons: vec![vec![Button {
            label: "What needs me".into(),
            does: Does::Needs,
            chat: None,
        }]],
        loud: true,
        urgent: news.iter().any(|n| n.what.is_urgent()),
        ..Default::default()
    }
}

/// Send one message, if there is something to say.
async fn step(d: &Daemon, w: Way) -> Result<Option<std::result::Result<(), Fail>>> {
    let mut all = due(d, w)?;
    if all.is_empty() {
        return Ok(None);
    }
    let set = settings(d)?;
    let mut l = if all.len() > AT_ONCE {
        together(&set, w, &all)
    } else {
        all.truncate(1);
        letter(d, &set, w, &all[0].news)?
    };
    if all.iter().any(|x| x.trying) && w == Way::Telegram {
        let again = "(The connection broke off, so you may have this twice.)";
        l.text = format!("{}\n{again}", l.text).trim().into();
    }
    if w == Way::Ntfy {
        let page = crate::phone::url(d);
        let chat = l.chat.map_or(String::new(), |c| format!("/chat/{}", c.0));
        l.link = page.map(|p| p + &chat);
    }
    // Of the newest: together with others it is another message.
    l.id = all.last().map(|x| format!("m{}-{}", x.id, all.len()));
    let ids: Vec<Id> = all.iter().map(|x| x.id).collect();
    d.db(|s| s.try_news(&ids, true))?;
    let r = post(d, w, l).await;
    match &r {
        Ok(_) => {
            d.db(|s| s.end_news(&all.iter().collect::<Vec<_>>(), false))?;
            now(d).trouble.remove(&w);
        }
        Err(f) => {
            if let Fail::Bad(e) = f {
                // It would be refused for ever, and hold up the others.
                eprintln!("melliferd: {} refused a message: {e}", w.label());
                d.db(|s| s.end_news(&all.iter().collect::<Vec<_>>(), false))?;
            } else if *f != Fail::Unsure {
                d.db(|s| s.try_news(&ids, false))?;
            }
            if settings(d)?.ways().contains(&w) {
                now(d).trouble.insert(w, f.words(w));
            }
        }
    }
    Ok(Some(r.map(|_| ())))
}

async fn send_all(d: Daemon, w: Way) {
    let mut changed = d.inner.reach.changed.subscribe();
    let mut back = d.inner.reach.back.subscribe();
    let mut failed = 0u32;
    loop {
        // What changed before is in this step.
        changed.mark_unchanged();
        back.mark_unchanged();
        let mut slow = false;
        let wait = match step(&d, w).await {
            Ok(None) => LOOK_EVERY,
            Ok(Some(Ok(()))) => {
                failed = 0;
                carrier(&d, w).map_or(LOOK_EVERY, |c| c.pause())
            }
            Ok(Some(Err(f))) => {
                failed += 1;
                match f {
                    Fail::Slow(t) => {
                        slow = true;
                        t
                    }
                    Fail::Refused(_) => Duration::from_secs(300),
                    _ => Duration::from_secs(1 << failed.min(6)),
                }
            }
            Err(e) => {
                eprintln!("melliferd: reach: {e}");
                Duration::from_secs(30)
            }
        };
        let until = tokio::time::Instant::now() + wait;
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(until) => break,
                _ = changed.changed(), if failed > 0 => {
                    // Asked to go slower, no other setting makes it faster.
                    if !slow || !settings(&d).is_ok_and(|s| s.ways().contains(&w)) {
                        break;
                    }
                }
                _ = back.changed(), if failed > 0 && !slow => break,
            }
        }
    }
}

/// Everything this does, for as long as the service runs.
pub async fn watch(d: Daemon) {
    let look = async {
        let mut goals: Option<Instant> = None;
        loop {
            let due = goals.is_none_or(|t| t.elapsed() >= GOALS_EVERY);
            if due {
                goals = Some(Instant::now());
            }
            if let Err(e) = collect(&d, due) {
                eprintln!("melliferd: reach: {e}");
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    };
    tokio::join!(
        look,
        send_all(d.clone(), Way::Telegram),
        send_all(d.clone(), Way::Ntfy),
        telegram::listen(d.clone())
    );
}

/// A code nobody guesses, that is easy to type.
fn new_code() -> Result<String> {
    Ok(random::<CODE_LEN>()?
        .iter()
        .map(|b| CODE_ABC[usize::from(b % 32)] as char)
        .collect())
}
