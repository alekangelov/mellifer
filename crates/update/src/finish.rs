//! From one version to another: up, back by a click, and back by itself when
//! the other one doesn't come up.
//!
//! The version that runs does this, never the new one, which isn't known to
//! work yet. In order: the app closes, the service notes who was answering
//! and stops, the other version becomes current in one step, its service
//! starts (which copies the database before it changes it), its app starts
//! and says that it is up. Until then `state.json` says what to go back to,
//! and whoever finds that without somebody at work on it goes back.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use mellifer_protocol::{BEGAN, Client, PingResult, method, service_holds};
use serde_json::json;

use crate::place::{Failed, Kind, Old, Pending, Place, State, program, write_whole};
use crate::{Doing, Error, Result, database, failed, newer};

/// How the app comes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Open {
    /// It wasn't open.
    No,
    Window,
    /// It was put away, and nobody asked for it.
    Away,
}

/// How long each part may take.
#[derive(Debug, Clone, Copy)]
pub struct Waits {
    pub app_closes: Duration,
    pub service_stops: Duration,
    pub service_starts: Duration,
    pub app_starts: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Waits {
            app_closes: Duration::from_secs(20),
            // It gives agents 20 seconds itself.
            service_stops: Duration::from_secs(45),
            // A large database is copied and changed in it.
            service_starts: Duration::from_secs(180),
            app_starts: Duration::from_secs(60),
        }
    }
}

pub struct Work<'a> {
    pub place: &'a Place,
    /// The data folder.
    pub home: &'a Path,
    pub open: Open,
    /// The app that asked and is closing.
    pub app: Option<u32>,
    pub waits: Waits,
    /// A line for the log.
    pub say: &'a dyn Fn(&str),
}

