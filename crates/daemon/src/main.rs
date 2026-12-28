//! melliferd: the Mellifer background daemon.

use std::process::{Command, Stdio};
use std::time::Duration;

use clap::{Parser, Subcommand};
use mellifer_daemon::homes::there;
use mellifer_daemon::{Config, Daemon, launchd};

#[derive(Parser)]
#[command(name = "melliferd", version = mellifer_protocol::VERSION, about = "Mellifer background daemon")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the daemon (in the foreground unless --detach).
    Run {
        /// Start in the background, detached from this terminal, and return.
        #[arg(long)]
        detach: bool,
    },
    /// Install and load a launchd agent so the daemon starts at login.
    InstallLaunchd,
    /// Unload and remove the launchd agent.
    UninstallLaunchd,
    /// Print the launchd plist without installing it.
    Plist,
    /// Which kind of database is there; 0 without one. For updates.
    #[command(hide = true)]
    Schema,
}

const DETACHED_ENV: &str = "MELLIFERD_DETACHED";

fn detach() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = Config::from_env();
    std::fs::create_dir_all(&cfg.home)?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(cfg.home.join("melliferd.log"))?;
    mellifer_sys::no_inherited_stdio();
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("run")
        .env(DETACHED_ENV, "1")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    let child = mellifer_sys::quiet(&mut cmd).spawn()?;
    println!("melliferd started (pid {})", child.id());
    Ok(())
}

#[cfg(unix)]
fn launchctl(args: &[&str]) -> bool {
    Command::new("launchctl")
        .args(args)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn install() -> Result<(), Box<dyn std::error::Error>> {
    Err("launchd is part of macOS; on this system the app and the CLI start melliferd when they need it".into())
}

#[cfg(not(unix))]
fn uninstall() -> Result<(), Box<dyn std::error::Error>> {
    Err("launchd is part of macOS; on this system the app and the CLI start melliferd when they need it".into())
}

#[cfg(unix)]
fn install() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = Config::from_env();
    std::fs::create_dir_all(&cfg.home)?;
    let exe = std::env::current_exe()?;
    let path = std::env::var("PATH").unwrap_or_default();
    let plist = launchd::plist(&exe, &path, &cfg.home.join("melliferd.log"));
    let dest = launchd::plist_path();
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&dest, plist)?;
    let domain = format!("gui/{}", nix::unistd::getuid());
    launchctl(&["bootout", &format!("{domain}/{}", launchd::LABEL)]);
    if !launchctl(&["bootstrap", &domain, &dest.to_string_lossy()]) {
        return Err(format!("launchctl bootstrap {domain} {} failed", dest.display()).into());
    }
    println!("installed {}", dest.display());
    Ok(())
}

#[cfg(unix)]
fn uninstall() -> Result<(), Box<dyn std::error::Error>> {
    let domain = format!("gui/{}", nix::unistd::getuid());
    launchctl(&["bootout", &format!("{domain}/{}", launchd::LABEL)]);
    let dest = launchd::plist_path();
    if dest.exists() {
        std::fs::remove_file(&dest)?;
    }
    println!("removed {}", dest.display());
    Ok(())
}

