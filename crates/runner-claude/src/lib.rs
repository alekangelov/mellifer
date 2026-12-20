//! Spawns the user's installed `claude` binary in headless mode and parses its
//! stream-json events.
//!
//! Mellifer never touches Claude credentials: the user signs in inside
//! `claude` itself, and this crate only runs that unmodified binary.

pub mod events;

use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use tokio::task::JoinHandle;

pub use events::{Block, Denial, Event, Init, Message, RunResult, parse_line};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not start {bin}: {source}")]
    Spawn { bin: String, source: std::io::Error },
    #[error("i/o error talking to claude: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not signal run: {0}")]
    Signal(#[from] nix::Error),
    #[error("{field} must not start with '-' (got {value:?})")]
    InvalidArg { field: &'static str, value: String },
}

pub type Result<T> = std::result::Result<T, Error>;

/// Everything needed to start one headless run.
#[derive(Debug, Clone)]
pub struct RunConfig {
    /// The `claude` binary. Defaults to `claude` on `PATH`.
    pub claude_bin: PathBuf,
    pub cwd: PathBuf,
    pub prompt: String,
    /// Resume this session instead of starting a new one.
    pub resume: Option<String>,
    /// `--permission-mode` (default `auto`).
    pub permission_mode: String,
    /// Pass `--permission-prompts none`: anything that would prompt is denied.
    pub unattended: bool,
    pub allowed_tools: Vec<String>,
    pub disallowed_tools: Vec<String>,
    pub model: Option<String>,
    /// JSON schema text for `--json-schema`; the result carries `structured_output`.
    pub json_schema: Option<String>,
    pub append_system_prompt: Option<String>,
    /// JSON for `--settings` (e.g. sandbox settings).
    pub settings: Option<String>,
    /// Append every raw stdout line to this file.
    pub record_to: Option<PathBuf>,
}

impl RunConfig {
    pub fn new(cwd: impl Into<PathBuf>, prompt: impl Into<String>) -> Self {
        Self {
            claude_bin: PathBuf::from("claude"),
            cwd: cwd.into(),
            prompt: prompt.into(),
            resume: None,
            permission_mode: "auto".into(),
            unattended: true,
            allowed_tools: Vec::new(),
            disallowed_tools: Vec::new(),
            model: None,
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
        for (flag, v) in [
            ("--model", &self.model),
            ("--json-schema", &self.json_schema),
            ("--append-system-prompt", &self.append_system_prompt),
            ("--settings", &self.settings),
        ] {
            if let Some(v) = v {
                // `--flag=value` so a value starting with `-` stays a value.
                a.push(format!("{flag}={v}"));
            }
        }
        a.push("--".into());
        a.push(self.prompt.clone());
        a
    }
}

/// Stops a run from anywhere. Cheap to copy.
#[derive(Debug, Clone, Copy)]
pub struct Stopper {
    pid: u32,
}

impl Stopper {
    /// Send SIGINT (never SIGTERM) so the turn ends cleanly and `claude`
    /// still prints its final `result` with the cost so far.
    pub fn stop(&self) -> Result<()> {
        match kill(Pid::from_raw(self.pid as i32), Signal::SIGINT) {
            Ok(()) | Err(nix::Error::ESRCH) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// SIGINT the whole process group the run started (it is spawned as a
    /// group leader). Use after the run ended to stop anything it left behind.
    pub fn stop_group(&self) -> Result<()> {
        match nix::sys::signal::killpg(Pid::from_raw(self.pid as i32), Signal::SIGINT) {
            Ok(()) | Err(nix::Error::ESRCH) => Ok(()),
            Err(e) => Err(e.into()),
        }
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
    lines: Lines<BufReader<ChildStdout>>,
    stderr: Option<JoinHandle<String>>,
    record: Option<std::fs::File>,
    session_id: Option<String>,
    result: Option<RunResult>,
    pid: u32,
}

impl Run {
    pub fn spawn(cfg: &RunConfig) -> Result<Run> {
        cfg.validate()?;
        let mut cmd = Command::new(&cfg.claude_bin);
        cmd.args(cfg.args())
            .current_dir(&cfg.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Own process group: a Ctrl-C in the user's terminal must not hit runs.
            .process_group(0)
            .kill_on_drop(false);
        let mut child = cmd.spawn().map_err(|source| Error::Spawn {
            bin: cfg.claude_bin.display().to_string(),
            source,
        })?;
        let pid = child.id().unwrap_or_default();
        let stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");
        let stderr = tokio::spawn(async move {
            let mut s = String::new();
            let _ = stderr.read_to_string(&mut s).await;
            s
        });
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
            lines: BufReader::new(stdout).lines(),
            stderr: Some(stderr),
            record,
            session_id: cfg.resume.clone(),
            result: None,
            pid,
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn stopper(&self) -> Stopper {
        Stopper { pid: self.pid }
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
            let Some(line) = self.lines.next_line().await? else {
                return Ok(None);
            };
            if line.trim().is_empty() {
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