fn wait(at_most: Duration, mut there: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + at_most;
    loop {
        if there() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn ping(home: &Path) -> Option<PingResult> {
    let mut c = Client::connect(&home.join("d.sock")).ok()?;
    c.wait_at_most(Duration::from_secs(5)).ok()?;
    c.call(method::PING, json!({})).ok()
}

/// Close the app of this data folder, if it is open. True if it was. It may
/// refuse: with unsaved files it asks the user.
pub fn close_app(home: &Path, app: Option<u32>, at_most: Duration) -> Result<bool> {
    let mut was = app.is_some();
    let mut gone = match app {
        Some(pid) => wait(at_most, || !mellifer_sys::runs(pid, "mellifer-app")),
        None => true,
    };
    #[cfg(windows)]
    {
        let name = crate::app_name(home);
        if mellifer_sys::app_listens(&name) {
            was = true;
            if app.is_none() {
                mellifer_sys::ask_to_quit(&name);
            }
            gone = wait(at_most, || !mellifer_sys::app_listens(&name));
        }
    }
    let _ = (home, &mut was, &mut gone);
    match gone {
        true => Ok(was),
        false => failed("Mellifer is still open. Close it and try again"),
    }
}

/// Wait until a service answers.
pub fn service_there(home: &Path, at_most: Duration) -> bool {
    wait(at_most, || ping(home).is_some())
}

/// Stop the service. With `go_on`, who is answering goes on when a service
/// starts again. True if one ran. One that has the data folder but doesn't
/// answer is an error: nobody else may touch the database then.
pub fn stop_service(home: &Path, go_on: bool, at_most: Duration) -> Result<bool> {
    let mut answer = ping(home);
    if answer.is_none() {
        // It may be starting, or about to be gone.
        wait(at_most, || {
            answer = ping(home);
            answer.is_some() || service_holds(home).is_none()
        });
    }
    let Some(p) = answer else {
        return match service_holds(home) {
            None => Ok(false),
            Some(_) => failed(
                "The background service is running but doesn’t answer. Restart the computer \
                 and try again",
            ),
        };
    };
    let mut c = Client::connect(&home.join("d.sock"))
        .map_err(|e| Error::Failed(format!("The background service doesn’t answer: {e}")))?;
    let _ = c.call::<_, bool>(method::SHUTDOWN, json!({"go_on": go_on}));
    let gone = || !mellifer_sys::runs(p.pid, "melliferd") && service_holds(home).is_none();
    match wait(at_most, gone) {
        true => Ok(true),
        false => failed("The background service didn’t stop in time"),
    }
}

/// Does the system start the service, and starts it again when asked?
fn managed(home: &Path) -> Option<Command> {
    let user = mellifer_sys::user_home()?;
    if home != user.join(mellifer_sys::product::data_folder()) {
        return None;
    }
    if cfg!(target_os = "macos") && crate::ID == "mellifer" {
        let l = "dev.mellifer.daemon";
        user.join(format!("Library/LaunchAgents/{l}.plist"))
            .is_file()
            .then_some(())?;
        let id = Command::new("/usr/bin/id").arg("-u").output().ok()?.stdout;
        let id = String::from_utf8(id).ok()?;
        let mut c = Command::new("/bin/launchctl");
        c.args(["kickstart", &format!("gui/{}/{l}", id.trim())]);
        return Some(c);
    }
    if cfg!(target_os = "linux") {
        let unit = format!("{}d.service", crate::ID);
        let ask = Command::new("systemctl")
            .args(["--user", "--quiet", "is-enabled", &unit])
            .stderr(Stdio::null())
            .status();
        let mut c = Command::new("systemctl");
        c.args(["--user", "start", &unit]);
        return ask.is_ok_and(|s| s.success()).then_some(c);
    }
    None
}

/// Start the service in `programs`. Its process, if that is known.
fn start_service(programs: &Path, home: &Path) -> Result<Option<u32>> {
    if let Some(mut c) = managed(home)
        && c.stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    {
        return Ok(None);
    }
    mellifer_sys::no_inherited_stdio();
    let mut c = Command::new(programs.join(program("melliferd")));
    c.args(["run", "--detach"])
        .env("MELLIFER_HOME", home)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let out = mellifer_sys::quiet(&mut c)
        .output()
        .doing(|| "The background service can’t be started".into())?;
    if !out.status.success() {
        return failed("The background service didn’t start");
    }
    let said = String::from_utf8_lossy(&out.stdout);
    let pid = said.split_once("(pid ").and_then(|(_, r)| {
        let n: String = r.chars().take_while(char::is_ascii_digit).collect();
        n.parse().ok()
    });
    Ok(pid)
}

/// Start the service of version `v` and wait until it answers as that one.
fn service_up(w: &Work, v: &str) -> std::result::Result<(), (String, Option<u32>)> {
    let r = service_up_once(w, v);
    // One of another version was just starting when we looked for a service to
    // stop, as right after an install or a sign-in.
    match ping(w.home) {
        Some(p) if r.is_err() && p.version != v => {
            stop_service(w.home, true, w.waits.service_stops).map_err(|e| (e.to_string(), None))?;
            service_up_once(w, v)
        }
        _ => r,
    }
}

fn service_up_once(w: &Work, v: &str) -> std::result::Result<(), (String, Option<u32>)> {
    let pid = start_service(&w.place.programs_of(v), w.home).map_err(|e| (e.to_string(), None))?;
    let mut other = None;
    let mut ended = false;
    let up = wait(w.waits.service_starts, || {
        // Asked before the ping: it may answer and then end.
        let lives = pid.is_none_or(|p| mellifer_sys::runs(p, "melliferd"));
        match ping(w.home) {
            Some(p) if p.version == v => return true,
            Some(p) => other = Some(p.version),
            None => {}
        }
        ended = !lives;
        ended || other.is_some()
    });
    match (up, other) {
        (_, Some(o)) => Err((
            format!("the background service is version {o}, not {v}"),
            pid,
        )),
        _ if ended => Err(("its background service ended right away".into(), pid)),
        (false, _) => Err(("its background service didn’t answer".into(), pid)),
        _ => Ok(()),
    }
}

/// What the app writes when its window is there and the service answered.
fn up_file(p: &Place) -> PathBuf {
    p.store.join("up")
}

/// For the app: this version works.
pub fn app_is_up(p: &Place) {
    if p.changes().is_ok() && p.state().pending.is_some() {
        let _ = write_whole(&up_file(p), crate::VERSION.as_bytes());
    }
}

fn start_app(w: &Work, v: &str, open: Open, more: &[&str]) -> Result<Option<Child>> {
    if open == Open::No {
        return Ok(None);
    }
    let dir = w.place.programs_of(v);
    let exe = dir.join(program("mellifer-app"));
    if !exe.is_file() {
        return failed(format!("the app of {v} is missing"));
    }
    mellifer_sys::no_inherited_stdio();
    let mut c;
    if w.place.kind == Kind::Bundle && w.place.root.join("Contents/MacOS") == dir {
        // As if from the Finder, so that macOS sees an app.
        c = Command::new("/usr/bin/open");
        c.arg("-n")
            .arg("--env")
            .arg(format!("MELLIFER_HOME={}", w.home.display()))
            .arg(&w.place.root);
        if open == Open::Away {
            c.args(["--args", "--away"]);
        } else if !more.is_empty() {
            c.arg("--args").args(more);
        }
    } else {
        c = Command::new(exe);
        c.env("MELLIFER_HOME", w.home);
        if open == Open::Away {
            c.arg("--away");
        }
        c.args(more);
    }
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = c.spawn().doing(|| "The app can’t be started".into())?;
    Ok(Some(child))
}

/// Start the app of version `v` and wait until it says that it is up.
fn app_up(w: &Work, v: &str) -> std::result::Result<(), (String, Option<Child>)> {
    let mut app = match start_app(w, v, w.open, &[]) {
        Ok(Some(c)) => c,
        Ok(None) => return Ok(()),
        Err(e) => return Err((e.to_string(), None)),
    };
    let is_app = w.place.kind != Kind::Bundle;
    let mut ended = false;
    let up = wait(w.waits.app_starts, || {
        let said = std::fs::read(up_file(w.place)).unwrap_or_default();
        if said == v.as_bytes() {
            return true;
        }
        ended = is_app && matches!(app.try_wait(), Ok(Some(_)));
        ended
    });
    match (up, ended) {
        (true, false) => Ok(()),
        (_, true) => Err(("its app ended right away".into(), None)),
        _ => Err(("its window didn’t come up".into(), Some(app))),
    }
}

// ------------------------------------------------------------- database

/// Which kind of database is there, as the programs of a version see it. 0:
/// none yet.
fn schema(programs: &Path, home: &Path) -> Result<u32> {
    let mut c = Command::new(programs.join(program("melliferd")));
    c.arg("schema").env("MELLIFER_HOME", home);
    c.stdin(Stdio::null()).stderr(Stdio::null());
    let out = mellifer_sys::quiet(&mut c)
        .output()
        .doing(|| "Couldn’t look at the database".into())?;
    let said = String::from_utf8_lossy(&out.stdout);
    match said.trim().parse() {
        Ok(n) if out.status.success() => Ok(n),
        _ => failed("Couldn’t look at the database"),
    }
}

pub(crate) fn in_use(e: &std::io::Error) -> bool {
    // 32, 33: somebody else has it open, or a part of it locked.
    e.kind() == std::io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(32 | 33))
}

/// Somebody else (a virus scanner, a search) may have a file open for a
/// moment, which Windows doesn't forgive.
pub(crate) fn patiently<T>(mut f: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    for i in 0..8 {
        match f() {
            Err(e) if cfg!(windows) && in_use(&e) => {
                std::thread::sleep(Duration::from_millis(50 << i.min(4)));
            }
            r => return r,
        }
    }
    f()
}

// -------------------------------------------------------------- changing

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

impl Work<'_> {
    /// Change to version `to`, which is in its folder already. On an error
    /// everything is as before, and that runs again.
    pub fn change(&self, to: &str) -> Result<()> {
        // Who only looks whether somebody is at it has the lock for a moment.
        let mut lock = self.place.lock();
        wait(Duration::from_secs(3), || {
            if matches!(lock, Err(Error::Busy)) {
                lock = self.place.lock();
            }
            !matches!(lock, Err(Error::Busy))
        });
        let may = lock.and_then(|l| self.may_change(to).map(|s| (l, s)));
        let (_lock, mut s) = may.map_err(|e| self.not_begun(e))?;
        let from = s.current.clone();
        (self.say)(&format!("from {from} to {to}"));
        close_app(self.home, self.app, self.waits.app_closes)?;
        let as_before = |e: Error| -> Error {
            (self.say)(&format!("nothing changed: {e}"));
            self.start_again(&from);
            e
        };
        stop_service(self.home, true, self.waits.service_stops).map_err(as_before)?;
        let kind = schema(&self.place.programs_of(&from), self.home).map_err(as_before)?;
        let back = newer(&from, to);
        for f in [up_file(self.place), self.home.join(BEGAN)] {
            match patiently(|| std::fs::remove_file(&f)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    let what = || format!("Couldn’t delete {}", f.display());
                    return Err(e).doing(what).map_err(as_before);
                }
                _ => {}
            }
        }
        let before = s.previous.clone();
        s.pending = Some(Pending {
            from: from.clone(),
            to: to.into(),
            schema: kind,
            copies: database::copies(self.home),
            aside: database::aside(self.home),
        });
        s.current = to.into();
        s.failed = None;
        if let Err(e) = self.place.make_current(&s) {
            let _ = self.settle(&mut s, &e.to_string());
            return Err(e);
        }
        let aside = s.pending.as_ref().map_or("", |p| &p.aside).to_string();
        let old = before.as_ref().filter(|b| back && b.version == to);
        if let Err(why) = self.come_up(to, kind, old, &aside) {
            (self.say)(&format!("{to} doesn’t work here: {why}"));
            if self.settle(&mut s, &why)? == to {
                return Ok(());
            }
            return failed(format!(
                "Mellifer {to} didn’t start here: {why}. You have {from} again, as before"
            ));
        }
        self.done(&mut s)
    }

    /// The version that `s.pending` leads to works: it stays.
    fn done(&self, s: &mut State) -> Result<()> {
        let Some(p) = s.pending.take() else {
            return Ok(());
        };
        if newer(&p.from, &p.to) {
            s.left = Some(p.from);
            s.previous = None;
            s.kept = Some(p.aside).filter(|a| self.home.join(a).is_file());
        } else {
            (s.left, s.kept) = (None, None);
            s.previous = Some(Old {
                version: p.from,
                schema: p.schema,
                at: now(),
                copy: database::made_since(self.home, p.schema, &p.copies),
            });
        }
        s.current = p.to;
        self.place.save(s)?;
        if let Some(c) = s.previous.as_ref().and_then(|o| o.copy.as_deref()) {
            database::forget_copies(self.home, c);
        }
        let _ = std::fs::remove_file(up_file(self.place));
        #[cfg(windows)]
        if let Err(e) = crate::windows::refresh(self.place, &s.current, false) {
            (self.say)(&format!("the start menu is as before: {e}"));
        }
        self.place.tidy();
        (self.say)(&format!("{} is up", s.current));
        Ok(())
    }

    /// `old`: what is known of `to`, if the user goes back to it.
    fn come_up(
        &self,
        to: &str,
        kind: u32,
        old: Option<&Old>,
        aside: &str,
    ) -> std::result::Result<(), String> {
        if let Some(old) = old {
            let copy = old.copy.as_ref().filter(|c| self.home.join(c).is_file());
            if let Some(c) = copy {
                database::go_back(self.home, c, aside).map_err(|e| e.to_string())?;
                (self.say)(&format!(
                    "the database is the one from before the update ({c}); the other is {aside}"
                ));
            } else if old.schema < kind && old.schema > 0 || old.copy.is_some() {
                return Err("it can’t read your chats, and there is no copy \
                            from before the update"
                    .into());
            }
        }
        service_up(self, to).map_err(|(why, pid)| {
            self.end_service(pid);
            why
        })?;
        app_up(self, to).map_err(|(why, app)| {
            if let Some(mut a) = app {
                // Ours, started a minute ago, and it shows nothing.
                let _ = a.kill();
                let _ = a.wait();
            }
            why
        })
    }

    /// The service we started doesn't work: it has to be gone before the one
    /// before can have the database.
    fn end_service(&self, pid: Option<u32>) {
        let stopped = stop_service(self.home, true, self.waits.service_stops);
        if let Some(pid) = pid
            && !matches!(stopped, Ok(true))
        {
            let _ = mellifer_sys::end_stuck(pid, "melliferd");
        }
    }

    fn may_change(&self, to: &str) -> Result<State> {
        let mut s = self.place.state();
        if s.pending.is_some() {
            self.settle(&mut s, "it was cut off")?;
        }
        if s.current == to {
            return failed(format!("Mellifer {to} is current already"));
        }
        if !self.place.has(to) {
            return failed(format!("Mellifer {to} isn’t here"));
        }
        Ok(s)
    }

    /// The app that asked for the change has quit by now, or is about to. It
    /// comes back, unless somebody else is changing versions and opens it.
    fn not_begun(&self, e: Error) -> Error {
        if let Some(pid) = self.app
            && !matches!(e, Error::Busy)
            && wait(self.waits.app_closes, || {
                !mellifer_sys::runs(pid, "mellifer-app")
            })
        {
            let _ = start_app(self, &self.place.state().current, self.open, &[]);
        }
        e
    }

    /// Nobody has the database after this.
    pub(crate) fn clear_service(&self) -> Result<()> {
        let Err(e) = stop_service(self.home, true, self.waits.service_stops) else {
            return Ok(());
        };
        (self.say)(&e.to_string());
        let pid = ping(self.home).map(|p| p.pid);
        if let Some(pid) = pid.or(service_holds(self.home).flatten()) {
            let _ = mellifer_sys::end_stuck(pid, "melliferd");
        }
        match wait(Duration::from_secs(5), || {
            service_holds(self.home).is_none() && ping(self.home).is_none()
        }) {
            true => Ok(()),
            false => Err(e),
        }
    }

    /// The database as it was before the change `p` began, as far as that
    /// change did something to it.
    pub(crate) fn database_back(&self, p: &Pending) -> Result<()> {
        if newer(&p.from, &p.to) {
            let old = self.place.state().previous;
            let copy = old.and_then(|o| o.copy);
            return database::undo_back(self.home, &p.aside, copy.as_deref());
        }
        let Some(copy) = database::made_since(self.home, p.schema, &p.copies) else {
            return Ok(());
        };
        // It came so far that it may have sent what was waiting.
        let began = self.home.join(BEGAN).exists();
        database::undo_update(self.home, &copy, began)?;
        (self.say)(&format!("the database is the copy from before ({copy})"));
        Ok(())
    }

    /// Which version it is after a change that didn't work: the one from
    /// before, or if that can't be brought back, the other one after all.
    /// Otherwise the user gets a window that says why, and what to do.
    fn settle(&self, s: &mut State, why: &str) -> Result<String> {
        let Some(p) = s.pending.clone() else {
            return Ok(s.current.clone());
        };
        (self.say)(&format!("back to {}: {why}", p.from));
        let Err(e) = self.prepare_back(s, &p) else {
            return self
                .go_back(s, &p, why)
                .inspect_err(|e| self.trouble(&p, e))
                .map(|()| p.from);
        };
        (self.say)(&format!("{} can’t come back: {e}", p.from));
        match self.go_on(s, &p) {
            Ok(()) => Ok(p.to),
            Err(other) => {
                (self.say)(&format!("nor does {} work: {other}", p.to));
                self.trouble(&p, &e);
                Err(e)
            }
        }
    }

    /// Until this is done, nothing of the version from before runs.
    fn prepare_back(&self, s: &mut State, p: &Pending) -> Result<()> {
        // First: a service of the other version that is only just starting
        // looks at this, and ends.
        s.current = p.from.clone();
        self.place.make_current(s)?;
        self.clear_service()?;
        self.database_back(p)
    }

    fn go_back(&self, s: &mut State, p: &Pending, why: &str) -> Result<()> {
        // On a Mac a late service of the other version isn't told apart from
        // the right one before it runs.
        for _ in 0..3 {
            let Err((e, _)) = service_up(self, &p.from) else {
                break;
            };
            (self.say)(&format!("{}: {e}", p.from));
            if ping(self.home).is_none_or(|n| n.version == p.from) {
                break;
            }
            self.clear_service()?;
            self.database_back(p)?;
        }
        s.pending = None;
        s.failed = Some(Failed {
            version: p.to.clone(),
            why: why.into(),
        });
        self.place.save(s)?;
        #[cfg(windows)]
        let _ = crate::windows::refresh(self.place, &p.from, false);
        if let Err(e) = start_app(self, &p.from, self.open, &[]) {
            (self.say)(&format!("{}: {e}", p.from));
        }
        Ok(())
    }

    /// Finish the change `p`, if the database that is there now is a whole one
    /// that its version reads.
    fn go_on(&self, s: &mut State, p: &Pending) -> Result<()> {
        if !self.place.has(&p.to) || !self.home.join("mellifer.db").is_file() {
            return failed(format!("{} or the database isn’t there", p.to));
        }
        s.current = p.to.clone();
        self.place.make_current(s)?;
        if ping(self.home).is_none_or(|n| n.version != p.to) {
            self.clear_service()?;
            schema(&self.place.programs_of(&p.to), self.home)?;
            if let Err((why, pid)) = service_up(self, &p.to) {
                self.end_service(pid);
                return failed(why);
            }
        }
        let up = std::fs::read(up_file(self.place)).unwrap_or_default();
        if up == p.to.as_bytes() {
            // Its window was there already.
            let _ = start_app(self, &p.to, self.open, &[]);
        } else if let Err((why, app)) = app_up(self, &p.to) {
            if let Some(mut a) = app {
                let _ = a.kill();
                let _ = a.wait();
            }
            return failed(why);
        }
        self.done(s)
    }

    /// Neither version can be started. Never without a word.
    fn trouble(&self, p: &Pending, e: &Error) {
        if self.open == Open::No {
            return;
        }
        let say = e.help();
        let shown = [&p.from, &p.to].into_iter().any(|v| {
            matches!(
                start_app(self, v, Open::Window, &[TROUBLE, &say]),
                Ok(Some(_))
            )
        });
        #[cfg(windows)]
        if !shown {
            mellifer_sys::setup::say(crate::NAME, &say, true);
        }
        let _ = shown;
    }

    /// The version that worked before, as it was.
    fn start_again(&self, v: &str) {
        if ping(self.home).is_none() && service_holds(self.home).is_some() {
            (self.say)("the background service hangs");
        } else if let Err((e, _)) = service_up(self, v) {
            (self.say)(&format!("{v}: {e}"));
        }
        if let Err(e) = start_app(self, v, self.open, &[]) {
            (self.say)(&format!("{v}: {e}"));
        }
    }

    /// A change was cut off, by a power cut or a crash. True if there was one.
    /// If its version runs and answers, it is finished; otherwise it is undone.
    pub fn recover(&self) -> Result<bool> {
        let _lock = match self.place.lock() {
            Err(e @ Error::Io { .. }) => {
                let s = self.place.state();
                if let Some(p) = &s.pending {
                    self.trouble(p, &e);
                }
                return Err(e);
            }
            r => r?,
        };
        let mut s = self.place.state();
        let Some(p) = s.pending.clone() else {
            return Ok(false);
        };
        if s.current == p.to && ping(self.home).is_some_and(|n| n.version == p.to) {
            (self.say)(&format!("{} was cut off, but runs", p.to));
            match self.go_on(&mut s, &p) {
                Ok(()) => return Ok(true),
                Err(e) => (self.say)(&e.to_string()),
            }
        }
        self.settle(&mut s, "it was cut off")?;
        Ok(true)
    }
}

