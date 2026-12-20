//! `mellifer`: give crews goals and see how they're doing. Talks only to
//! melliferd, starting it if it isn't running.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use mellifer_core::{Agent, CheckIn, Crew, Goal, GoalStatus, Run, RunKind, usd};
use mellifer_protocol::{
    ChatListParams, ChatSendParams, Client, ClientError, CrewAddParams, CrewInfo, CrewUpdateParams,
    EventView, GoalBudgetParams, GoalCreateParams, PingResult, RunEventsParams, RunParams,
    StatusResult, TargetParams, method,
};
use serde_json::Value;

#[derive(Parser)]
#[command(
    name = "mellifer",
    version,
    about = "Crews of coding agents on your Mac"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Give a crew a goal.
    Goal {
        /// What to do. May end with "done when: ..." and "budget: $N".
        text: String,
        /// Crew to give it to (default: the crew for the current repo,
        /// added on first use).
        #[arg(long, short)]
        crew: Option<String>,
        /// How the crew knows it's finished.
        #[arg(long)]
        done_when: Option<String>,
        /// Budget in USD (default: the crew's).
        #[arg(long)]
        budget: Option<f64>,
    },
    /// Crews, goals, runs and today's spend.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Pause open goals (one with #N, one crew's with --crew, or all).
    Pause {
        goal: Option<String>,
        #[arg(long)]
        crew: Option<String>,
    },
    /// Resume paused goals and stopped runs.
    Resume {
        goal: Option<String>,
        #[arg(long)]
        crew: Option<String>,
    },
    /// Set a goal's budget in USD.
    Budget { goal: String, usd: f64 },
    /// Stop one run with SIGINT (it can be resumed).
    Stop { run: i64 },
    /// Show what a run did.
    Logs {
        run: i64,
        /// Keep printing new events.
        #[arg(long, short)]
        follow: bool,
    },
    /// Read a crew's chat, or say something / run a /command in it.
    Chat {
        crew: String,
        message: Vec<String>,
        #[arg(long, short)]
        follow: bool,
    },
    /// Manage crews.
    #[command(subcommand)]
    Crew(CrewCmd),
    /// Start, stop or check the daemon.
    #[command(subcommand)]
    Daemon(DaemonCmd),
}

#[derive(Subcommand)]
enum CrewCmd {
    /// Add a crew working on a git repository.
    Add {
        name: String,
        #[arg(long)]
        repo: PathBuf,
        /// Command that proves the work, run on the merged branch (e.g. "cargo test").
        #[arg(long)]
        test: Option<String>,
        /// Worker runs at once.
        #[arg(long)]
        parallel: Option<u32>,
        /// Default goal budget in USD.
        #[arg(long)]
        budget: Option<f64>,
        /// Minutes between standups.
        #[arg(long)]
        checkin: Option<u32>,
        /// Model for this crew's runs (default: your claude default).
        #[arg(long)]
        model: Option<String>,
        /// Agent for the crew's workers: claude (default) or codex. The lead
        /// always plans on claude.
        #[arg(long, value_parser = parse_agent)]
        agent: Option<Agent>,
    },
    /// List crews.
    List,
    /// Change a crew's settings ("" clears --test and --model).
    Set {
        name: String,
        #[arg(long)]
        test: Option<String>,
        #[arg(long)]
        parallel: Option<u32>,
        #[arg(long)]
        budget: Option<f64>,
        #[arg(long)]
        checkin: Option<u32>,
        #[arg(long)]
        model: Option<String>,
        /// claude or codex.
        #[arg(long, value_parser = parse_agent)]
        agent: Option<Agent>,
    },
}

fn parse_agent(s: &str) -> Result<Agent, String> {
    Agent::parse(&s.to_ascii_lowercase())
        .ok_or_else(|| format!("unknown agent {s:?}: use claude or codex"))
}

#[derive(Subcommand)]
enum DaemonCmd {
    Start,
    Stop,
    Status,
}

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn melliferd_path() -> PathBuf {
    if let Some(p) = std::env::var_os("MELLIFERD") {
        return PathBuf::from(p);
    }
    if let Ok(me) = std::env::current_exe()
        && let Some(dir) = me.parent()
    {
        let sib = dir.join("melliferd");
        if sib.exists() {
            return sib;
        }
    }
    PathBuf::from("melliferd")
}

