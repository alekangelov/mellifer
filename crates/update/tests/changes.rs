//! From one version to another with a made-up service and app, and every way
//! that can go wrong. This program is all of them: copied under the name of
//! one, it behaves as the files beside it say.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use mellifer_protocol::{BEGAN, GO_ON, RESTORED};
use mellifer_sys::{UnixListener, UnixStream};
use mellifer_update::finish::{Open, Waits, Work};
use mellifer_update::place::{MARK, Mark, Pending, Place, State, program};
use serde_json::{Value, json};

// ------------------------------------------------------ the made-up programs

fn me() -> (PathBuf, String) {
    let exe = std::env::current_exe().unwrap();
    let name = exe.file_stem().unwrap().to_string_lossy().into_owned();
    (exe.parent().unwrap().into(), name)
}

fn text(p: PathBuf) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

fn kind_of(home: &Path) -> u32 {
    let t = text(home.join("mellifer.db"));
    t.lines().next().and_then(|l| l.parse().ok()).unwrap_or(0)
}

fn log(home: &Path, line: &str) {
    let mut f = std::fs::File::options()
        .create(true)
        .append(true)
        .open(home.join("log"))
        .unwrap();
    writeln!(f, "{line}").unwrap();
}

// It has to outlive this process.
#[allow(clippy::zombie_processes)]
fn service(dir: &Path, args: &[String]) {
    let home = PathBuf::from(std::env::var_os("MELLIFER_HOME").unwrap());
    let version = Mark::of(dir).unwrap().version;
    let act = text(dir.join("service"));
    if args[0] == "schema" {
        return println!("{}", kind_of(&home));
    }
    if args.iter().any(|a| a == "--detach") {
        mellifer_sys::no_inherited_stdio();
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.arg("run")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let c = mellifer_sys::quiet(&mut c).spawn().unwrap();
        return println!("melliferd started (pid {})", c.id());
    }
    if act == "ends" {
        std::process::exit(1);
    }
    match &act[..] {
        "starts late" => std::thread::sleep(Duration::from_millis(700)),
        "starts later" => std::thread::sleep(Duration::from_millis(1500)),
        _ => {}
    }
    // As the real one: before it touches the database.
    let Ok(Some(_lock)) = mellifer_protocol::lock_service(&home) else {
        log(&home, &format!("{version} may not run"));
        std::process::exit(1);
    };
    let own: u32 = text(dir.join("kind")).parse().unwrap();
    let there = kind_of(&home);
    if there > own {
        log(&home, &format!("{version} can't read {there}"));
        std::process::exit(1);
    }
    if there < own {
        let db = home.join("mellifer.db");
        // As the store does it: under a name of its own.
        let name = |n: u32| match n {
            1 => format!("mellifer.db.v{there}"),
            n => format!("mellifer.db.v{there}-{n}"),
        };
        let free = (1..).map(|n| home.join(name(n))).find(|p| !p.exists());
        let _ = std::fs::copy(&db, free.unwrap());
        std::fs::write(&db, format!("{own}\nchanged by {version}")).unwrap();
    }
    if act == "ends late" {
        std::process::exit(1);
    }
    if act == "mute" {
        std::thread::sleep(Duration::from_secs(60));
    }
    let sock = home.join("d.sock");
    if UnixStream::connect(&sock).is_ok() {
        std::process::exit(1);
    }
    let _ = std::fs::remove_file(&sock);
    if act == "hangs" {
        // It is there and has the database, but nobody can talk to it.
        std::fs::write(home.join("hangs"), "").unwrap();
        std::thread::sleep(Duration::from_secs(60));
    }
    let l = UnixListener::bind(&sock).unwrap();
    std::fs::write(home.join(BEGAN), &version).unwrap();
    for s in std::iter::repeat_with(|| l.accept()) {
        let (s, _) = s.unwrap();
        let (home, version, act) = (home.clone(), version.clone(), act.clone());
        std::thread::spawn(move || talk(s, &home, &version, &act));
    }
}

