//! Measures Mellifer: `cargo run --release --target-dir target/bench -p mellifer-bench`.
//!
//! It builds the app and the service in a folder of its own, copies them to a
//! temporary one and runs them there with a throwaway home. The agent is this
//! same program (fake.rs), so nothing is sent anywhere and nobody's `claude`,
//! settings or running Mellifer is touched. See docs/SPEED.md.

mod fake;
mod home;
mod others;
mod run;
mod stats;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use mellifer_protocol::method;
use serde_json::{Value, json};

use home::{CHATS, HUGE, Home};
use run::{App, Bin, Service, exe, usage};
use stats::{Table, quantile};

const HELP: &str = "\
mellifer-bench [options]
  --runs N         how often everything is measured (5)
  --only A,B       some of: size start idle frames typing terminal service others
  --bin-dir DIR    programs to measure instead of building them: mellifer-app,
                   mellifer-app-bench (built with --features bench), melliferd, mellifer
  --others         also claude and codex, if installed: size, start, idle. No prompt is sent
  --out FILE       the numbers of every run, as JSON";

struct Opt {
    runs: usize,
    only: Vec<String>,
    bins: Option<PathBuf>,
    out: Option<PathBuf>,
    others: bool,
}

impl Opt {
    fn parse(args: &[String]) -> Result<Opt> {
        let mut o = Opt {
            runs: 5,
            only: Vec::new(),
            bins: None,
            out: None,
            others: false,
        };
        let mut it = args.iter();
        while let Some(a) = it.next() {
            let mut v = || it.next().with_context(|| format!("{a} needs a value"));
            match a.as_str() {
                "--runs" => o.runs = v()?.parse::<usize>()?.max(1),
                "--only" => o.only = v()?.split(',').map(str::to_string).collect(),
                "--bin-dir" => o.bins = Some(v()?.into()),
                "--out" => o.out = Some(v()?.into()),
                "--others" => o.others = true,
                _ => bail!("{HELP}"),
            }
        }
        Ok(o)
    }

    fn wants(&self, what: &str) -> bool {
        self.only.is_empty() || self.only.iter().any(|o| o == what)
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "print") {
        let n = args.get(1).context("how many lines?")?.parse()?;
        return Ok(fake::print(n, args.get(2).context("which file?")?)?);
    }
    // A home to look at by hand, with the ids of its chats.
    if args.first().is_some_and(|a| a == "home") {
        let h = home::make(Path::new(args.get(1).context("where?")?), CHATS, true)?;
        println!("{:?} {}", h.chats, h.huge);
        return Ok(());
    }
    // And to start an answer in one of them.
    if args.first().is_some_and(|a| a == "send") {
        let home = Path::new(args.get(1).context("which home?")?);
        let id = args.get(2).context("which chat?")?.parse()?;
        return run::send(&mut run::connect(home)?, id);
    }
    if std::env::var_os(fake::ENV).is_some() {
        fake::claude(&args);
        return Ok(());
    }
    let o = Opt::parse(&args)?;
    let tmp = tempfile::Builder::new()
        .prefix("mellifer-bench-")
        .tempdir()?;
    let bin = programs(&o, &tmp.path().join("bin"))?;
    let mut t = Table::default();
    if o.wants("size") {
        for name in ["mellifer-app", "melliferd", "mellifer"] {
            let b = std::fs::metadata(bin.path(name))?.len();
            t.add("Size on disk", name, "MB", b as f64 / 1e6);
        }
    }
    let all: [(&str, Part); 6] = [
        ("start", start),
        ("idle", idle),
        ("frames", frames),
        ("typing", typing),
        ("terminal", terminal),
        ("service", service),
    ];
    let mut failed = Vec::new();
    for r in 0..o.runs {
        for (name, part) in all.iter().filter(|(n, _)| o.wants(n)) {
            eprintln!("run {} of {}: {name}", r + 1, o.runs);
            let dir = tmp.path().join(format!("{name}{r}"));
            if let Err(e) = part(&bin, &dir, &mut t) {
                eprintln!("  {name}: {e:#}");
                failed.push(format!("{name}, run {}: {e:#}", r + 1));
            }
        }
        if o.others {
            others::measure(&tmp.path().join(format!("others{r}")), &mut t)?;
        }
    }
    let about = about(o.runs)?;
    println!("{about}{}", t.markdown());
    for f in &failed {
        println!("\nNot measured: {f}");
    }
    if let Some(f) = &o.out {
        let v = json!({"about": about, "rows": t.json(), "failed": failed});
        std::fs::write(f, serde_json::to_string_pretty(&v)?)?;
    }
    if !failed.is_empty() {
        bail!("{} parts failed", failed.len());
    }
    Ok(())
}

