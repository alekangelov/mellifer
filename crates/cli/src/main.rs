//! `mellifer`: give crews goals and see how they're doing. Talks only to
//! melliferd, starting it if it isn't running.

mod home;
mod inbox;
mod update;

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use mellifer_core::{Agent, CheckIn, Crew, Goal, GoalStatus, Run, RunKind, RunMode, usd};
use mellifer_protocol::{
    BoxAddParams, BoxAutoPortsParams, BoxForwardParams, BoxHealth, BoxNameParams, BoxOffer,
    BoxReleaseParams, BoxRentParams, BoxUnforwardParams, BoxView, ChatListParams, ChatSendParams,
    Client, ClientError, CrewAddParams, CrewInfo, CrewUpdateParams, EventView, ForwardView,
    GoalBudgetParams, GoalCreateParams, PingResult, RunEventsParams, RunParams, StatusInfo,
    TargetParams, agents, method,
};
use serde_json::Value;

#[derive(Parser)]
#[command(
    name = "mellifer",
    version = mellifer_protocol::VERSION,
    about = "Crews of coding agents on your own machine"
)]
struct Cli {
    /// Give the command to the Mellifer that is always on on this box.
    #[arg(long, global = true, value_name = "BOX")]
    on: Option<String>,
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
    /// What needs you: blocked goals, unread chats, work to review, and the
    /// next command.
    #[command(after_long_help = inbox::HELP)]
    Inbox {
        /// Only this crew's goals, without chats.
        #[arg(long)]
        crew: Option<String>,
        /// Leave out goals that finished more than this many days ago (the
        /// daemon keeps 1 day at most; see Limits in --help).
        #[arg(long, default_value_t = mellifer_core::attention::DEFAULT_DAYS,
              value_parser = clap::value_parser!(u32).range(1..))]
        days: u32,
        /// Print a JSON array instead (fields in --help).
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
    /// Read what a project's files would start with an agent, and allow it
    /// or not. Goals and chats that wait for it go on.
    Allow {
        /// Take back what you allowed in this folder's repository.
        #[arg(long, value_name = "FOLDER")]
        forget: Option<PathBuf>,
    },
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
    /// Machines crews can run workers on, over your own ssh.
    #[command(subcommand, name = "box")]
    Box(BoxCmd),
    /// Let Mellifer go on on a box while this computer is off.
    #[command(subcommand)]
    Home(home::HomeCmd),
    /// Start, stop or check the daemon.
    #[command(subcommand)]
    Daemon(DaemonCmd),
    /// Get the newest version of Mellifer. Who is at work goes on after it.
    Update {
        /// Only say whether there is one.
        #[arg(long)]
        check: bool,
        /// Go back to the version before.
        #[arg(long, conflicts_with = "check")]
        back: bool,
        /// Don't ask.
        #[arg(long)]
        yes: bool,
    },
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
        /// Boxes for this crew's workers, comma-separated.
        #[arg(long, value_delimiter = ',')]
        boxes: Option<Vec<String>>,
        /// Where workers run: local (default), box, or overflow (this Mac
        /// first, then the boxes).
        #[arg(long = "run", value_parser = parse_run_mode)]
        run_mode: Option<RunMode>,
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
        /// Boxes for this crew's workers, comma-separated ("" clears them).
        #[arg(long, value_delimiter = ',')]
        boxes: Option<Vec<String>>,
        /// local, box or overflow.
        #[arg(long = "run", value_parser = parse_run_mode)]
        run_mode: Option<RunMode>,
    },
}

fn parse_run_mode(s: &str) -> Result<RunMode, String> {
    RunMode::parse(&s.to_ascii_lowercase())
        .ok_or_else(|| format!("unknown run mode {s:?}: use local, box or overflow"))
}