fn talk(s: UnixStream, home: &Path, version: &str, act: &str) {
    let mut w = s.try_clone().unwrap();
    for line in BufReader::new(s).lines() {
        let Ok(line) = line else { return };
        let q: Value = serde_json::from_str(&line).unwrap();
        let stop = q["method"] == "daemon.shutdown";
        let r = match stop {
            true => json!(true),
            false => json!({"version": version, "pid": std::process::id()}),
        };
        let a = json!({"jsonrpc": "2.0", "id": q["id"], "result": r});
        let _ = writeln!(w, "{a}");
        if stop && act != "won't stop" {
            log(home, &format!("{version} stops {}", q["params"]["go_on"]));
            let _ = std::fs::remove_file(home.join("d.sock"));
            std::process::exit(0);
        }
    }
}

fn app(dir: &Path, args: &[String]) {
    let home = PathBuf::from(std::env::var_os("MELLIFER_HOME").unwrap());
    let version = Mark::of(dir).unwrap().version;
    if args
        .first()
        .is_some_and(|a| a == mellifer_update::finish::TROUBLE)
    {
        return log(&home, &format!("app {version} says: {}", args[1]));
    }
    log(&home, &format!("app {version}"));
    match &text(dir.join("app"))[..] {
        "ends" => std::process::exit(1),
        "mute" => std::thread::sleep(Duration::from_secs(60)),
        _ => {
            let store = dir.parent().unwrap().parent().unwrap();
            std::fs::write(store.join("up"), version).unwrap();
        }
    }
}

// ----------------------------------------------------------------- the cases

struct Env {
    tmp: tempfile::TempDir,
    p: Place,
    home: PathBuf,
}

const OLD: &str = "0.1.0";
const NEW: &str = "0.2.0";

impl Env {
    /// 0.1.0 is installed, runs and has chats; 0.2.0 is there, and its service
    /// and app act like that.
    fn new(service: &str, app: &str) -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let (root, home) = (tmp.path().join("M"), tmp.path().join("h"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("mellifer.db"), "1\nold chats").unwrap();
        let e = Env {
            p: Place::at(&root),
            home,
            tmp,
        };
        e.put(OLD, "1", "", "");
        e.put(NEW, "2", service, app);
        let s = State {
            current: OLD.into(),
            ..Default::default()
        };
        e.p.make_current(&s).unwrap();
        let mut c = Command::new(e.p.folder(OLD).join(program("melliferd")));
        c.args(["run", "--detach"]).env("MELLIFER_HOME", &e.home);
        assert!(c.output().unwrap().status.success());
        e.wait_for(OLD);
        e
    }

    fn put(&self, v: &str, kind: &str, service: &str, app: &str) {
        let d = self.p.folder(v);
        std::fs::create_dir_all(&d).unwrap();
        let m = Mark {
            product: mellifer_update::ID.into(),
            version: v.into(),
            target: String::new(),
            system: false,
        };
        std::fs::write(d.join(MARK), serde_json::to_vec(&m).unwrap()).unwrap();
        for n in ["melliferd", "mellifer-app", "mellifer-setup"] {
            std::fs::copy(std::env::current_exe().unwrap(), d.join(program(n))).unwrap();
        }
        std::fs::write(d.join("kind"), kind).unwrap();
        std::fs::write(d.join("service"), service).unwrap();
        std::fs::write(d.join("app"), app).unwrap();
    }

    fn change(&self, to: &str) -> Result<(), String> {
        self.work(|w| w.change(to).map_err(|e| e.to_string()))
    }

    fn work<T>(&self, f: impl FnOnce(Work) -> T) -> T {
        f(Work {
            place: &self.p,
            home: &self.home,
            open: Open::Window,
            app: None,
            waits: Waits {
                app_closes: Duration::from_secs(3),
                service_stops: Duration::from_secs(3),
                service_starts: Duration::from_secs(4),
                app_starts: Duration::from_secs(4),
            },
            say: &|l| println!("    {l}"),
        })
    }

    fn version(&self) -> Option<String> {
        let mut c = mellifer_protocol::Client::connect(&self.home.join("d.sock")).ok()?;
        let r: mellifer_protocol::PingResult = c.call("ping", json!({})).ok()?;
        Some(r.version)
    }