fn start_daemon() -> Res<()> {
    let status = Command::new(melliferd_path())
        .args(["run", "--detach"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .map_err(|e| {
            format!(
                "could not start melliferd ({}): {e}",
                melliferd_path().display()
            )
        })?;
    if !status.success() {
        return Err("melliferd failed to start; see ~/.mellifer/melliferd.log".into());
    }
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(10) {
        if let Ok(mut c) = Client::connect_default()
            && c.call::<_, PingResult>(method::PING, ()).is_ok()
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("melliferd didn't come up; see ~/.mellifer/melliferd.log".into())
}

/// Connect, starting the daemon if nobody answers.
fn client() -> Res<Client> {
    match Client::connect_default() {
        Ok(c) => Ok(c),
        Err(ClientError::Connect { .. }) => {
            start_daemon()?;
            Ok(Client::connect_default()?)
        }
        Err(e) => Err(e.into()),
    }
}

fn goal_id(s: &str) -> Res<i64> {
    s.trim_start_matches('#')
        .parse()
        .map_err(|_| format!("expected a goal number like #3, got {s:?}").into())
}

fn ago(at: i64) -> String {
    let s = (chrono::Utc::now().timestamp() - at).max(0);
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86_399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

fn print_status(st: &StatusResult) {
    println!(
        "● {}  {} working  {} queued  {} need you  {} today{}",
        st.hostname,
        st.running,
        st.queued,
        st.needs_you,
        usd(st.today_usd),
        if st.keeping_awake {
            "  (keeping awake)"
        } else {
            ""
        }
    );
    if st.crews.is_empty() {
        println!(
            "\nNo crews yet. Add one: mellifer crew add web --repo ~/src/web --test \"npm test\""
        );
    }
    for c in &st.crews {
        println!("\n{}  {}", c.crew.name, c.crew.repo.display());
        if c.goals.is_empty() {
            println!("  no goals today");
        }
        for g in &c.goals {
            print_goal(&g.goal, &g.runs);
        }
    }
}

fn short(s: &str, n: usize) -> String {
    let s = s.lines().next().unwrap_or("");
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n - 1).collect::<String>() + "…"
    }
}

fn print_goal(g: &Goal, runs: &[Run]) {
    println!(
        "  #{} {}  [{}]  {} of {}{}",
        g.id,
        short(&g.text, 70),
        g.status,
        usd(g.spent_usd),
        usd(g.budget_usd),
        g.pr_url
            .as_deref()
            .map(|u| format!("  {u}"))
            .unwrap_or_default()
    );
    if let Some(n) = &g.note
        && g.status != GoalStatus::Done
    {
        println!("     {n}");
    }
    for r in runs {
        let name = match r.kind {
            RunKind::Lead => "lead".to_string(),
            RunKind::Worker => r.branch.clone().unwrap_or_else(|| r.title.clone()),
        };
        println!(
            "     run {:<4} {:<44} {:<10} {}",
            r.id,
            name,
            r.status.label(),
            usd(r.cost_usd)
        );
    }
}

fn print_checkin(c: &CheckIn) {
    let who = match c.author {
        mellifer_core::Author::You => "you",
        mellifer_core::Author::Lead => "lead",
        mellifer_core::Author::Crew => "crew",
    };
    let mut lines = c.text.lines();
    println!(
        "{who:>5} · {:>4}  {}",
        ago(c.at),
        lines.next().unwrap_or("")
    );
    for l in lines {
        println!("              {l}");
    }
}

/// One line per interesting event.
fn event_line(e: &Value) -> Option<String> {
    if let Some(m) = e.get("method").and_then(Value::as_str) {
        return codex_event_line(m, e.get("params").unwrap_or(&Value::Null));
    }
    let ty = e.get("type")?.as_str()?;
    match ty {
        "system" if e.get("subtype")?.as_str()? == "init" => Some(format!(
            "session {}  model {}",
            e["session_id"].as_str().unwrap_or("?"),
            e["model"].as_str().unwrap_or("?")
        )),
        "assistant" => {
            let mut out = Vec::new();
            for b in e.pointer("/message/content")?.as_array()? {
                match b["type"].as_str() {
                    Some("text") => out.push(b["text"].as_str().unwrap_or("").trim().to_string()),
                    Some("tool_use") => {
                        let input = &b["input"];
                        let arg = input["command"]
                            .as_str()
                            .or(input["file_path"].as_str())
                            .or(input["pattern"].as_str())
                            .unwrap_or("");
                        let arg: String =
                            arg.lines().next().unwrap_or("").chars().take(100).collect();
                        out.push(format!("→ {} {arg}", b["name"].as_str().unwrap_or("?")));
                    }
                    _ => {}
                }
            }
            (!out.is_empty()).then(|| out.join("\n"))
        }
        "result" => Some(format!(
            "result: {} · {} turns · {}{}",
            if e["is_error"].as_bool() == Some(true) {
                e["terminal_reason"].as_str().unwrap_or("error")
            } else {
                "ok"
            },
            e["num_turns"].as_u64().unwrap_or(0),
            usd(e["total_cost_usd"].as_f64().unwrap_or(0.0)),
            match e["permission_denials"].as_array().map(Vec::len) {
                Some(n) if n > 0 => format!(" · {n} denied"),
                _ => String::new(),
            }
        )),
        _ => None,
    }
}

/// A line for a stored `codex app-server` message (a Codex run's events).
fn codex_event_line(method: &str, p: &Value) -> Option<String> {
    let one_line =
        |s: &str| -> String { s.lines().next().unwrap_or("").chars().take(100).collect() };
    match method {
        "item/completed" => {
            let item = p.get("item")?;
            match item["type"].as_str()? {
                "agentMessage" => Some(item["text"].as_str()?.trim().to_string()),
                "commandExecution" => Some(format!(
                    "→ command {}{}",
                    one_line(item["command"].as_str().unwrap_or("")),
                    item["exitCode"]
                        .as_i64()
                        .map(|c| format!(" (exit {c})"))
                        .unwrap_or_default()
                )),
                "fileChange" => {
                    let paths: Vec<&str> = item["changes"]
                        .as_array()?
                        .iter()
                        .filter_map(|c| c["path"].as_str())
                        .collect();
                    Some(format!("→ edit {}", paths.join(", ")))
                }
                _ => None,
            }
        }
        "turn/completed" => Some(format!(
            "result: {}{}",
            p.pointer("/turn/status")?.as_str()?,
            p.pointer("/turn/error/message")
                .and_then(Value::as_str)
                .map(|m| format!(" · {m}"))
                .unwrap_or_default()
        )),
        m if m.ends_with("/requestApproval") => Some(format!(
            "denied {}",
            m.trim_start_matches("item/")
                .trim_end_matches("/requestApproval")
        )),
        _ => None,
    }
}

fn main() {
    if let Err(e) = run(Cli::parse()) {
        eprintln!("mellifer: {e}");
        std::process::exit(1);
    }
}

/// The crew whose repo is the git repo around the current directory. Adds
/// one named after the repo if there is none yet.
fn crew_for_cwd(c: &mut Client) -> Res<String> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .stderr(Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err("not in a git repo: pass --crew <name>".into());
    }
    let top = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let top = std::fs::canonicalize(&top).unwrap_or(top);
    let crews: Vec<Crew> = c.call(method::CREW_LIST, ())?;
    if let Some(found) = crews
        .iter()
        .find(|k| std::fs::canonicalize(&k.repo).unwrap_or_else(|_| k.repo.clone()) == top)
    {
        return Ok(found.name.clone());
    }
    let base = mellifer_core::slug(
        &top.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "crew".into()),
        32,
    );
    let base = if base.is_empty() {
        "crew".to_string()
    } else {
        base
    };
    let mut name = base.clone();
    let mut n = 2;
    while crews.iter().any(|k| k.name == name) {
        name = format!("{base}-{n}");
        n += 1;
    }
    let added: CrewInfo = c.call(
        method::CREW_ADD,
        CrewAddParams {
            name,
            repo: top,
            test_cmd: None,
            checkin_minutes: None,
            max_parallel: None,
            default_budget_usd: None,
            model: None,
            agent: None,
        },
    )?;
    let added = added.crew;
    eprintln!(
        "Added crew {} for {} (set a test command: mellifer crew set {} --test '<cmd>').",
        added.name,
        added.repo.display(),
        added.name
    );
    Ok(added.name)
}

