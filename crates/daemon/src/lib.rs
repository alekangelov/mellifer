//! melliferd: owns every crew, goal and run. Serves JSON-RPC on
//! `~/.mellifer/d.sock`, runs a queue of `claude -p` (and `codex app-server`)
//! runs, merges finished goals and posts check-ins. Knows nothing about UI.

pub mod api;
pub mod awake;
pub mod boxes;
pub mod exec;
pub mod launchd;
pub mod lifecycle;
pub mod merge;
pub mod rent;
pub mod server;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mellifer_core::Id;
use mellifer_store::Store;
use tokio::sync::{Notify, watch};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Store(#[from] mellifer_store::Error),
    #[error("{0}")]
    Invalid(String),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Where things live and which binaries to run.
#[derive(Debug, Clone)]
pub struct Config {
    pub home: PathBuf,
    pub socket: PathBuf,
    pub db: PathBuf,
    /// The user's own `claude`. `MELLIFER_CLAUDE` overrides (tests use a fake).
    pub claude_bin: PathBuf,
    /// The user's own `codex`, for codex crews. `MELLIFER_CODEX` overrides.
    pub codex_bin: PathBuf,
    /// The user's own `gh`. `MELLIFER_GH` overrides.
    pub gh_bin: PathBuf,
    /// The user's own `ssh`, for boxes. `MELLIFER_SSH` overrides (tests use a fake).
    pub ssh_bin: PathBuf,
    /// Runs at once across all crews.
    pub max_live: usize,
    /// How often the scheduler wakes without being poked.
    pub tick: Duration,
    /// Hold `caffeinate` while runs are live.
    pub keep_awake: bool,
}

fn bin_from_env(var: &str, default: &str) -> PathBuf {
    std::env::var_os(var).map_or_else(|| PathBuf::from(default), PathBuf::from)
}

impl Config {
    pub fn from_env() -> Self {
        let home = mellifer_protocol::home_dir();
        Self {
            socket: home.join("d.sock"),
            db: home.join("mellifer.db"),
            home,
            claude_bin: bin_from_env("MELLIFER_CLAUDE", "claude"),
            codex_bin: bin_from_env("MELLIFER_CODEX", "codex"),
            gh_bin: bin_from_env("MELLIFER_GH", "gh"),
            ssh_bin: bin_from_env("MELLIFER_SSH", "ssh"),
            max_live: 6,
            tick: Duration::from_secs(5),
            keep_awake: cfg!(target_os = "macos"),
        }
    }
}

/// Stops a live run, whichever agent it is.
#[derive(Debug, Clone)]
pub(crate) enum Stopper {
    /// SIGINT to the `claude` process.
    Claude(mellifer_runner_claude::Stopper),
    /// `turn/interrupt`, then SIGINT to the process group after a grace period.
    Codex(mellifer_runner_codex::Stopper),
}

impl Stopper {
    pub fn stop(&self) {
        let _ = match self {
            Self::Claude(s) => s.stop().map_err(|e| e.to_string()),
            Self::Codex(s) => s.stop().map_err(|e| e.to_string()),
        };
    }
}

#[derive(Debug, Default)]
pub(crate) struct LiveRun {
    pub stopper: Option<Stopper>,
    /// Set by pause/stop so the end of the run is recorded as `stopped`.
    pub stop_requested: bool,
    pub crew_id: Id,
    /// The box it runs on; `None` for this Mac.
    pub box_name: Option<String>,
}

pub(crate) struct Inner {
    pub cfg: Config,
    store: Mutex<Store>,
    pub live: Mutex<HashMap<Id, LiveRun>>,
    pub wake: Notify,
    pub shutdown: watch::Sender<bool>,
    pub awake: Mutex<awake::KeepAwake>,
    /// Goals being merged right now.
    pub merging: Mutex<std::collections::HashSet<Id>>,
    /// Boxes being health-checked right now.
    pub checking: Mutex<std::collections::HashSet<String>>,
    /// Port forwards through box ControlMasters.
    pub forwards: Mutex<Vec<mellifer_protocol::ForwardView>>,
    /// Round-robin cursor per crew over its boxes.
    pub box_cursor: Mutex<HashMap<Id, usize>>,
    /// Crews told that their workers wait for a healthy box.
    pub box_waiting: Mutex<std::collections::HashSet<Id>>,
    /// How renting reaches Hetzner and waits (tests swap in a fake).
    pub rent: Mutex<rent::Settings>,
    /// Boxes Hetzner is still creating, or whose rent failed before they had an address.
    pub renting: Mutex<std::collections::BTreeMap<String, rent::Pending>>,
}

/// Cheap handle to the daemon's shared state.
#[derive(Clone)]
pub struct Daemon {
    pub(crate) inner: Arc<Inner>,
}

impl Daemon {
    pub fn new(cfg: Config) -> Result<Daemon> {
        let store = Store::open(&cfg.db)?;
        let recovered = store.recover_interrupted()?;
        if recovered > 0 {
            eprintln!(
                "melliferd: {recovered} run(s) left running by a previous daemon are now stopped"
            );
        }
        let (tx, _) = watch::channel(false);
        Ok(Daemon {
            inner: Arc::new(Inner {
                cfg,
                store: Mutex::new(store),
                live: Mutex::new(HashMap::new()),
                wake: Notify::new(),
                shutdown: tx,
                awake: Mutex::new(awake::KeepAwake::default()),
                merging: Mutex::new(Default::default()),
                checking: Mutex::new(Default::default()),
                forwards: Mutex::new(Vec::new()),
                box_cursor: Mutex::new(HashMap::new()),
                box_waiting: Mutex::new(Default::default()),
                rent: Mutex::new(rent::Settings::default()),
                renting: Mutex::new(Default::default()),
            }),
        })
    }

    pub fn config(&self) -> &Config {
        &self.inner.cfg
    }

    /// Run `f` with the store locked. Never call `db` again inside `f`.
    pub fn db<T>(&self, f: impl FnOnce(&Store) -> mellifer_store::Result<T>) -> Result<T> {
        let store = self.inner.store.lock().unwrap_or_else(|p| p.into_inner());
        Ok(f(&store)?)
    }

    /// Poke the scheduler.
    pub fn wake(&self) {
        self.inner.wake.notify_one();
    }

    pub fn live_count(&self) -> usize {
        self.inner.live.lock().map(|l| l.len()).unwrap_or(0)
    }

    pub fn request_shutdown(&self) {
        let _ = self.inner.shutdown.send(true);
    }

    pub fn shutdown_requested(&self) -> watch::Receiver<bool> {
        self.inner.shutdown.subscribe()
    }

    /// Serve the socket and run the scheduler until shut down. On the way
    /// out, live runs get SIGINT and up to `grace` to record their result.
    pub async fn serve(self, grace: Duration) -> Result<()> {
        let listener = server::bind(&self.inner.cfg.socket)?;
        let srv = tokio::spawn(server::accept_loop(self.clone(), listener));
        let sched = tokio::spawn(lifecycle::scheduler(self.clone()));
        // Runs a previous daemon left on boxes get SIGINT.
        tokio::spawn({
            let d = self.clone();
            async move { boxes::stop_orphans(&d).await }
        });
        // Rented boxes that were installing when the daemon stopped.
        rent::resume(&self);
        let mut rx = self.shutdown_requested();
        while !*rx.borrow() {
            if rx.changed().await.is_err() {
                break;
            }
        }
        srv.abort();
        lifecycle::stop_all(&self);
        let deadline = tokio::time::Instant::now() + grace;
        while self.live_count() > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        sched.abort();
        self.inner.awake.lock().map(|mut a| a.release()).ok();
        let _ = std::fs::remove_file(&self.inner.cfg.socket);
        Ok(())
    }
}