/// `3000` → (3000, 3000); `3000:8080` → remote 3000 at local 8080.
fn parse_ports(s: &str) -> Result<(u16, u16), String> {
    let port = |p: &str| {
        p.trim()
            .parse::<u16>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| format!("bad port {p:?}"))
    };
    match s.split_once(':') {
        Some((r, l)) => Ok((port(r)?, port(l)?)),
        None => {
            let p = port(s)?;
            Ok((p, p))
        }
    }
}

fn print_box(b: &BoxView) {
    let health = match b.health {
        BoxHealth::Ok => "ok",
        BoxHealth::Failing => "failing",
        BoxHealth::Unknown => "unchecked",
    };
    let latency = b
        .latency_ms
        .map(|l| format!("{l} ms"))
        .unwrap_or_else(|| "-".into());
    println!(
        "{:<12} {:<28} {:<9} {:>7}  {} running",
        b.name, b.destination, health, latency, b.running
    );
    if let Some(state) = &b.provision {
        let id = b
            .hetzner_id
            .map(|i| format!(", Hetzner server {i}"))
            .unwrap_or_default();
        println!("             rented: {state}{id}");
    }
    if let Some(c) = &b.check {
        let tool = |name: &str, v: &Option<String>| {
            format!("{name} {}", v.as_deref().unwrap_or("missing"))
        };
        println!(
            "             {} · {} · {}  (checked {} ago)",
            tool("git", &c.git),
            tool("claude", &c.claude),
            tool("codex", &c.codex),
            ago(c.at)
        );
        if let Some(e) = &c.error {
            println!("             {e}");
        }
    }
    for f in &b.forwards {
        print_forward(f);
    }
}

fn print_forward(f: &ForwardView) {
    println!(
        "             port {} → 127.0.0.1:{}{}",
        f.remote_port,
        f.local_port,
        if f.auto { " (auto)" } else { "" }
    );
    if f.project.is_some() || f.command.is_some() {
        println!("               {} at {}", f.label(), f.short_address());
    }
}

fn parse_agent(s: &str) -> Result<Agent, String> {
    Agent::parse(&s.to_ascii_lowercase())
        // Only those that can be held in a sandbox while nobody watches.
        .filter(|a| a.can().crew)
        .ok_or_else(|| format!("{s:?} can't work in a crew: use claude or codex"))
}

#[derive(Subcommand)]
enum BoxCmd {
    /// Add a box you can `ssh` to (checks ssh, git, claude and codex there).
    Add {
        /// Short name: lowercase letters, digits and '-'.
        name: String,
        /// What you'd type after `ssh`: an alias, user@host or ssh://user@host:port.
        destination: String,
    },
    /// Boxes with health, latency, running work and forwarded ports.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Remove a box (it must have no runs going).
    #[command(alias = "remove")]
    Rm { name: String },
    /// Check a box again.
    Check { name: String },
    /// Reach a port on the box at 127.0.0.1 here: <port> or <remote>:<local>.
    Forward { name: String, port: String },
    /// Turn on or off forwarding ports by themselves when something starts
    /// listening on the box (on by default).
    AutoPorts {
        name: String,
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Stop forwarding a local port.
    Unforward { name: String, local_port: u16 },
    /// Server types you can rent on your Hetzner account, with monthly prices.
    Prices {
        #[arg(long)]
        json: bool,
    },
    /// Rent a box on your own Hetzner account (needs HCLOUD_TOKEN or
    /// ~/.mellifer/hcloud-token). Asks before it spends money.
    Rent {
        /// Short name: lowercase letters, digits and '-'.
        name: String,
        /// Hetzner server type, e.g. cx33 (see `mellifer box prices`).
        #[arg(long = "type")]
        server_type: String,
        /// Hetzner location, e.g. fsn1.
        #[arg(long)]
        location: String,
        /// Your ssh public key (default: ~/.ssh/id_ed25519.pub, id_ecdsa.pub or id_rsa.pub).
        #[arg(long)]
        key: Option<PathBuf>,
        /// Don't ask (for scripts).
        #[arg(long)]
        yes: bool,
    },
    /// Delete a rented box's Hetzner server and everything on it.
    Release {
        name: String,
        /// Don't ask (for scripts).
        #[arg(long)]
        yes: bool,
    },
}

fn home() -> PathBuf {
    mellifer_sys::user_home().unwrap_or_else(|| PathBuf::from("/"))
}

/// `~/x` → `$HOME/x`.
fn expand_tilde(p: PathBuf) -> PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => home().join(rest),
        Err(_) => p,
    }
}