type Part = fn(&Bin, &Path, &mut Table) -> Result<()>;

/// The machine, the system, the build and the date.
fn about(runs: usize) -> Result<String> {
    let mut sys = sysinfo::System::new()?;
    sys.refresh_cpu_all();
    sys.refresh_memory();
    let cpu = sys
        .cpus()
        .first()
        .map_or(String::new(), |c| c.brand().trim().to_string());
    let threads = sys.cpus().len();
    let busy = load(&mut sys);
    let git = Command::new("git")
        .args(["describe", "--always", "--dirty"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    Ok(format!(
        "{}, {} runs, build {git}\n{cpu}, {} threads, {:.0} GB, {}. Load while measuring: {:.0} % \
         of all cores before the last run ended.\n",
        jiff::Zoned::now().strftime("%Y-%m-%d %H:%M"),
        runs,
        threads,
        sys.total_memory() as f64 / 1e9,
        sysinfo::System::long_os_version().unwrap_or_default(),
        busy,
    ))
}

fn load(sys: &mut sysinfo::System) -> f32 {
    std::thread::sleep(Duration::from_millis(500));
    sys.refresh_cpu_usage();
    sys.global_cpu_usage()
}

/// Build the programs, or take those of `--bin-dir`, into a folder of ours.
fn programs(o: &Opt, to: &Path) -> Result<Bin> {
    std::fs::create_dir_all(to)?;
    if let Some(d) = &o.bins {
        for n in [
            "mellifer-app",
            "mellifer-app-bench",
            "melliferd",
            "mellifer",
        ] {
            std::fs::copy(d.join(exe(n)), to.join(exe(n))).with_context(|| n.to_string())?;
        }
        return Ok(Bin(to.to_path_buf()));
    }
    // Never `target/release`: a Mellifer may be running from there.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = root.join("target/bench");
    let build = |args: &[&str]| -> Result<()> {
        eprintln!("cargo build --release {}", args.join(" "));
        let ok = Command::new(env!("CARGO"))
            .args(["build", "--release", "--locked"])
            .args(args)
            .current_dir(&root)
            .env("CARGO_TARGET_DIR", &target)
            .status()?
            .success();
        if !ok {
            bail!("the build failed");
        }
        Ok(())
    };
    let take = |name: &str, as_: &str| -> Result<()> {
        std::fs::copy(target.join("release").join(exe(name)), to.join(exe(as_)))?;
        Ok(())
    };
    build(&["-p", "mellifer-app", "--features", "mellifer-app/bench"])?;
    take("mellifer-app", "mellifer-app-bench")?;
    build(&[
        "-p",
        "mellifer-app",
        "-p",
        "mellifer-daemon",
        "-p",
        "mellifer-cli",
    ])?;
    for n in ["mellifer-app", "melliferd", "mellifer"] {
        take(n, n)?;
    }
    Ok(Bin(to.to_path_buf()))
}

fn sleep(secs: u64) {
    std::thread::sleep(Duration::from_secs(secs));
}

fn start(bin: &Bin, dir: &Path, t: &mut Table) -> Result<()> {
    const G: &str = "Start, until the window can be used";
    let h = home::make(&dir.join("home"), CHATS, false)?;
    // As after an install: programs nothing has read yet, no service.
    let fresh = Bin(dir.join("bin"));
    std::fs::create_dir_all(&fresh.0)?;
    for n in ["mellifer-app", "melliferd"] {
        std::fs::copy(bin.path(n), fresh.path(n))?;
    }
    let service = Service::of(&h.dir);
    let (window, ready, app) = run::start_time(&fresh, &h.dir)?;
    t.add(G, "new copy, no service yet: first frame", "ms", window);
    t.add(G, "new copy, no service yet: with your chats", "ms", ready);
    drop(app);
    // The programs are known now, but the service has to start.
    drop(service);
    let service = Service::of(&h.dir);
    let (window, ready, app) = run::start_time(&fresh, &h.dir)?;
    t.add(G, "service not running: first frame", "ms", window);
    t.add(G, "service not running: with your chats", "ms", ready);
    drop(app);
    let (window, ready, app) = run::start_time(&fresh, &h.dir)?;
    t.add(G, "service running: first frame", "ms", window);
    t.add(G, "service running: with your chats", "ms", ready);
    drop(app);
    drop(service);
    Ok(())
}

fn idle(bin: &Bin, dir: &Path, t: &mut Table) -> Result<()> {
    const WATCH: Duration = Duration::from_secs(10);
    let mut look = |g: &'static str, app: &App, service: &Service| -> Result<()> {
        sleep(8);
        let a = usage(app.pid(), WATCH)?;
        let s = usage(service.pid()?, WATCH)?;
        t.add(g, "app: CPU, of one core", "%", a.cpu);
        t.add(g, "app: memory in RAM", "MB", a.ram);
        t.add(g, "app: memory of its own", "MB", a.own);
        t.add(g, "service: CPU, of one core", "%", s.cpu);
        t.add(g, "service: memory in RAM", "MB", s.ram);
        t.add(g, "service: memory of its own", "MB", s.own);
        t.add(g, "both: memory of their own", "MB", a.own + s.own);
        let n = run::children(service.pid()?)?;
        t.add(g, "agents running", "", n as f64);
        Ok(())
    };
    let one = home::make(&dir.join("one"), 1, false)?;
    let service = Service::start(bin, &one.dir)?;
    let mut app = App::driven(bin, &one.dir, &[])?;
    app.ask(&format!("open chat:{} 9", one.chats[0]))?;
    // The app writes down which tabs are open.
    sleep(1);
    drop(app);
    let (_, _, app) = run::start_time(bin, &one.dir)?;
    look("Idle, 1 chat", &app, &service)?;
    drop(app);
    drop(service);

    let ten = home::make(&dir.join("ten"), CHATS, false)?;
    let service = Service::start(bin, &ten.dir)?;
    let mut app = App::driven(bin, &ten.dir, &[])?;
    panes(&mut app, &ten)?;
    sleep(1);
    // Hidden needs the build that takes commands; the rest doesn't.
    app.ask("hide")?;
    look(
        "Idle, 10 chats, 6 of them on screen, window closed to the tray",
        &app,
        &service,
    )?;
    drop(app);
    let (_, _, app) = run::start_time(bin, &ten.dir)?;
    look("Idle, 10 chats, 6 of them on screen", &app, &service)
}

/// Six chats, three over three, all of one size.
fn panes(app: &mut App, h: &Home) -> Result<()> {
    app.ask(&format!("open chat:{} 9", h.chats[0]))?;
    let splits = [
        "1 right 0.333",
        "2 right 0.5",
        "1 bottom 0.5",
        "2 bottom 0.5",
        "3 bottom 0.5",
    ];
    for (id, at) in h.chats[1..6].iter().zip(splits) {
        app.ask(&format!("pane {at}"))?;
        app.ask(&format!("open chat:{id} 9"))?;
    }
    Ok(())
}

fn frames(bin: &Bin, dir: &Path, t: &mut Table) -> Result<()> {
    let h = home::make(&dir.join("home"), CHATS, true)?;
    let service = Service::start(bin, &h.dir)?;
    let mut client = service.client()?;
    let mut app = App::driven(bin, &h.dir, &[])?;
    let first = h.chats[0];
    app.ask(&format!("open chat:{first} 9"))?;
    sleep(2);
    let v = app.ask("frames 5")?;
    t.frames("Frames: nothing happens", &v);

    run::send(&mut client, first)?;
    sleep(2);
    let v = app.ask("frames 10")?;
    t.frames("Frames: an answer streams in, all effects on", &v);

    let v = app.ask(&format!("open chat:{} {HUGE}", h.huge))?;
    const OPEN: &str = "Opening a chat with a long history";
    t.add(OPEN, "5,000 items, until drawn", "ms", number(&v)?);
    t.add(OPEN, "what it holds", "MB", h.huge_bytes as f64 / 1e6);
    sleep(2);
    let v = app.ask("scroll 10")?;
    t.frames("Frames: scrolling a chat of 5,000 items", &v);
    run::send(&mut client, h.huge)?;
    sleep(2);
    let v = app.ask("frames 10")?;
    t.frames("Frames: an answer streams into the chat of 5,000 items", &v);
    drop(app);

    // Six answers at once.
    let mut app = App::driven(bin, &h.dir, &[])?;
    panes(&mut app, &h)?;
    for id in &h.chats[..6] {
        run::send(&mut client, *id)?;
    }
    sleep(2);
    let v = app.ask("frames 10")?;
    t.frames("Frames: six answers stream in, three over three", &v);
    drop(app);

    let mut app = App::driven(bin, &h.dir, &["--demo", "--page", "swarm"])?;
    sleep(2);
    let v = app.ask("frames 5")?;
    t.frames("Frames: the swarm page of the demo", &v);
    drop(app);

    // Every animation there is, side by side, one with 20 helpers.
    let mut app = App::driven(bin, &h.dir, &["--demo", "--page", "animations"])?;
    sleep(2);
    let v = app.ask("frames 5")?;
    t.frames("Frames: all animations at once, with 20 helpers", &v);
    Ok(())
}

fn number(v: &Value) -> Result<f64> {
    v.as_f64().with_context(|| format!("not a number: {v}"))
}

fn typing(bin: &Bin, dir: &Path, t: &mut Table) -> Result<()> {
    const G: &str = "From a key to the frame that shows it";
    let h = home::make(&dir.join("home"), 1, true)?;
    let _service = Service::start(bin, &h.dir)?;
    let mut app = App::driven(bin, &h.dir, &[])?;
    for (name, key, items) in [
        ("a short chat", h.chats[0], 9),
        ("a chat of 5,000 items", h.huge, HUGE),
    ] {
        app.ask(&format!("open chat:{key} {items}"))?;
        sleep(1);
        let v = app.ask("type 60")?;
        let all: Vec<f64> = v
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_f64)
            .collect();
        t.add(G, &format!("{name}, median"), "ms", quantile(&all, 0.5));
        t.add(G, &format!("{name}, 99 %"), "ms", quantile(&all, 0.99));
    }
    Ok(())
}

