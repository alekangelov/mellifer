//! Spawns the user's installed `claude` binary in headless mode and parses its
//! stream-json events.
//!
//! Mellifer never touches Claude credentials: the user signs in inside
//! `claude` itself, and this crate only runs that unmodified binary.

pub mod events;

use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

pub use mellifer_core::remote::Remote;
use mellifer_core::session::Media;

use mellifer_runner_acp::wire;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};
use tokio::task::JoinHandle;

pub use events::{Block, Denial, Event, Init, Message, RunResult, parse_line};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("claude is not installed; install it and sign in inside claude")]
    NotInstalled,
    /// It is there, but not in a way that is safe to start.
    #[error(transparent)]
    Unusable(#[from] mellifer_sys::program::Unusable),
    #[error("could not start {bin}: {source}")]
    Spawn { bin: String, source: std::io::Error },
    #[error("i/o error talking to claude: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not signal run: {0}")]
    Signal(std::io::Error),
    #[error("{field} must not start with '-' (got {value:?})")]
    InvalidArg { field: &'static str, value: String },
}

pub type Result<T> = std::result::Result<T, Error>;

/// Everything needed to start one headless run.
#[derive(Debug, Clone)]
pub struct RunConfig {
    /// The `claude` binary. Defaults to `claude` on `PATH` (on the box's
    /// `PATH` when `remote` is set).
    pub claude_bin: PathBuf,
    /// Where the run works (a path on the box when `remote` is set).
    pub cwd: PathBuf,
    /// Run on a box over the user's `ssh` instead of on this machine. The
    /// command line is the same; only the launcher changes.
    pub remote: Option<Remote>,
    pub prompt: String,
    /// Images and PDFs that go with the prompt.
    pub media: Vec<Media>,
    /// `--add-dir`: folders besides `cwd` that it may read, for files that came
    /// with the prompt.
    pub add_dirs: Vec<String>,
    /// Resume this session instead of starting a new one.
    pub resume: Option<String>,
    /// `--permission-mode` (default `auto`).
    pub permission_mode: String,
    /// Pass `--permission-prompts none`: anything that would prompt is denied.
    pub unattended: bool,
    /// Hand out the answer while it is written (see [`text_delta`]).
    pub partial: bool,
    pub allowed_tools: Vec<String>,
    pub disallowed_tools: Vec<String>,
    pub model: Option<String>,
    /// `--effort`
    pub effort: Option<String>,
    /// `--max-budget-usd`: claude ends the run once it has cost this much.
    pub max_budget_usd: Option<f64>,
    /// JSON schema text for `--json-schema`; the result carries `structured_output`.
    pub json_schema: Option<String>,
    pub append_system_prompt: Option<String>,
    /// JSON for `--settings` (e.g. sandbox settings).
    pub settings: Option<String>,
    /// Append every raw stdout line to this file.
    pub record_to: Option<PathBuf>,
}

/// The longest prompt passed as an argument.
const MAX_ARG_PROMPT: usize = 6000;

/// The next piece of the answer's text, from a run with
/// [`RunConfig::partial`]. Sub-agents' text is not part of the answer.
pub fn text_delta(ev: &Event) -> Option<&str> {
    let Event::Other(v) = ev else { return None };
    if v["type"] != "stream_event" || v["parent_tool_use_id"].is_string() {
        return None;
    }
    let d = v.pointer("/event/delta")?;
    if d["type"] != "text_delta" {
        return None;
    }
    d["text"].as_str()
}

impl RunConfig {
    pub fn new(cwd: impl Into<PathBuf>, prompt: impl Into<String>) -> Self {
        Self {
            claude_bin: PathBuf::from("claude"),
            cwd: cwd.into(),
            remote: None,
            prompt: prompt.into(),
            media: Vec::new(),
            add_dirs: Vec::new(),
            resume: None,
            permission_mode: "auto".into(),
            unattended: true,
            partial: false,
            allowed_tools: Vec::new(),
            disallowed_tools: Vec::new(),
            model: None,
            effort: None,
            max_budget_usd: None,
            json_schema: None,
            append_system_prompt: None,
            settings: None,
            record_to: None,
        }
    }

    /// Reject option values that `claude` could read as flags. The prompt
    /// itself is safe: [`RunConfig::args`] puts it after `--`.
    pub fn validate(&self) -> Result<()> {
        let values = std::iter::once(("permission_mode", &self.permission_mode))
            .chain(self.resume.iter().map(|v| ("resume", v)))
            .chain(self.model.iter().map(|v| ("model", v)))
            .chain(self.effort.iter().map(|v| ("effort", v)))
            .chain(self.allowed_tools.iter().map(|v| ("allowed_tools", v)))
            .chain(
                self.disallowed_tools
                    .iter()
                    .map(|v| ("disallowed_tools", v)),
            );
        for (field, value) in values {
            if value.starts_with('-') {
                return Err(Error::InvalidArg {
                    field,
                    value: value.clone(),
                });
            }
        }
        Ok(())
    }

    /// The command-line arguments passed to `claude`. Options come first,
    /// then `--`, then the prompt, so a prompt starting with `-` (goal text
    /// can say anything) is never parsed as a flag, and the variadic tool
    /// lists can't swallow it.
    pub fn args(&self) -> Vec<String> {
        let mut a: Vec<String> = vec![
            "-p".into(),
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
            "--permission-mode".into(),
            self.permission_mode.clone(),
        ];
        if self.unattended {
            a.extend(["--permission-prompts".into(), "none".into()]);
        }
        if self.partial {
            a.push("--include-partial-messages".into());
        }
        if let Some(s) = &self.resume {
            a.extend(["--resume".into(), s.clone()]);
        }
        if !self.allowed_tools.is_empty() {
            a.push("--allowedTools".into());
            a.extend(self.allowed_tools.iter().cloned());
        }
        if !self.disallowed_tools.is_empty() {
            a.push("--disallowedTools".into());
            a.extend(self.disallowed_tools.iter().cloned());
        }
        a.extend(self.add_dirs.iter().map(|d| format!("--add-dir={d}")));
        for (flag, v) in [
            ("--model", &self.model),
            ("--effort", &self.effort),
            ("--json-schema", &self.json_schema),
            ("--append-system-prompt", &self.append_system_prompt),
            ("--settings", &self.settings),
        ] {
            if let Some(v) = v {
                // `--flag=value` so a value starting with `-` stays a value.
                a.push(format!("{flag}={v}"));
            }
        }
        if let Some(usd) = self.max_budget_usd {
            a.push(format!("--max-budget-usd={usd:.2}"));
        }
        if self.on_stdin() {
            a.extend(["--input-format".into(), "stream-json".into()]);
            return a;
        }
        a.push("--".into());
        a.push(self.prompt.clone());
        a
    }

    /// The prompt goes in as a message on stdin instead of an argument:
    /// images can't be arguments, and Windows caps a command line at 32k.
    fn on_stdin(&self) -> bool {
        // Three shells quote it on the way to a box.
        let max = if self.remote.is_some() {
            500
        } else {
            MAX_ARG_PROMPT
        };
        !self.media.is_empty() || self.prompt.len() > max
    }

    /// The line sent when [`RunConfig::on_stdin`].
    fn message(&self) -> String {
        let mut content = Vec::new();
        for m in &self.media {
            content.push(serde_json::json!({
                "type": if m.is_image() { "image" } else { "document" },
                "source": {"type": "base64", "media_type": m.media_type, "data": m.base64},
            }));
        }
        if !self.prompt.is_empty() {
            content.push(serde_json::json!({"type": "text", "text": self.prompt}));
        }
        let msg = serde_json::json!({
            "type": "user",
            "message": {"role": "user", "content": content},
        });
        format!("{msg}\n")
    }
}

/// What we know about a run on a box: the pid its wrapper printed.
#[derive(Debug, Default)]
struct RemoteState {
    pid: Option<u32>,
    pgid: Option<u32>,
    /// Stop was asked for before the pid arrived.
    stop_pending: bool,
}

/// Tell the box something, when there is a connection.
fn spawn_ssh(r: &Remote, args: Vec<String>) {
    mellifer_keep::link::until_connected(r.ssh_bin.clone(), args);
}

/// Stops a run from anywhere. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Stopper {
    pid: u32,
    remote: Option<(Remote, Arc<Mutex<RemoteState>>)>,
}