/// The first of ~/.ssh/id_ed25519.pub, id_ecdsa.pub, id_rsa.pub that exists.
fn default_pubkey(home: &std::path::Path) -> Option<PathBuf> {
    ["id_ed25519.pub", "id_ecdsa.pub", "id_rsa.pub"]
        .iter()
        .map(|f| home.join(".ssh").join(f))
        .find(|p| p.is_file())
}

/// Ask a yes/no question on the terminal. Without a terminal, refuse unless
/// `--yes` was given.
fn confirm(question: &str, yes: bool) -> Res<bool> {
    use std::io::{BufRead, IsTerminal, Write};
    if yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        return Err("not a terminal: pass --yes to confirm".into());
    }
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(is_yes(&line))
}

/// Without characters that hide or turn a part of the line.
fn readable(t: &str) -> String {
    let odd = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}'
                | '\u{e0000}'..='\u{e007f}')
    };
    t.chars()
        .map(|c| if odd(c) { '\u{fffd}' } else { c })
        .collect()
}

fn is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn eur(v: f64) -> String {
    format!("€{v:.2}")
}

fn print_offers(offers: &[BoxOffer]) {
    println!(
        "{:<8} {:>4} {:>6} {:>7}  {:<6} {:>12} {:>12}",
        "TYPE", "CPU", "RAM", "DISK", "WHERE", "HETZNER/MO", "PRICE/MO"
    );
    for o in offers {
        println!(
            "{:<8} {:>4} {:>5}G {:>6}G  {:<6} {:>12} {:>12}",
            o.server_type,
            o.cores,
            o.memory_gb,
            o.disk_gb,
            o.location,
            eur(o.hetzner_net_eur),
            eur(o.price_eur)
        );
    }
    println!("\nThe last column is what Hetzner bills your own account, VAT included.");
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
        let sib = dir.join(format!("melliferd{}", std::env::consts::EXE_SUFFIX));
        if sib.exists() {
            return sib;
        }
    }
    PathBuf::from("melliferd")
}