fn terminal(bin: &Bin, dir: &Path, t: &mut Table) -> Result<()> {
    const LINES: usize = 200_000;
    let h = home::make(&dir.join("home"), 1, false)?;
    let _service = Service::start(bin, &h.dir)?;
    let mut app = App::driven(bin, &h.dir, &[])?;
    app.ask(&format!("open chat:{} 9", h.chats[0]))?;
    app.ask("terminal")?;
    // The shell reads the user's profile first.
    sleep(4);
    let me = std::env::current_exe()?;
    let file = dir.join("printed");
    let call = if cfg!(windows) { "& " } else { "" };
    app.ask(&format!(
        "term-send {call}'{}' print {LINES} '{}'",
        me.display(),
        file.display()
    ))?;
    app.ask("term-wait BENCH-GO")?;
    let v = app.ask("term-wait BENCH-DONE")?;
    t.frames("Frames: a terminal prints 200,000 lines", &v);
    let seen = v["at"].as_f64().context("no time")?;
    let said = std::fs::read_to_string(&file)?;
    let n: Vec<f64> = said
        .split_whitespace()
        .filter_map(|n| n.parse().ok())
        .collect();
    let [began, bytes, _] = n[..] else {
        bail!("{said:?}");
    };
    let secs = (seen - began) / 1e9;
    const G: &str = "Terminal: 200,000 lines, through a real shell";
    t.add(G, "until the last line is in the window", "s", secs);
    t.add(G, "a second", "MB", bytes / 1e6 / secs);
    // What the system's own terminal layer allows, with nobody drawing.
    let secs = others::into_nothing(LINES, &dir.join("nothing"))?;
    let name = "a second, if what it prints is thrown away";
    t.add(G, name, "MB", bytes / 1e6 / secs);
    Ok(())
}