/// The data folder for this service alone. One that is just ending gets the
/// time to.
fn lock(cfg: &Config) -> Result<std::fs::File, Box<dyn std::error::Error>> {
    let end = std::time::Instant::now() + Duration::from_secs(30);
    let answers = || {
        let mut c = mellifer_protocol::Client::connect(&cfg.socket).ok()?;
        c.wait_at_most(Duration::from_secs(2)).ok()?;
        c.call::<_, mellifer_protocol::PingResult>("ping", serde_json::json!({}))
            .ok()
    };
    loop {
        if let Some(f) = mellifer_protocol::lock_service(&cfg.home)? {
            return Ok(f);
        }
        if answers().is_some() || std::time::Instant::now() > end {
            return Err(format!("melliferd is already running for {}", cfg.home.display()).into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    mellifer_sys::allow_ctrl_c();
    #[cfg(unix)]
    if std::env::var_os(DETACHED_ENV).is_some() {
        // Leave the terminal's session so closing it can't hang us up.
        let _ = nix::unistd::setsid();
    }
    let cfg = Config::from_env();
    if let Some(h) = mellifer_protocol::homes::HomeFile::read(&cfg.home) {
        let (dir, at) = (cfg.home.display(), h.box_name);
        return Err(format!("{dir} is for the Mellifer that runs on {at}").into());
    }
    // Before the database is opened: a newer one changes it, and the one that
    // has it now may not be able to answer.
    let _lock = lock(&cfg)?;
    // Ignore SIGHUP; stop cleanly (runs get SIGINT) on SIGINT/SIGTERM.
    let d = Daemon::new(cfg)?;
    let d2 = d.clone();
    #[cfg(windows)]
    tokio::spawn(async move {
        use tokio::signal::windows::{ctrl_c, ctrl_close, ctrl_shutdown};
        let (Ok(mut int), Ok(mut close), Ok(mut off)) = (ctrl_c(), ctrl_close(), ctrl_shutdown())
        else {
            return;
        };
        loop {
            tokio::select! {
                _ = int.recv() => {}
                _ = close.recv() => {}
                _ = off.recv() => {}
            }
            d2.request_shutdown();
        }
    });
    #[cfg(unix)]
    tokio::spawn(async move {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut hup), Ok(mut int), Ok(mut term)) = (
            signal(SignalKind::hangup()),
            signal(SignalKind::interrupt()),
            signal(SignalKind::terminate()),
        ) else {
            return;
        };
        loop {
            tokio::select! {
                _ = hup.recv() => {}
                _ = int.recv() => { d2.end_by_signal(); }
                _ = term.recv() => { d2.end_by_signal(); }
            }
        }
    });
    eprintln!(
        "melliferd {} listening on {}",
        mellifer_protocol::VERSION,
        d.config().socket.display()
    );
    d.serve(Duration::from_secs(20)).await?;
    eprintln!("melliferd stopped");
    Ok(())
}

fn main() {
    // Started in place of ssh, with arguments of its own.
    let mut args = std::env::args().skip(1);
    let first = args.next();
    let rest = || args.collect::<Vec<_>>();
    match first.as_deref() {
        Some("box-link") => std::process::exit(mellifer_keep::link::main(&rest())),
        Some("box-here") => std::process::exit(there::helper_main(&rest())),
        // What the user's own computer runs on a box over ssh.
        Some("pipe") => std::process::exit(there::pipe()),
        Some("always-on") => {
            std::process::exit(there::manage(&rest()));
        }
        _ => {}
    }
    #[cfg(windows)]
    mellifer_sys::interrupt_helper_main();
    let cli = Cli::parse();
    let r = match cli.cmd {
        Cmd::Run { detach: true } => detach(),
        Cmd::Run { detach: false } => tokio::runtime::Builder::new_multi_thread()
            // It waits for agents and answers small questions; one thread for
            // each core only costs memory.
            .worker_threads(4)
            .enable_all()
            .build()
            .map_err(Into::into)
            .and_then(|rt| rt.block_on(run())),
        Cmd::Schema => mellifer_store::Store::kind_of(&Config::from_env().db)
            .map(|n| println!("{n}"))
            .map_err(Into::into),
        Cmd::InstallLaunchd => install(),
        Cmd::UninstallLaunchd => uninstall(),
        Cmd::Plist => {
            let cfg = Config::from_env();
            let exe = std::env::current_exe().unwrap_or_default();
            print!(
                "{}",
                launchd::plist(
                    &exe,
                    &std::env::var("PATH").unwrap_or_default(),
                    &cfg.home.join("melliferd.log")
                )
            );
            Ok(())
        }
    };
    if let Err(e) = r {
        eprintln!("melliferd: {e}");
        std::process::exit(1);
    }
}