fn start_daemon() -> Res<()> {
    mellifer_sys::no_inherited_stdio();
    let status = Command::new(melliferd_path())
        .env("MELLIFER_HOME", home::own())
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
        if let Ok(mut c) = home::connect()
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
    match home::connect() {
        Ok(c) => Ok(c),
        Err(ClientError::Connect { .. }) => {
            start_daemon()?;
            Ok(home::connect()?)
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
    span((chrono::Utc::now().timestamp() - at).max(0))
}

/// Seconds as `5s`, `5m`, `5h` or `5d`.
fn span(s: i64) -> String {
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86_399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

fn print_status(info: &StatusInfo) {
    let st = &info.status;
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
        let placement = info
            .crew_boxes
            .get(&c.crew.id)
            .filter(|b| b.run_mode != RunMode::Local)
            .map(|b| format!("  (workers: {} on {})", b.run_mode, b.boxes.join(", ")))
            .unwrap_or_default();
        println!("\n{}  {}{placement}", c.crew.name, c.crew.repo.display());
        if c.goals.is_empty() {
            println!("  no goals today");
        }
        for g in &c.goals {
            print_goal(&g.goal, &g.runs, info);
        }
    }
    if !info.boxes.is_empty() {
        println!();
        for b in &info.boxes {
            print_box(b);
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

fn print_goal(g: &Goal, runs: &[Run], info: &StatusInfo) {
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
        let place = info
            .run_box(r.id)
            .map(|b| format!("  on {b}"))
            .unwrap_or_default();
        println!(
            "     run {:<4} {:<44} {:<10} {}{place}",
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
    let cli = Cli::parse();
    if let Err(e) = home::on(cli.on.clone())
        .and_then(|()| update::settle())
        .and_then(|()| run(cli))
    {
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
    let top = mellifer_sys::canonicalize(&top).unwrap_or(top);
    let crews: Vec<Crew> = c.call(method::CREW_LIST, ())?;
    if let Some(found) = crews
        .iter()
        .find(|k| mellifer_sys::canonicalize(&k.repo).unwrap_or_else(|_| k.repo.clone()) == top)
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
            boxes: None,
            run_mode: None,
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
                None if home::is_on() => return Err("say which crew there: --crew".into()),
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
            let st: StatusInfo = client()?.call(method::STATUS, ())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&st)?);
            } else {
                print_status(&st);
            }
        }
        Cmd::Inbox { crew, days, json } => {
            let st: StatusInfo = client()?.call(method::STATUS, ())?;
            let now = chrono::Utc::now().timestamp();
            let items = inbox::items(&st, crew.as_deref(), now, days)?;
            let crews = &st.status.crews;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&inbox::json(&items, crews))?
                );
            } else {
                print!("{}", inbox::text(&items, crews));
            }
        }
        Cmd::Pause { goal, crew } => target(method::PAUSE, goal, crew, "Paused")?,
        Cmd::Resume { goal, crew } => target(method::RESUME, goal, crew, "Resumed")?,
        Cmd::Allow { forget: Some(dir) } => {
            let path = std::path::absolute(dir)?.to_string_lossy().into_owned();
            let had: bool = client()?.call(agents::FORGET_STARTS, agents::FolderParams { path })?;
            println!(
                "{}",
                match had {
                    true => "Taken back. You are asked before the next agent starts there.",
                    false => "You haven't allowed any files there.",
                }
            );
        }
        Cmd::Allow { forget: None } => {
            let st: StatusInfo = client()?.call(method::STATUS, ())?;
            let all = st.questions.into_iter();
            let all: Vec<_> = all.filter(|q| q.id.starts_with(agents::START)).collect();
            if all.is_empty() {
                println!("Nothing waits for this.");
            }
            for q in all {
                let lines = |t: &str| t.lines().for_each(|l| println!("  {}", readable(l)));
                println!("{}:", readable(&q.chat));
                lines(&q.detail);
                if let Some(c) = &q.command {
                    println!("Starts:");
                    lines(c);
                }
                if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                    return Err("this has to be read: run it in a terminal".into());
                }
                let yes = confirm("Allow these files?", false)?;
                let choice = if yes { "allow" } else { "no" };
                let p = agents::AnswerParams {
                    id: q.session,
                    goal: q.goal,
                    question: q.id,
                    choice: choice.into(),
                    reason: String::new(),
                    by: agents::BY_CLI.into(),
                };
                let _: bool = client()?.call(agents::ANSWER, p)?;
                println!("{}", if yes { "Allowed." } else { "Not started." });
            }
        }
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
            boxes,
            run_mode,
        }) => {
            let repo = match home::is_on() {
                // A folder on the box, which only it can look at.
                true => repo,
                false => mellifer_sys::canonicalize(&repo)
                    .map_err(|e| format!("{}: {e}", repo.display()))?,
            };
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
                    boxes,
                    run_mode,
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
            for CrewInfo {
                crew: c,
                agent,
                boxes,
                run_mode,
            } in crews
            {
                let place = if run_mode == RunMode::Local {
                    String::new()
                } else {
                    format!("  run {run_mode} on {}", boxes.join(","))
                };
                println!(
                    "{:<12} {}  {agent}  parallel {}  budget {}  test {}{place}",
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
            boxes,
            run_mode,
        }) => {
            // `--boxes ""` clears the list.
            let boxes = boxes.map(|b| {
                b.into_iter()
                    .map(|n| n.trim().to_string())
                    .filter(|n| !n.is_empty())
                    .collect::<Vec<_>>()
            });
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
                    boxes,
                    run_mode,
                },
            )?;
            let place = if c.run_mode == RunMode::Local {
                format!("on {}", mellifer_sys::THIS_MACHINE)
            } else {
                format!("run {} on {}", c.run_mode, c.boxes.join(", "))
            };
            println!("Updated {} ({} workers, {place}).", c.crew.name, c.agent);
        }
        Cmd::Box(BoxCmd::Add { name, destination }) => {
            let b: BoxView = client()?.call(method::BOX_ADD, BoxAddParams { name, destination })?;
            print_box(&b);
            if b.health != BoxHealth::Ok {
                println!(
                    "\nIt takes no work until a check passes. Make sure `ssh {}` works without \
                     a prompt and that git and claude are installed there (sign in by running \
                     `claude` on the box once), then: mellifer box check {}",
                    b.destination, b.name
                );
            }
        }
        Cmd::Box(BoxCmd::List { json }) => {
            let boxes: Vec<BoxView> = client()?.call(method::BOX_LIST, ())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&boxes)?);
            } else if boxes.is_empty() {
                println!("No boxes. Add one: mellifer box add <name> <ssh-destination>");
            }
            if !json {
                for b in &boxes {
                    print_box(b);
                }
            }
        }
        Cmd::Box(BoxCmd::Rm { name }) => {
            let _: bool =
                client()?.call(method::BOX_REMOVE, BoxNameParams { name: name.clone() })?;
            println!("Removed box {name}.");
        }
        Cmd::Box(BoxCmd::Check { name }) => {
            let b: BoxView = client()?.call(method::BOX_CHECK, BoxNameParams { name })?;
            print_box(&b);
        }
        Cmd::Box(BoxCmd::Forward { name, port }) => {
            let (remote_port, local_port) = parse_ports(&port)?;
            let f: ForwardView = client()?.call(
                method::BOX_FORWARD,
                BoxForwardParams {
                    name,
                    remote_port,
                    local_port: Some(local_port),
                },
            )?;
            println!(
                "Port {} on {} is at http://127.0.0.1:{}",
                f.remote_port, f.box_name, f.local_port
            );
        }
        Cmd::Box(BoxCmd::AutoPorts { name, state }) => {
            let on = state == "on";
            let b: BoxView =
                client()?.call(method::BOX_AUTO_PORTS, BoxAutoPortsParams { name, on })?;
            println!(
                "Ports that open on {} {} here by themselves.",
                b.name,
                if on {
                    "now show up"
                } else {
                    "no longer show up"
                }
            );
        }
        Cmd::Box(BoxCmd::Unforward { name, local_port }) => {
            let f: ForwardView = client()?.call(
                method::BOX_UNFORWARD,
                BoxUnforwardParams { name, local_port },
            )?;
            println!(
                "Stopped forwarding 127.0.0.1:{} ({}:{}).",
                f.local_port, f.box_name, f.remote_port
            );
        }
        Cmd::Box(BoxCmd::Prices { json }) => {
            let offers: Vec<BoxOffer> = client()?.call(method::BOX_PRICES, ())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&offers)?);
            } else {
                print_offers(&offers);
            }
        }
        Cmd::Box(BoxCmd::Rent {
            name,
            server_type,
            location,
            key,
            yes,
        }) => {
            let key = match key {
                Some(k) => expand_tilde(k),
                None => default_pubkey(&home()).ok_or(
                    "no ssh public key found in ~/.ssh (id_ed25519.pub, id_ecdsa.pub, \
                     id_rsa.pub); pass --key <file.pub>",
                )?,
            };
            let key = std::path::absolute(&key)?;
            let mut c = client()?;
            let offers: Vec<BoxOffer> = c.call(method::BOX_PRICES, ())?;
            let offer = offers
                .iter()
                .find(|o| o.server_type == server_type && o.location == location)
                .ok_or_else(|| {
                    format!("Hetzner has no {server_type} in {location}; see: mellifer box prices")
                })?;
            println!(
                "{} in {}: {} cores, {} GB RAM, {} GB disk. {}/month before VAT. Key: {}",
                offer.server_type,
                offer.location,
                offer.cores,
                offer.memory_gb,
                offer.disk_gb,
                eur(offer.hetzner_net_eur),
                key.display()
            );
            let q = format!(
                "Rent {} in {}? Hetzner bills your account {}/month with VAT.",
                offer.server_type,
                offer.location,
                eur(offer.price_eur)
            );
            if !confirm(&q, yes)? {
                println!("Not renting.");
                return Ok(());
            }
            let b: BoxView = c.call(
                method::BOX_RENT,
                BoxRentParams {
                    name: name.clone(),
                    server_type: offer.server_type.clone(),
                    location: offer.location.clone(),
                    pubkey_path: key,
                    confirm_price_eur: offer.price_eur,
                },
            )?;
            println!(
                "Renting {} (this takes a few minutes; Ctrl-C is safe, it carries on).",
                b.name
            );
            let mut last = b.provision.clone();
            loop {
                std::thread::sleep(Duration::from_secs(5));
                let boxes: Vec<BoxView> = c.call(method::BOX_LIST, ())?;
                let Some(b) = boxes.into_iter().find(|b| b.name == name) else {
                    return Err(format!("box {name} disappeared").into());
                };
                if b.provision != last {
                    last = b.provision.clone();
                    match b.provision.as_deref() {
                        Some("installing") => println!(
                            "Server is up at {}; installing git, claude and codex…",
                            b.destination
                        ),
                        Some("ready") => {
                            print_box(&b);
                            println!(
                                "\n{name} is ready. Sign in once on the box: ssh {}, then run \
                                 `claude` and `codex`. Then: mellifer box check {name}",
                                b.destination
                            );
                            break;
                        }
                        Some("failed") => {
                            print_box(&b);
                            return Err(format!(
                                "renting {name} failed. If a server was created it still costs \
                                 money: mellifer box release {name}"
                            )
                            .into());
                        }
                        _ => {}
                    }
                }
            }
        }
        Cmd::Box(BoxCmd::Release { name, yes }) => {
            let mut c = client()?;
            let boxes: Vec<BoxView> = c.call(method::BOX_LIST, ())?;
            let b = boxes
                .iter()
                .find(|b| b.name == name)
                .ok_or_else(|| format!("no box named {name:?}"))?;
            let Some(id) = b.hetzner_id else {
                return Err(format!(
                    "box {name} wasn't rented by Mellifer; remove it with: mellifer box rm {name}"
                )
                .into());
            };
            let q =
                format!("Release {name}? This deletes Hetzner server {id} and everything on it.");
            if !confirm(&q, yes)? {
                println!("Not releasing.");
                return Ok(());
            }
            let _: bool = c.call(
                method::BOX_RELEASE,
                BoxReleaseParams {
                    name: name.clone(),
                    confirm: true,
                },
            )?;
            println!("Released {name}; Hetzner server {id} is deleted.");
        }
        Cmd::Home(cmd) => home::run(cmd)?,
        Cmd::Update { check, back, yes } => update::run(check, back, yes)?,
        Cmd::Daemon(DaemonCmd::Start) => match home::connect() {
            Ok(_) => println!("melliferd is already running."),
            Err(_) => {
                start_daemon()?;
                println!("melliferd started.");
            }
        },
        Cmd::Daemon(DaemonCmd::Stop) => match home::connect() {
            Ok(mut c) => {
                let _: bool = c.call(method::SHUTDOWN, ())?;
                println!("melliferd is stopping (live runs get SIGINT and can be resumed).");
            }
            Err(_) => println!("melliferd isn't running."),
        },
        Cmd::Daemon(DaemonCmd::Status) => match home::connect() {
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
        if verb == "Resumed" && g.status == GoalStatus::Paused {
            println!(
                "Goal #{} {} stays paused: its budget is used up. Raise it with `mellifer budget`.",
                g.id, g.text
            );
            continue;
        }
        println!("{verb} goal #{} {} [{}].", g.id, g.text, g.status);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_and_modes() {
        assert_eq!(parse_ports("3000"), Ok((3000, 3000)));
        assert_eq!(parse_ports("3000:8080"), Ok((3000, 8080)));
        assert!(parse_ports("0").is_err());
        assert!(parse_ports("x:1").is_err());
        assert!(parse_ports("70000").is_err());
        assert_eq!(parse_run_mode("Overflow"), Ok(RunMode::Overflow));
        assert!(parse_run_mode("cloud").is_err());
        let cli = Cli::try_parse_from([
            "mellifer", "crew", "set", "web", "--boxes", "a,b", "--run", "overflow",
        ])
        .unwrap();
        match cli.cmd {
            Cmd::Crew(CrewCmd::Set {
                boxes, run_mode, ..
            }) => {
                assert_eq!(boxes, Some(vec!["a".to_string(), "b".to_string()]));
                assert_eq!(run_mode, Some(RunMode::Overflow));
            }
            _ => panic!("wrong command"),
        }
        assert!(Cli::try_parse_from(["mellifer", "box", "add", "hz1", "root@h"]).is_ok());
        assert!(Cli::try_parse_from(["mellifer", "box", "forward", "hz1", "3000:8080"]).is_ok());
    }

    #[test]
    fn rent_and_release_commands() {
        let cli = Cli::try_parse_from([
            "mellifer",
            "box",
            "rent",
            "pine",
            "--type",
            "cx33",
            "--location",
            "fsn1",
        ])
        .unwrap();
        match cli.cmd {
            Cmd::Box(BoxCmd::Rent {
                name,
                server_type,
                location,
                key,
                yes,
            }) => {
                assert_eq!((name.as_str(), server_type.as_str()), ("pine", "cx33"));
                assert_eq!(location, "fsn1");
                assert!(key.is_none());
                assert!(!yes);
            }
            _ => panic!("wrong command"),
        }
        assert!(
            Cli::try_parse_from(["mellifer", "box", "rent", "pine", "--location", "fsn1"]).is_err()
        );
        assert!(Cli::try_parse_from(["mellifer", "box", "release", "pine", "--yes"]).is_ok());
        assert!(Cli::try_parse_from(["mellifer", "box", "prices", "--json"]).is_ok());
        assert!(is_yes(" Y\n") && is_yes("yes") && !is_yes("") && !is_yes("n"));
        // Without a terminal, only --yes confirms.
        assert!(confirm("x?", true).unwrap());
    }

    #[test]
    fn default_key_prefers_ed25519() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(default_pubkey(d.path()), None);
        std::fs::create_dir(d.path().join(".ssh")).unwrap();
        std::fs::write(d.path().join(".ssh/id_rsa.pub"), "x").unwrap();
        assert_eq!(
            default_pubkey(d.path()),
            Some(d.path().join(".ssh/id_rsa.pub"))
        );
        std::fs::write(d.path().join(".ssh/id_ed25519.pub"), "x").unwrap();
        assert_eq!(
            default_pubkey(d.path()),
            Some(d.path().join(".ssh/id_ed25519.pub"))
        );
        // The private key is never picked.
        std::fs::write(d.path().join(".ssh/id_ecdsa"), "x").unwrap();
        assert_ne!(
            default_pubkey(d.path()),
            Some(d.path().join(".ssh/id_ecdsa"))
        );
    }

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