/// Tells the app to show what is wrong and nothing else.
pub const TROUBLE: &str = "--trouble";

/// Is there a change that nobody is at any more? Whoever starts then runs
/// `mellifer-setup recover` first.
pub fn cut_off(p: &Place) -> bool {
    p.changes().is_ok() && p.state().pending.is_some() && !at_work(p)
        // Over in between.
        && p.state().pending.is_some()
}

/// The setup program that ends a change that was cut off: of either version,
/// for files can be lost.
pub fn recoverer(p: &Place) -> Option<PathBuf> {
    let s = p.state();
    let cut = s.pending?;
    [cut.from, cut.to]
        .iter()
        .map(|v| p.programs_of(v).join(program("mellifer-setup")))
        .find(|f| f.is_file())
}

/// Hand the change to a process of its own that outlives the app and the
/// service: the setup program of the version that runs.
pub fn hand_over(p: &Place, args: &[&str]) -> Result<()> {
    let now = p.programs_of(&p.state().current);
    let now = now.join(program("mellifer-setup"));
    let mut c = Command::new(recoverer(p).unwrap_or(now));
    c.args(args)
        .env("MELLIFER_HOME", mellifer_protocol::home_dir())
        .current_dir(&p.store)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    mellifer_sys::no_inherited_stdio();
    mellifer_sys::quiet(&mut c)
        .spawn()
        .map(|_| ())
        .doing(|| "The update can’t be started".into())
}

/// Somebody changes versions right now.
pub fn at_work(p: &Place) -> bool {
    matches!(p.lock(), Err(Error::Busy))
}
