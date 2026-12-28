//! Runner spike: make a worktree in a repo and have `claude` work in it.
//!
//! ```sh
//! cargo run -p mellifer-runner-claude --example spike -- <repo> "<task>" [--record file.jsonl] [--allow Tool]...
//! cargo run -p mellifer-runner-claude --example spike -- <worktree> "<prompt>" --resume <session_id>
//! ```

use std::path::PathBuf;

use mellifer_runner_claude::{Block, Event, RunConfig, run_task};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let usage = "usage: spike <repo> <task> [--record FILE] [--allow TOOL]... [--resume ID]";
    let repo = PathBuf::from(args.next().ok_or(usage)?);
    let task = args.next().ok_or(usage)?;
    let (mut record, mut resume, mut allow) = (None, None, Vec::new());
    while let Some(a) = args.next() {
        match a.as_str() {
            "--record" => record = args.next().map(PathBuf::from),
            "--resume" => resume = args.next(),
            "--allow" => allow.extend(args.next()),
            _ => return Err(usage.into()),
        }
    }

    // Resuming runs in the given worktree; a new task gets a new one.
    let cwd = if resume.is_some() {
        repo.clone()
    } else {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        let branch = format!(
            "mellifer/spike-{stamp}-{}",
            mellifer_worktree::slugify(&task)
        );
        let wt = mellifer_worktree::create(&repo, &branch, None)?;
        eprintln!("worktree {} on {}", wt.path.display(), wt.branch);
        wt.path
    };

    let mut cfg = RunConfig::new(&cwd, task);
    cfg.resume = resume;
    cfg.allowed_tools = allow;
    cfg.record_to = record;

    let outcome = run_task(&cfg, |ev| match ev {
        Event::Init(i) => eprintln!(
            "[init] session {} model {:?} mode {:?}",
            i.session_id, i.model, i.permission_mode
        ),
        Event::Assistant(m) => {
            for b in m.blocks() {
                match b {
                    Block::Text(t) => eprintln!("[claude] {t}"),
                    Block::ToolUse { name, input } => eprintln!("[tool] {name} {input}"),
                    Block::ToolResult { .. } => {}
                }
            }
        }
        Event::User(_) => {}
        Event::Result(r) => eprintln!(
            "[result] error={} turns={} cost=${:.4} denials={}",
            r.is_error,
            r.num_turns,
            r.total_cost_usd,
            r.permission_denials.len()
        ),
        Event::Ask(_) | Event::Settled(_) => {}
        Event::Other(v) => eprintln!(
            "[other] {}",
            v.get("type").and_then(|t| t.as_str()).unwrap_or("?")
        ),
    })
    .await?;

    println!("session_id: {:?}", outcome.session_id);
    println!("exit: {:?} ok: {}", outcome.exit_code, outcome.succeeded());
    println!("cost_usd: {:.4}", outcome.cost_usd());
    if let Some(r) = &outcome.result {
        for d in &r.permission_denials {
            println!("denied: {} {}", d.tool_name, d.tool_input);
        }
    }
    if !outcome.stderr.is_empty() {
        println!("stderr: {}", outcome.stderr.trim());
    }
    println!("cwd: {}", cwd.display());
    Ok(())
}