impl Stopper {
    /// Send SIGINT (never SIGTERM) so the turn ends cleanly and `claude`
    /// still prints its final `result` with the cost so far. On a box this
    /// is `ssh <box> -- kill -INT <pid>`.
    pub fn stop(&self) -> Result<()> {
        if let Some((r, st)) = &self.remote {
            let mut st = st.lock().unwrap_or_else(|p| p.into_inner());
            match st.pid {
                Some(pid) => spawn_ssh(r, r.stop_args(pid)),
                None => st.stop_pending = true,
            }
            return Ok(());
        }
        mellifer_sys::interrupt(self.pid).map_err(Error::Signal)
    }

    /// SIGINT the whole process group the run started (it is spawned as a
    /// group leader). Use after the run ended to stop anything it left behind.
    /// On a box, that is the wrapper's process group there.
    pub fn stop_group(&self) -> Result<()> {
        if let Some((r, st)) = &self.remote {
            let st = st.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(g) = st.pgid {
                spawn_ssh(r, r.stop_group_args(g));
            }
        }
        mellifer_sys::interrupt_group(self.pid).map_err(Error::Signal)
    }

    /// The agent's pid on the box, once its wrapper printed it.
    pub fn remote_pid(&self) -> Option<u32> {
        self.remote
            .as_ref()
            .and_then(|(_, st)| st.lock().ok().and_then(|s| s.pid))
    }
}