fn service(bin: &Bin, dir: &Path, t: &mut Table) -> Result<()> {
    const G: &str = "The service";
    let h = home::make(&dir.join("home"), CHATS, true)?;
    let from = Instant::now();
    let service = Service::start(bin, &h.dir)?;
    service.pid()?;
    t.add(
        G,
        "start, until it answers",
        "ms",
        from.elapsed().as_secs_f64() * 1e3,
    );
    let mut c = service.client()?;
    let newest = json!({"id": h.huge, "after_seq": 7000, "limit": 500});
    for (name, m, p) in [
        ("the least it can be asked", method::PING, json!({})),
        ("the state of everything", method::STATUS, json!({})),
        ("what is new in a chat", method::SESSION_EVENTS, newest),
    ] {
        let mut all = Vec::new();
        for _ in 0..500 {
            let from = Instant::now();
            c.call::<_, Value>(m, &p)?;
            all.push(from.elapsed().as_secs_f64() * 1e3);
        }
        t.add(G, &format!("{name}, median"), "ms", quantile(&all, 0.5));
        t.add(G, &format!("{name}, 99 %"), "ms", quantile(&all, 0.99));
    }
    sleep(3);
    let u = usage(service.pid()?, Duration::from_secs(10))?;
    t.add(G, "without the app: CPU, of one core", "%", u.cpu);
    t.add(G, "without the app: memory in RAM", "MB", u.ram);
    t.add(G, "without the app: memory of its own", "MB", u.own);
    Ok(())
}