fn run(cli: Cli) -> Res<()> {
    match cli.cmd {
        Cmd::Goal {
            text,
            crew,
            done_when,
            budget,
        } => {
            let mut c = client()?;
            let crew = match crew {
                Some(c) => c,
                None => crew_for_cwd(&mut c)?,
            };
            // Accept the chat form ("... done when: X budget: $N") in one string.
            let (text, done_when, budget) =
                match mellifer_core::command::parse_chat(&format!("/goal {text}")) {
                    mellifer_core::command::ChatCommand::Goal {
                        text: t,
                        done_when: d,
                        budget_usd: b,
                    } => (t, done_when.or(d), budget.or(b)),
                    _ => (text, done_when, budget),
                };
            let g: Goal = c.call(
                method::GOAL_CREATE,
                GoalCreateParams {
                    crew: crew.clone(),
                    text,
                    done_when,
                    budget_usd: budget,
                },
            )?;
            println!(
                "Goal #{} given to {crew} (budget {}). The lead is planning it.\nWatch: mellifer chat {crew} -f",
                g.id,
                usd(g.budget_usd)
            );
        }
        Cmd::Status { json } => {
            let st: StatusResult = client()?.call(method::STATUS, ())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&st)?);
            } else {
                print_status(&st);
            }
        }
        Cmd::Pause { goal, crew } => target(method::PAUSE, goal, crew, "Paused")?,
        Cmd::Resume { goal, crew } => target(method::RESUME, goal, crew, "Resumed")?,
        Cmd::Budget { goal, usd: amount } => {
            let g: Goal = client()?.call(
                method::GOAL_BUDGET,
                GoalBudgetParams {
                    goal_id: goal_id(&goal)?,
                    usd: amount,
                },
            )?;
            println!(
                "Goal #{} budget {} ({} spent).",
                g.id,
                usd(g.budget_usd),
                usd(g.spent_usd)
            );
        }
        Cmd::Stop { run } => {
            let r: Run = client()?.call(method::RUN_STOP, RunParams { run_id: run })?;
            println!("Run {} is {}.", r.id, r.status);
        }
        Cmd::Logs { run, follow } => {
            let mut c = client()?;
            let mut after = 0;
            loop {
                let evs: Vec<EventView> = c.call(
                    method::RUN_EVENTS,
                    RunEventsParams {
                        run_id: run,
                        after_seq: after,
                        limit: 1000,
                    },
                )?;
                for e in &evs {
                    after = e.seq;
                    if let Some(l) = event_line(&e.event) {
                        println!("{l}");
                    }
                }
                if !follow {
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        Cmd::Chat {
            crew,
            message,
            follow,
        } => {
            let mut c = client()?;
            let mut last = 0;
            if !message.is_empty() {
                let posted: Vec<CheckIn> = c.call(
                    method::CHAT_SEND,
                    ChatSendParams {
                        crew: crew.clone(),
                        text: message.join(" "),
                    },
                )?;
                for p in &posted {
                    print_checkin(p);
                    last = last.max(p.id);
                }
                if !follow {
                    return Ok(());
                }
            }
            loop {
                let msgs: Vec<CheckIn> = c.call(
                    method::CHAT_LIST,
                    ChatListParams {
                        crew: crew.clone(),
                        after_id: last,
                        limit: if last == 0 { 30 } else { 500 },
                    },
                )?;
                for m in &msgs {
                    print_checkin(m);
                    last = m.id;
                }
                if !follow {
                    break;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        Cmd::Crew(CrewCmd::Add {
            name,
            repo,
            test,
            parallel,
            budget,
            checkin,
            model,
            agent,
        }) => {
            let repo =
                std::fs::canonicalize(&repo).map_err(|e| format!("{}: {e}", repo.display()))?;
            let info: CrewInfo = client()?.call(
                method::CREW_ADD,
                CrewAddParams {
                    name,
                    repo,
                    test_cmd: test,
                    checkin_minutes: checkin,
                    max_parallel: parallel,
                    default_budget_usd: budget,
                    model,
                    agent,
                },
            )?;
            let c = info.crew;
            println!(
                "Crew {} on {} ({} workers, up to {} at once, goals {} by default{}).",
                c.name,
                c.repo.display(),
                info.agent,
                c.max_parallel,
                usd(c.default_budget_usd),
                c.test_cmd
                    .map(|t| format!(", proof: {t}"))
                    .unwrap_or_default()
            );
        }
        Cmd::Crew(CrewCmd::List) => {
            let crews: Vec<CrewInfo> = client()?.call(method::CREW_LIST, ())?;
            for CrewInfo { crew: c, agent } in crews {
                println!(
                    "{:<12} {}  {agent}  parallel {}  budget {}  test {}",
                    c.name,
                    c.repo.display(),
                    c.max_parallel,
                    usd(c.default_budget_usd),
                    c.test_cmd.unwrap_or_else(|| "-".into())
                );
            }
        }
        Cmd::Crew(CrewCmd::Set {
            name,
            test,
            parallel,
            budget,
            checkin,
            model,
            agent,
        }) => {
            let c: CrewInfo = client()?.call(
                method::CREW_UPDATE,
                CrewUpdateParams {
                    name,
                    test_cmd: test,
                    checkin_minutes: checkin,
                    max_parallel: parallel,
                    default_budget_usd: budget,
                    model,
                    agent,
                },
            )?;
            println!("Updated {} ({} workers).", c.crew.name, c.agent);
        }
        Cmd::Daemon(DaemonCmd::Start) => match Client::connect_default() {
            Ok(_) => println!("melliferd is already running."),
            Err(_) => {
                start_daemon()?;
                println!("melliferd started.");
            }
        },
        Cmd::Daemon(DaemonCmd::Stop) => match Client::connect_default() {
            Ok(mut c) => {
                let _: bool = c.call(method::SHUTDOWN, ())?;
                println!("melliferd is stopping (live runs get SIGINT and can be resumed).");
            }
            Err(_) => println!("melliferd isn't running."),
        },
        Cmd::Daemon(DaemonCmd::Status) => match Client::connect_default() {
            Ok(mut c) => {
                let p: PingResult = c.call(method::PING, ())?;
                println!("melliferd {} running (pid {}).", p.version, p.pid);
            }
            Err(_) => println!("melliferd isn't running."),
        },
    }
    Ok(())
}

fn target(m: &str, goal: Option<String>, crew: Option<String>, verb: &str) -> Res<()> {
    let goal_id = goal.as_deref().map(goal_id).transpose()?;
    let goals: Vec<Goal> = client()?.call(m, TargetParams { goal_id, crew })?;
    if goals.is_empty() {
        println!("No open goals.");
    }
    for g in goals {
        println!("{verb} goal #{} {} [{}].", g.id, g.text, g.status);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_lines() {
        let e = serde_json::json!({"type":"assistant","message":{"content":[
            {"type":"text","text":" hi "},
            {"type":"tool_use","name":"Bash","input":{"command":"cargo test\nmore"}}]}});
        assert_eq!(event_line(&e).unwrap(), "hi\n→ Bash cargo test");
        let r = serde_json::json!({"type":"result","is_error":false,"num_turns":3,"total_cost_usd":0.5,
            "permission_denials":[{"tool_name":"Bash"}]});
        assert_eq!(
            event_line(&r).unwrap(),
            "result: ok · 3 turns · $0.50 · 1 denied"
        );
        assert!(event_line(&serde_json::json!({"type":"rate_limit_event"})).is_none());
    }

    #[test]
    fn codex_event_lines() {
        let line = |v: serde_json::Value| event_line(&v);
        assert_eq!(
            line(
                serde_json::json!({"method":"item/completed","params":{"item":
                {"type":"commandExecution","command":"cargo test","exitCode":0}}})
            )
            .unwrap(),
            "→ command cargo test (exit 0)"
        );
        assert_eq!(
            line(
                serde_json::json!({"method":"item/completed","params":{"item":
                {"type":"agentMessage","text":" done "}}})
            )
            .unwrap(),
            "done"
        );
        assert_eq!(
            line(
                serde_json::json!({"method":"turn/completed","params":{"turn":
                {"status":"failed","error":{"message":"limit"}}}})
            )
            .unwrap(),
            "result: failed · limit"
        );
        assert_eq!(
            line(
                serde_json::json!({"id":0,"method":"item/fileChange/requestApproval","params":{}})
            )
            .unwrap(),
            "denied fileChange"
        );
        assert!(line(serde_json::json!({"method":"turn/started","params":{}})).is_none());
    }

    #[test]
    fn goal_ids() {
        assert_eq!(goal_id("#4").unwrap(), 4);
        assert_eq!(goal_id("4").unwrap(), 4);
        assert!(goal_id("x").is_err());
    }
}