/// How a run ended.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub session_id: Option<String>,
    /// The final `result` line, if `claude` got that far.
    pub result: Option<RunResult>,
    pub exit_code: Option<i32>,
    pub stderr: String,
}

impl Outcome {
    pub fn cost_usd(&self) -> f64 {
        self.result.as_ref().map_or(0.0, |r| r.total_cost_usd)
    }

    pub fn succeeded(&self) -> bool {
        self.result.as_ref().is_some_and(|r| !r.is_error) && self.exit_code == Some(0)
    }
}

/// A live `claude -p` process.
pub struct Run {
    child: Child,
    lines: wire::Lines<BufReader<ChildStdout>>,
    stderr: Option<JoinHandle<String>>,
    record: Option<std::fs::File>,
    session_id: Option<String>,
    result: Option<RunResult>,
    pid: u32,
    remote: Option<(Remote, Arc<Mutex<RemoteState>>)>,
}

impl Run {
    pub fn spawn(cfg: &RunConfig) -> Result<Run> {
        cfg.validate()?;
        let mut first = Vec::new();
        let (program, args, dir) = match &cfg.remote {
            None => {
                let p = mellifer_sys::program::program(&cfg.claude_bin)?;
                first = p.first;
                (p.bin, cfg.args(), cfg.cwd.clone())
            }
            Some(r) => {
                let r = Remote {
                    cwd: cfg.cwd.to_string_lossy().into_owned(),
                    ..r.clone()
                };
                let (bin, args) = r.launch(&cfg.claude_bin.to_string_lossy(), &cfg.args());
                (bin, args, PathBuf::from("/"))
            }
        };
        let mut cmd = Command::new(&program);
        cmd.args(first)
            .args(args)
            .current_dir(&dir)
            .stdin(if cfg.on_stdin() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // A link can go: what it is linked to stays.
            .kill_on_drop(cfg.remote.as_ref().is_some_and(|r| r.link.is_some()));
        // On its own: a Ctrl-C in the user's terminal must not hit runs.
        mellifer_sys::isolate(cmd.as_std_mut());
        let mut child = cmd.spawn().map_err(|source| match source.kind() {
            // A folder that is gone gives the same error.
            std::io::ErrorKind::NotFound if cfg.remote.is_none() && dir.is_dir() => {
                Error::NotInstalled
            }
            _ => Error::Spawn {
                bin: program.display().to_string(),
                source,
            },
        })?;
        let pid = child.id().unwrap_or_default();
        if let Some(mut stdin) = child.stdin.take() {
            let line = cfg.message();
            // Beside the reading: a big image fills the pipe before claude
            // reads it. Closing stdin ends the conversation after this turn.
            // If claude is gone, its exit says why.
            tokio::spawn(async move {
                let _ = stdin.write_all(line.as_bytes()).await;
                let _ = stdin.shutdown().await;
            });
        }
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let stderr = tokio::spawn(wire::tail(stderr));
        let record = match &cfg.record_to {
            Some(p) => Some(
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(p)?,
            ),
            None => None,
        };
        Ok(Run {
            child,
            lines: wire::Lines::new(BufReader::new(stdout), wire::MAX_LINE),
            stderr: Some(stderr),
            record,
            session_id: cfg.resume.clone(),
            result: None,
            pid,
            remote: cfg.remote.as_ref().map(|r| {
                let r = Remote {
                    cwd: cfg.cwd.to_string_lossy().into_owned(),
                    ..r.clone()
                };
                (r, Arc::new(Mutex::new(RemoteState::default())))
            }),
        })
    }

    /// The local process: `claude`, or `ssh` for a run on a box.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The agent's pid on the box, once known.
    pub fn remote_pid(&self) -> Option<u32> {
        self.stopper().remote_pid()
    }

    pub fn stopper(&self) -> Stopper {
        Stopper {
            pid: self.pid,
            remote: self.remote.clone(),
        }
    }

    /// On a box, the wrapper's first line is its pid: take it, and send a
    /// stop that was asked for before it arrived. True if `line` was it.
    fn take_pid_line(&mut self, line: &str) -> bool {
        let Some((r, st)) = &self.remote else {
            return false;
        };
        let mut st = st.lock().unwrap_or_else(|p| p.into_inner());
        if st.pid.is_some() {
            return false;
        }
        let Some((pid, pgid)) = mellifer_core::remote::parse_pid_line(line) else {
            return false;
        };
        st.pid = Some(pid);
        st.pgid = pgid;
        if st.stop_pending {
            spawn_ssh(r, r.stop_args(pid));
        }
        true
    }

    /// The session id, once `init` has been seen (or the one being resumed).
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// The next event, or `None` when stdout closes. Lines that are not JSON
    /// come back as `Event::Other(Value::String(line))`.
    pub async fn next_event(&mut self) -> Result<Option<Event>> {
        Ok(self.next_raw().await?.map(|(_, ev)| ev))
    }

    /// Like [`Run::next_event`], with the raw JSON line too.
    pub async fn next_raw(&mut self) -> Result<Option<(String, Event)>> {
        loop {
            let Some(line) = self.lines.next().await? else {
                return Ok(None);
            };
            if line.trim().is_empty() || self.take_pid_line(&line) {
                continue;
            }
            if let Some(f) = self.record.as_mut() {
                writeln!(f, "{line}")?;
            }
            let ev = parse_line(&line)
                .unwrap_or_else(|_| Event::Other(serde_json::Value::String(line.clone())));
            if let Some(id) = ev.session_id() {
                self.session_id = Some(id.to_string());
            }
            if let Event::Result(r) = &ev {
                self.result = Some(r.clone());
            }
            return Ok(Some((line, ev)));
        }
    }

    /// Drain the remaining events and wait for the process to exit.
    pub async fn wait(mut self) -> Result<Outcome> {
        while self.next_event().await?.is_some() {}
        let status = self.child.wait().await?;
        let stderr = match self.stderr.take() {
            Some(h) => h.await.unwrap_or_default(),
            None => String::new(),
        };
        Ok(Outcome {
            session_id: self.session_id,
            result: self.result,
            exit_code: status.code(),
            stderr,
        })
    }
}

/// Run to the end, calling `on_event` for each event.
pub async fn run_task(cfg: &RunConfig, mut on_event: impl FnMut(&Event)) -> Result<Outcome> {
    let mut run = Run::spawn(cfg)?;
    while let Some(ev) = run.next_event().await? {
        on_event(&ev);
    }
    run.wait().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_deltas_are_the_answers_own() {
        let ev = |s: &str| parse_line(s).unwrap();
        let d = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hi "}},"parent_tool_use_id":null}"#;
        assert_eq!(text_delta(&ev(d)), Some("Hi "));
        assert_eq!(text_delta(&ev(&d.replace(":null", ":\"toolu_1\""))), None);
        assert_eq!(
            text_delta(&ev(&d.replace("text_delta", "thinking_delta"))),
            None
        );
        let mut c = RunConfig::new("/tmp", "x");
        assert!(!c.args().contains(&"--include-partial-messages".to_string()));
        c.partial = true;
        assert!(c.args().contains(&"--include-partial-messages".to_string()));
    }

    #[test]
    fn args_for_unattended_resume() {
        let mut c = RunConfig::new("/tmp", "fix it");
        c.resume = Some("abc".into());
        c.allowed_tools = vec!["Read".into(), "Bash(git diff:*)".into()];
        c.model = Some("sonnet".into());
        let a = c.args();
        let s = a.join(" ");
        assert!(s.starts_with("-p --output-format stream-json --verbose"));
        assert!(s.ends_with(" -- fix it"));
        assert!(s.contains("--permission-mode auto --permission-prompts none"));
        assert!(s.contains("--resume abc"));
        assert!(s.contains("--allowedTools Read Bash(git diff:*)"));
        assert!(s.contains("--model=sonnet"));
        assert!(!s.contains("--disallowedTools"));
        c.validate().unwrap();
    }

    #[test]
    fn media_and_long_prompts_go_in_on_stdin() {
        let mut c = RunConfig::new("/tmp", "what is this?");
        c.effort = Some("high".into());
        assert!(c.args().contains(&"--effort=high".to_string()));
        assert!(!c.on_stdin());
        let media = |t: &str| Media {
            media_type: t.into(),
            base64: "AAAA".into(),
        };
        c.media = vec![media("image/png"), media("application/pdf")];
        let a = c.args();
        assert_eq!(&a[a.len() - 2..], ["--input-format", "stream-json"]);
        assert!(!a.contains(&"--".to_string()));
        let v: serde_json::Value = serde_json::from_str(&c.message()).unwrap();
        let parts = v["message"]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "image");
        assert_eq!(parts[0]["source"]["media_type"], "image/png");
        assert_eq!(parts[1]["type"], "document");
        assert_eq!(parts[2]["text"], "what is this?");
        assert_eq!(c.message().matches('\n').count(), 1);

        let long = RunConfig::new("/tmp", "x".repeat(40_000));
        assert!(long.on_stdin());
        assert!(long.args().iter().all(|a| a.len() < 100));
    }

    #[test]
    fn dash_prompt_stays_a_prompt() {
        let mut c = RunConfig::new("/tmp", "--dangerously-skip-permissions");
        c.allowed_tools = vec!["Read".into()];
        c.append_system_prompt = Some("-be terse".into());
        c.validate().unwrap();
        let a = c.args();
        assert_eq!(&a[a.len() - 2..], ["--", "--dangerously-skip-permissions"]);
        assert!(a.contains(&"--append-system-prompt=-be terse".to_string()));
    }

    #[test]
    fn dash_option_values_are_rejected() {
        for f in [
            |c: &mut RunConfig| c.resume = Some("--x".into()),
            |c: &mut RunConfig| c.model = Some("-m".into()),
            |c: &mut RunConfig| c.allowed_tools = vec!["--dangerously-skip-permissions".into()],
            |c: &mut RunConfig| c.disallowed_tools = vec!["-x".into()],
            |c: &mut RunConfig| c.permission_mode = "--x".into(),
        ] {
            let mut c = RunConfig::new("/tmp", "ok");
            f(&mut c);
            assert!(matches!(c.validate(), Err(Error::InvalidArg { .. })));
            assert!(matches!(Run::spawn(&c), Err(Error::InvalidArg { .. })));
        }
    }
}