    fn wait_for(&self, v: &str) {
        for _ in 0..200 {
            if self.version().as_deref() == Some(v) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("{:?} runs, not {v}\n{}", self.version(), self.log());
    }

    fn db(&self) -> String {
        text(self.home.join("mellifer.db"))
    }

    fn log(&self) -> String {
        text(self.home.join("log"))
    }

    /// All is as it was before the change to 0.2.0.
    fn as_before(&self, why: &str) {
        self.wait_for(OLD);
        assert_eq!(self.db(), "1\nold chats");
        let s = self.p.state();
        assert_eq!((s.current.as_str(), &s.pending), (OLD, &None));
        let f = s.failed.unwrap();
        assert_eq!(f.version, NEW);
        assert!(f.why.contains(why), "{}", f.why);
        assert!(self.p.has(OLD));
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // The programs must be gone before their folder.
        if let Ok(mut c) = mellifer_protocol::Client::connect(&self.home.join("d.sock")) {
            for v in [OLD, NEW] {
                let _ = std::fs::write(self.p.folder(v).join("service"), "");
            }
            let pid = c.call::<_, mellifer_protocol::PingResult>("ping", json!({}));
            let _ = c.call::<_, bool>("daemon.shutdown", json!({}));
            if let Ok(p) = pid {
                std::thread::sleep(Duration::from_millis(200));
                let _ = mellifer_sys::end_stuck(p.pid, "melliferd");
            }
        }
        let _ = self.tmp.path();
    }
}

fn up_and_back() {
    let e = Env::new("", "");
    e.change(NEW).unwrap();
    e.wait_for(NEW);
    assert!(e.log().contains("0.1.0 stops true"), "{}", e.log());
    assert!(e.log().contains("app 0.2.0"));
    assert_eq!(e.db(), "2\nchanged by 0.2.0");
    let s = e.p.state();
    assert_eq!(
        (s.current.as_str(), &s.pending, &s.failed),
        (NEW, &None, &None)
    );
    let before = s.previous.unwrap();
    assert_eq!((before.version.as_str(), before.schema), (OLD, 1));
    assert!(e.p.has(OLD), "kept for going back");
    assert!(e.change(NEW).is_err(), "current already");

    // The user goes back: the database from before, and the other is kept.
    e.change(OLD).unwrap();
    e.wait_for(OLD);
    assert_eq!(e.db(), "1\nold chats");
    let newer = text(e.home.join("mellifer.db.newer"));
    assert_eq!(newer, "2\nchanged by 0.2.0");
    assert!(
        e.home.join(RESTORED).exists(),
        "it starts nothing by itself"
    );
    let s = e.p.state();
    assert_eq!(s.left.as_deref(), Some(NEW), "not offered again");
    assert_eq!(s.previous, None);
}

/// Without a change of the database, going back keeps the chats since.
fn back_with_the_same_database() {
    let e = Env::new("", "");
    std::fs::write(e.p.folder(NEW).join("kind"), "1").unwrap();
    e.change(NEW).unwrap();
    std::fs::write(e.home.join("mellifer.db"), "1\nold chats and new ones").unwrap();
    e.change(OLD).unwrap();
    e.wait_for(OLD);
    assert_eq!(e.db(), "1\nold chats and new ones");
}

fn a_service_that_ends() {
    let e = Env::new("ends", "");
    let said = e.change(NEW).unwrap_err();
    assert!(said.contains("You have 0.1.0 again"), "{said}");
    e.as_before("ended right away");
    for _ in 0..100 {
        if e.log().contains("app 0.1.0") {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("its window isn't back");
}

/// It has changed the database by then.
fn a_service_that_ends_after_changing_the_database() {
    let e = Env::new("ends late", "");
    e.change(NEW).unwrap_err();
    e.as_before("ended right away");
}

fn a_service_that_says_nothing() {
    let e = Env::new("mute", "");
    e.change(NEW).unwrap_err();
    e.as_before("didn’t answer");
}

fn an_app_that_ends() {
    let e = Env::new("", "ends");
    e.change(NEW).unwrap_err();
    e.as_before("app ended");
}

fn an_app_without_a_window() {
    let e = Env::new("", "mute");
    e.change(NEW).unwrap_err();
    e.as_before("window");
}

/// Then nothing has happened yet, and nothing does.
fn an_old_service_that_wont_stop() {
    let e = Env::new("", "");
    std::fs::write(e.p.folder(OLD).join("service"), "").unwrap();
    drop(e);
    let e = Env::new("", "");
    // The one that runs read its orders at the start: a second one.
    let mut c = mellifer_protocol::Client::connect(&e.home.join("d.sock")).unwrap();
    let _ = c.call::<_, bool>("daemon.shutdown", json!({}));
    std::thread::sleep(Duration::from_millis(300));
    std::fs::write(e.p.folder(OLD).join("service"), "won't stop").unwrap();
    let mut c = Command::new(e.p.folder(OLD).join(program("melliferd")));
    c.args(["run", "--detach"]).env("MELLIFER_HOME", &e.home);
    c.output().unwrap();
    e.wait_for(OLD);
    let said = e.change(NEW).unwrap_err();
    assert!(said.contains("didn’t stop"), "{said}");
    e.wait_for(OLD);
    let s = e.p.state();
    assert_eq!((s.current.as_str(), s.pending), (OLD, None));
}

/// The power went while 0.2.0 was starting and had changed the database.
fn a_change_that_was_cut_off() {
    let e = Env::new("", "");
    let mut c = mellifer_protocol::Client::connect(&e.home.join("d.sock")).unwrap();
    let _ = c.call::<_, bool>("daemon.shutdown", json!({}));
    std::thread::sleep(Duration::from_millis(300));
    std::fs::copy(e.home.join("mellifer.db"), e.home.join("mellifer.db.v1")).unwrap();
    std::fs::write(e.home.join("mellifer.db"), "2\nhalf").unwrap();
    let mut s = e.p.state();
    s.current = NEW.into();
    s.pending = Some(Pending {
        from: OLD.into(),
        to: NEW.into(),
        schema: 1,
        copies: vec![],
        aside: String::new(),
    });
    e.p.save(&s).unwrap();
    assert!(e.work(|w| w.recover()).unwrap());
    e.as_before("cut off");
    assert!(!e.work(|w| w.recover()).unwrap(), "once");
}

/// The power went after 0.2.0 had changed the database; its copy from before
/// has that name.
fn cut_off(service: &str) -> Env {
    let e = Env::new(service, "");
    e.stop();
    std::fs::copy(e.home.join("mellifer.db"), e.home.join("mellifer.db.v1")).unwrap();
    std::fs::write(e.home.join("mellifer.db"), WORK).unwrap();
    let mut s = e.p.state();
    s.current = NEW.into();
    s.pending = Some(Pending {
        from: OLD.into(),
        to: NEW.into(),
        schema: 1,
        copies: vec![],
        aside: String::new(),
    });
    e.p.save(&s).unwrap();
    e
}

/// A scanner has the copy open. The database that is there is whole, so the
/// new version goes on with it.
#[cfg(windows)]
fn a_change_that_cant_be_undone_is_finished() {
    use std::os::windows::fs::OpenOptionsExt;
    let e = cut_off("");
    let mut held = std::fs::File::options();
    let held = held
        .read(true)
        .share_mode(0)
        .open(e.home.join("mellifer.db.v1"));
    assert!(e.work(|w| w.recover()).unwrap());
    drop(held.unwrap());
    e.wait_for(NEW);
    assert_eq!(e.db(), WORK);
    let s = e.p.state();
    assert_eq!((s.current.as_str(), &s.pending), (NEW, &None));
    let before = s.previous.unwrap();
    assert_eq!(before.copy.as_deref(), Some("mellifer.db.v1"));
    assert!(e.log().contains("app 0.2.0"));
}

/// Nor does the new one work: then the user hears what to do, every time.
#[cfg(windows)]
fn when_nothing_works_the_app_says_so() {
    use std::os::windows::fs::OpenOptionsExt;
    let e = cut_off("ends");
    let mut held = std::fs::File::options();
    let held = held
        .read(true)
        .share_mode(0)
        .open(e.home.join("mellifer.db.v1"));
    for n in 1..3 {
        e.work(|w| w.recover()).unwrap_err();
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while e.log().matches("app 0.1.0 says: ").count() < n {
            assert!(std::time::Instant::now() < end, "no word: {}", e.log());
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(e.log().contains("another program has the file open"));
        assert_eq!(e.db(), WORK, "nothing is lost");
    }
    drop(held.unwrap());
    assert!(e.work(|w| w.recover()).unwrap());
    e.as_before("cut off");
}

/// The updater was killed right after it had started the new service, and the
/// user opens Mellifer before that one has even looked at the database.
fn a_service_that_comes_too_late() {
    let e = cut_off("starts late");
    std::fs::rename(e.home.join("mellifer.db.v1"), e.home.join("mellifer.db")).unwrap();
    let mut c = Command::new(e.p.folder(NEW).join(program("melliferd")));
    c.args(["run", "--detach"]).env("MELLIFER_HOME", &e.home);
    c.output().unwrap();
    // The old one comes up later still, so that both want the database.
    std::fs::write(e.p.folder(OLD).join("service"), "starts later").unwrap();
    assert!(e.work(|w| w.recover()).unwrap());
    std::thread::sleep(Duration::from_millis(800));
    e.as_before("cut off");
    assert!(e.log().contains("0.2.0 may not run"), "{}", e.log());
}

/// Only the last note was missing: what works is not taken away again.
fn a_change_that_worked_but_for_the_note() {
    let e = cut_off("");
    let mut c = Command::new(e.p.folder(NEW).join(program("melliferd")));
    c.args(["run", "--detach"]).env("MELLIFER_HOME", &e.home);
    c.output().unwrap();
    e.wait_for(NEW);
    assert!(e.work(|w| w.recover()).unwrap());
    e.wait_for(NEW);
    assert_eq!(e.db(), WORK);
    let s = e.p.state();
    assert_eq!((s.current.as_str(), s.pending), (NEW, None));
    assert_eq!(s.previous.unwrap().version, OLD);
    // And the way back from it says where the newer chats are.
    e.change(OLD).unwrap();
    assert_eq!(e.p.state().kept.as_deref(), Some("mellifer.db.newer"));
}

/// An old service that nobody could see yet when it was looked for.
fn an_old_service_that_was_just_starting() {
    let e = Env::new("", "");
    let mut c = mellifer_protocol::Client::connect(&e.home.join("d.sock")).unwrap();
    let _ = c.call::<_, bool>("daemon.shutdown", json!({}));
    std::thread::sleep(Duration::from_millis(300));
    // The new one takes longer than the old one.
    std::fs::write(e.p.folder(OLD).join("service"), "starts late").unwrap();
    std::fs::write(e.p.folder(NEW).join("service"), "starts later").unwrap();
    let mut c = Command::new(e.p.folder(OLD).join(program("melliferd")));
    c.args(["run", "--detach"]).env("MELLIFER_HOME", &e.home);
    c.output().unwrap();
    e.change(NEW).unwrap();
    e.wait_for(NEW);
}

fn a_version_that_is_not_all_there() {
    let e = Env::new("", "");
    std::fs::remove_file(e.p.folder(NEW).join(program("melliferd"))).unwrap();
    assert!(e.change(NEW).unwrap_err().contains("isn’t here"));
    assert!(e.change("0.9.0").unwrap_err().contains("isn’t here"));
    assert!(e.change("../0.1.0").is_err());
    e.wait_for(OLD);
    assert!(!e.log().contains("stops"), "nothing was touched");
}

/// It quit for a change that then can't begin.
fn the_app_comes_back_when_nothing_begins() {
    let e = Env::new("", "");
    std::fs::remove_file(e.p.folder(NEW).join(MARK)).unwrap();
    let up = e.p.store.join("up");
    let r = e.work(|w| {
        let w = Work {
            app: Some(u32::MAX - 1),
            ..w
        };
        w.change(NEW).map_err(|e| e.to_string())
    });
    assert!(r.unwrap_err().contains("isn’t here"));
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while std::fs::read(&up).unwrap_or_default() != OLD.as_bytes() {
        assert!(std::time::Instant::now() < end, "no app");
        std::thread::sleep(Duration::from_millis(50));
    }
    e.wait_for(OLD);
}

fn two_at_once() {
    let e = Env::new("", "");
    let l = e.p.lock().unwrap();
    assert!(e.change(NEW).unwrap_err().contains("already"));
    assert!(!e.log().contains("stops"));
    drop(l);
    e.change(NEW).unwrap();
}

impl Env {
    /// All files that hold a database, by what is in them.
    fn dbs(&self) -> Vec<String> {
        let all = std::fs::read_dir(&self.home).unwrap();
        let mut v: Vec<String> = all
            .map(|f| f.unwrap().path())
            .filter(|f| f.to_string_lossy().contains("mellifer.db"))
            .map(text)
            .collect();
        v.sort();
        v
    }

    /// 0.2.0, then back, then 0.2.0 again and months of work with it.
    fn twice() -> Env {
        let e = Env::new("", "");
        e.change(NEW).unwrap();
        e.change(OLD).unwrap();
        e.put(NEW, "2", "", "");
        e.change(NEW).unwrap();
        e.wait_for(NEW);
        std::fs::write(e.home.join("mellifer.db"), WORK).unwrap();
        e
    }

    fn stop(&self) {
        let mut c = mellifer_protocol::Client::connect(&self.home.join("d.sock")).unwrap();
        let _ = c.call::<_, bool>("daemon.shutdown", json!({}));
        std::thread::sleep(Duration::from_millis(300));
    }
}

const WORK: &str = "2\nmonths of work";

/// What an earlier way back left is none of this one's business.
#[cfg(windows)]
fn a_way_back_that_fails_takes_no_older_database() {
    use std::os::windows::fs::OpenOptionsExt;
    let e = Env::twice();
    let copy = e.p.state().previous.unwrap().copy.unwrap();
    let mut held = std::fs::File::options();
    let held = held.read(true).share_mode(0).open(e.home.join(copy));
    e.change(OLD).unwrap_err();
    drop(held.unwrap());
    e.wait_for(NEW);
    assert_eq!(e.db(), WORK);
    // And with the copy free again it works.
    e.change(OLD).unwrap();
    assert_eq!(e.db(), "1\nold chats");
    assert!(e.dbs().iter().any(|d| d == WORK), "{:?}", e.dbs());
}

/// The old version doesn't start: the database that was put aside for it has
/// to come back, not the one from last time.
fn a_way_back_whose_service_ends() {
    let e = Env::twice();
    std::fs::write(e.home.join(GO_ON), "[7]").unwrap();
    std::fs::write(e.p.folder(OLD).join("service"), "ends").unwrap();
    for _ in 0..2 {
        e.change(OLD).unwrap_err();
        e.wait_for(NEW);
        assert_eq!(e.db(), WORK);
        assert!(!e.home.join(RESTORED).exists(), "it is the real one");
        assert_eq!(text(e.home.join(GO_ON)), "[7]");
    }
    let old = "2\nchanged by 0.2.0";
    assert!(e.dbs().iter().any(|d| d == old), "{:?}", e.dbs());
}

/// The power went at each step of putting the old database in place.
fn a_way_back_that_was_cut_off() {
    let wal = ("mellifer.db-wal", "a-wal");
    let main = ("mellifer.db", "a");
    let steps: [&[(&str, &str)]; 5] = [
        &[],
        &[wal],
        &[wal, main],
        &[wal, main, ("the copy", "mellifer.db")],
        // Cut off again, while going back from it.
        &[main],
    ];
    for moved in steps {
        let e = Env::twice();
        e.stop();
        std::fs::write(e.home.join("mellifer.db-wal"), "wal").unwrap();
        let mut s = e.p.state();
        let copy = s.previous.clone().unwrap().copy.unwrap();
        s.current = OLD.into();
        s.pending = Some(Pending {
            from: NEW.into(),
            to: OLD.into(),
            schema: 2,
            copies: vec![],
            aside: "a".into(),
        });
        e.p.save(&s).unwrap();
        for (from, to) in moved {
            let from = if *from == "the copy" { &copy } else { *from };
            std::fs::rename(e.home.join(from), e.home.join(to)).unwrap();
        }
        assert!(e.work(|w| w.recover()).unwrap());
        e.wait_for(NEW);
        assert_eq!(e.db(), WORK, "{moved:?}");
        assert_eq!(text(e.home.join("mellifer.db-wal")), "wal", "{moved:?}");
        assert_eq!(e.p.state().current, NEW);
    }
}

/// Its service came up and may have sent what was waiting. The copy still has
/// it, and must not send it again.
fn what_a_failed_version_began_is_not_done_again() {
    let e = Env::new("", "ends");
    e.change(NEW).unwrap_err();
    e.as_before("app ended");
    assert!(e.home.join(RESTORED).exists());
    // One that never came up began nothing, and who was answering goes on.
    let e = Env::new("ends late", "");
    std::fs::write(e.home.join(GO_ON), "[7]").unwrap();
    e.change(NEW).unwrap_err();
    e.as_before("ended right away");
    assert!(!e.home.join(RESTORED).exists());
    assert_eq!(text(e.home.join(GO_ON)), "[7]");
}

/// "No answer" isn't "not there": the database is still in use.
fn a_service_that_hangs() {
    let e = Env::new("", "");
    e.stop();
    std::fs::write(e.p.folder(OLD).join("service"), "hangs").unwrap();
    let mut c = Command::new(e.p.folder(OLD).join(program("melliferd")));
    c.arg("run").env("MELLIFER_HOME", &e.home);
    let mut c = c.spawn().unwrap();
    while !e.home.join("hangs").exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    let said = e.change(NEW);
    let db = e.db();
    let _ = c.kill();
    let _ = c.wait();
    assert!(said.unwrap_err().contains("doesn’t answer"));
    assert_eq!(db, "1\nold chats", "nobody changed it meanwhile");
    assert_eq!(e.p.state().current, OLD);
}

/// Whatever lies beside the installer in the user's downloads is no part of
/// Windows. This one is no library at all: taken, nothing would start.
#[cfg(windows)]
fn the_installer_takes_nothing_from_beside_it() {
    let t = tempfile::tempdir().unwrap();
    let setup = t.path().join("setup.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_mellifer-setup"), &setup).unwrap();
    let needs = mellifer_update::pack::imports(&std::fs::read(&setup).unwrap()).unwrap();
    assert!(needs.iter().any(|n| n == "userenv.dll"), "{needs:?}");
    for n in needs {
        std::fs::write(t.path().join(n), "planted").unwrap();
    }
    let out = Command::new(&setup).arg("--version").output().unwrap();
    assert!(out.status.success(), "{out:?}");
}

fn an_app_that_is_missing() {
    let e = Env::new("", "");
    std::fs::remove_file(e.p.folder(NEW).join(program("mellifer-app"))).unwrap();
    assert!(e.change(NEW).is_err());
    e.wait_for(OLD);
    assert_eq!(e.p.state().current, OLD);
}

fn main() {
    let (dir, name) = me();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match &name[..] {
        "melliferd" => return service(&dir, &args),
        "mellifer-app" => return app(&dir, &args),
        _ => {}
    }
    let all: Vec<(&str, fn())> = vec![
        (
            "the_app_comes_back_when_nothing_begins",
            the_app_comes_back_when_nothing_begins,
        ),
        (
            "an_old_service_that_was_just_starting",
            an_old_service_that_was_just_starting,
        ),
        ("up_and_back", up_and_back),
        #[cfg(windows)]
        (
            "a_change_that_cant_be_undone_is_finished",
            a_change_that_cant_be_undone_is_finished,
        ),
        #[cfg(windows)]
        (
            "when_nothing_works_the_app_says_so",
            when_nothing_works_the_app_says_so,
        ),
        (
            "a_service_that_comes_too_late",
            a_service_that_comes_too_late,
        ),
        (
            "a_change_that_worked_but_for_the_note",
            a_change_that_worked_but_for_the_note,
        ),
        ("back_with_the_same_database", back_with_the_same_database),
        ("a_service_that_ends", a_service_that_ends),
        (
            "a_service_that_ends_after_changing_the_database",
            a_service_that_ends_after_changing_the_database,
        ),
        ("a_service_that_says_nothing", a_service_that_says_nothing),
        ("an_app_that_ends", an_app_that_ends),
        ("an_app_without_a_window", an_app_without_a_window),
        (
            "an_old_service_that_wont_stop",
            an_old_service_that_wont_stop,
        ),
        ("a_change_that_was_cut_off", a_change_that_was_cut_off),
        (
            "a_version_that_is_not_all_there",
            a_version_that_is_not_all_there,
        ),
        ("two_at_once", two_at_once),
        #[cfg(windows)]
        (
            "a_way_back_that_fails_takes_no_older_database",
            a_way_back_that_fails_takes_no_older_database,
        ),
        (
            "a_way_back_whose_service_ends",
            a_way_back_whose_service_ends,
        ),
        ("a_way_back_that_was_cut_off", a_way_back_that_was_cut_off),
        (
            "what_a_failed_version_began_is_not_done_again",
            what_a_failed_version_began_is_not_done_again,
        ),
        ("a_service_that_hangs", a_service_that_hangs),
        ("an_app_that_is_missing", an_app_that_is_missing),
        #[cfg(windows)]
        (
            "the_installer_takes_nothing_from_beside_it",
            the_installer_takes_nothing_from_beside_it,
        ),
    ];
    if args.iter().any(|a| a == "--list") {
        for (n, _) in &all {
            println!("{n}: test");
        }
        return;
    }
    let only: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    for (n, f) in all {
        if only.is_empty() || only.iter().any(|o| n.contains(o.as_str())) {
            println!("test {n}");
            f();
            println!("test {n} ... ok");
        }
    }
}
