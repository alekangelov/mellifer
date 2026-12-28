//! Starting the programs, talking to them, and what they use.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use mellifer_protocol::{Client, method};
use serde_json::{Value, json};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

/// The folder our copies of the programs are in.
pub struct Bin(pub PathBuf);

pub fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

impl Bin {
    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(exe(name))
    }

    fn command(&self, name: &str, home: &Path) -> Result<Command> {
        let me = std::env::current_exe()?;
        let mut c = Command::new(self.path(name));
        c.env("MELLIFER_HOME", home)
            .env("MELLIFER_CLAUDE", &me)
            .env("MELLIFER_CODEX", &me)
            .env(crate::fake::ENV, "1")
            .env_remove("MELLIFERD")
            .env_remove("MELLIFER_BOX_HELPERS")
            .current_dir(home);
        Ok(c)
    }
}

/// Once the service of this home answers.
pub fn connect(home: &Path) -> Result<Client> {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        match Client::connect(&home.join("d.sock")) {
            Ok(c) => return Ok(c),
            Err(e) if Instant::now() > until => bail!("the service doesn't answer: {e}"),
            // Often, or the start of the service is measured in steps of this.
            Err(_) => std::thread::sleep(Duration::from_micros(500)),
        }
    }
}

/// The service, with a home. Stopped when dropped.
pub struct Service {
    child: Option<Child>,
    home: PathBuf,
}

impl Service {
    pub fn start(bin: &Bin, home: &Path) -> Result<Service> {
        let log = std::fs::File::create(home.join("bench.log"))?;
        let child = bin
            .command("melliferd", home)?
            .arg("run")
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .context("melliferd")?;
        let s = Service {
            child: Some(child),
            home: home.to_path_buf(),
        };
        s.client()?;
        Ok(s)
    }

    /// The one the app started.
    pub fn of(home: &Path) -> Service {
        Service {
            child: None,
            home: home.to_path_buf(),
        }
    }

    pub fn client(&self) -> Result<Client> {
        connect(&self.home)
    }

    pub fn pid(&self) -> Result<u32> {
        let v: Value = self.client()?.call(method::PING, json!({}))?;
        let pid = v["pid"].as_u64().ok_or_else(|| anyhow!("no pid"))?;
        Ok(pid as u32)
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let Ok(mut c) = Client::connect(&self.home.join("d.sock")) else {
            return;
        };
        let _ = c.call::<_, Value>(method::SHUTDOWN, json!({}));
        drop(c);
        if let Some(mut c) = self.child.take() {
            let _ = c.wait();
        }
        // It takes its socket away last.
        for _ in 0..500 {
            if std::fs::symlink_metadata(self.home.join("d.sock")).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// The app. Killed when dropped.
pub struct App {
    child: Child,
    to: Option<ChildStdin>,
    from: Receiver<String>,
    /// What it had to complain about.
    log: Option<PathBuf>,
}

impl App {
    /// As people run it. It writes when it was ready to `started`.
    pub fn plain(bin: &Bin, home: &Path, started: &Path) -> Result<App> {
        let child = bin
            .command("mellifer-app", home)?
            .env("MELLIFER_STARTED", started)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(App {
            child,
            to: None,
            from: channel().1,
            log: None,
        })
    }

    /// The build that takes commands, and has connected.
    pub fn driven(bin: &Bin, home: &Path, args: &[&str]) -> Result<App> {
        let log = home.join("app.log");
        let mut child = bin
            .command("mellifer-app-bench", home)?
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(&log)?)
            .spawn()?;
        let out = child.stdout.take().context("no stdout")?;
        let (tx, from) = channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        let to = child.stdin.take();
        let mut app = App {
            child,
            to,
            from,
            log: Some(log),
        };
        if !args.contains(&"--demo") {
            app.ask("ready")?;
        }
        Ok(app)
    }

    pub fn ask(&mut self, cmd: &str) -> Result<Value> {
        let to = self.to.as_mut().context("this app takes no commands")?;
        writeln!(to, "{cmd}")?;
        to.flush()?;
        let l = self
            .from
            .recv_timeout(Duration::from_secs(240))
            .with_context(|| {
                let log = self
                    .log
                    .as_ref()
                    .and_then(|l| std::fs::read_to_string(l).ok());
                format!("no answer to `{cmd}`: {}", log.unwrap_or_default())
            })?;
        let mut v: Value = serde_json::from_str(&l).with_context(|| l.clone())?;
        if let Some(e) = v["error"].as_str() {
            bail!("`{cmd}`: {e}");
        }
        Ok(v["ok"].take())
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Milliseconds from starting the app to its first frame, and to the first
/// that shows what the service knows.
pub fn start_time(bin: &Bin, home: &Path) -> Result<(f64, f64, App)> {
    let file = home.join("started");
    let _ = std::fs::remove_file(&file);
    let from = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let app = App::plain(bin, home, &file)?;
    let until = Instant::now() + Duration::from_secs(60);
    while Instant::now() < until {
        let t = std::fs::read_to_string(&file).unwrap_or_default();
        let at = |what: &str| -> Option<f64> {
            let l = t.lines().find_map(|l| l.strip_prefix(what))?;
            let n: u128 = l.trim().parse().ok()?;
            Some(n.saturating_sub(from) as f64 / 1e6)
        };
        if t.ends_with('\n')
            && let (Some(w), Some(r)) = (at("window"), at("ready"))
        {
            return Ok((w, r, app));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    bail!("the app showed nothing in a minute")
}

/// What some processes use, over a while.
#[derive(Debug, Clone, Copy, Default)]
pub struct Use {
    /// Percent of one core.
    pub cpu: f64,
    /// MB in RAM (working set, resident size).
    pub ram: f64,
    /// MB that are its own (private bytes on Windows).
    pub own: f64,
}

/// Of `pid` alone, watched for `wall`.
pub fn usage(pid: u32, wall: Duration) -> Result<Use> {
    let mut sys = System::new()?;
    let id = Pid::from_u32(pid);
    let mut look = || {
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[id]),
            true,
            ProcessRefreshKind::nothing().with_cpu().with_memory(),
        );
        let p = sys.process(id).with_context(|| format!("{pid} is gone"))?;
        let mb = |b: u64| b as f64 / 1e6;
        Ok::<_, anyhow::Error>((
            p.accumulated_cpu_time(),
            mb(p.memory()),
            mb(p.virtual_memory()),
        ))
    };
    let (before, from) = (look()?.0, Instant::now());
    std::thread::sleep(wall);
    let (after, ram, own) = look()?;
    Ok(Use {
        cpu: (after.saturating_sub(before)) as f64 / from.elapsed().as_millis() as f64 * 100.,
        ram,
        own,
    })
}

/// How many processes `pid` started that are still there.
pub fn children(pid: u32) -> Result<usize> {
    let mut sys = System::new()?;
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let me = Some(Pid::from_u32(pid));
    Ok(sys
        .processes()
        .values()
        .filter(|p| p.parent() == me)
        .count())
}

pub fn send(client: &mut Client, chat: i64) -> Result<()> {
    client.call::<_, Value>(
        method::SESSION_SEND,
        json!({"id": chat, "text": "Go", "attachments": []}),
    )?;
    Ok(())
}
