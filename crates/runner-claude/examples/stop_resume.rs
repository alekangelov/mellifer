//! Step 2 check: start a run, stop it with SIGINT after its first tool call,
//! resume the same session, then resume once more in `dontAsk` mode so a
//! Bash call is denied. Prints cost and denials for each leg.
//!
//! ```sh
//! cargo run -p mellifer-runner-claude --example stop_resume -- <repo> [--record-dir DIR] [--model haiku]
//! ```

use std::path::PathBuf;

use mellifer_runner_claude::{Block, Event, Outcome, Run, RunConfig};

fn log(leg: &str, o: &Outcome) {
    let r = o.result.as_ref();
    println!(
        "[{leg}] session={:?} exit={:?} is_error={:?} terminal={:?} cost=${:.4} denials={:?}",
        o.session_id,
        o.exit_code,
        r.map(|r| r.is_error),
        r.and_then(|r| r.terminal_reason.clone()),
        o.cost_usd(),
        r.map(|r| r
            .permission_denials
            .iter()
            .map(|d| format!("{} {}", d.tool_name, d.tool_input))
            .collect::<Vec<_>>())
    );
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let usage = "usage: stop_resume <repo> [--record-dir DIR] [--model M]";
    let repo = PathBuf::from(args.next().ok_or(usage)?);
    let (mut rec, mut model) = (None::<PathBuf>, None);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--record-dir" => rec = args.next().map(PathBuf::from),
            "--model" => model = args.next(),
            _ => return Err(usage.into()),
        }
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let wt = mellifer_worktree::create(&repo, &format!("mellifer/stop-{stamp}"), None)?;
    println!("worktree {}", wt.path.display());

    // Leg 1: a task long enough to interrupt.
    let mut cfg = RunConfig::new(
        &wt.path,
        "Read calc.py, then add ten new unittest cases to test_calc.py covering edge cases, \
         one at a time, running python3 -m unittest after each.",
    );
    cfg.model = model.clone();
    cfg.allowed_tools = vec![
        "Read".into(),
        "Edit".into(),
        "Bash(python3 -m unittest:*)".into(),
    ];
    cfg.record_to = rec.as_ref().map(|d| d.join("interrupted.raw.jsonl"));
    let mut run = Run::spawn(&cfg)?;
    let stopper = run.stopper();
    let mut stopped = false;
    while let Some(ev) = run.next_event().await? {
        if let Event::Assistant(m) = &ev
            && !stopped
            && m.blocks().any(|b| matches!(b, Block::ToolUse { .. }))
        {
            println!(
                "[leg1] first tool call seen; sending SIGINT to {}",
                run.pid()
            );
            stopper.stop()?;
            stopped = true;
        }
    }
    let first = run.wait().await?;
    log("leg1-stopped", &first);
    let session = first.session_id.clone().ok_or("no session id")?;

    // Leg 2: resume the same session.
    let mut cfg2 = RunConfig::new(
        &wt.path,
        "You were interrupted. In one sentence, say what you were doing. Do not use tools.",
    );
    cfg2.resume = Some(session.clone());
    cfg2.model = model.clone();
    cfg2.record_to = rec.as_ref().map(|d| d.join("resumed.raw.jsonl"));
    let second = Run::spawn(&cfg2)?.wait().await?;
    log("leg2-resumed", &second);
    if let Some(r) = &second.result {
        println!("[leg2] says: {}", r.result.as_deref().unwrap_or(""));
    }

    // Leg 3: dontAsk with only Read allowed: the Bash call must be denied.
    let mut cfg3 = RunConfig::new(
        &wt.path,
        "Run `python3 -m unittest` with the Bash tool and report the result.",
    );
    cfg3.resume = Some(session.clone());
    cfg3.model = model;
    cfg3.permission_mode = "dontAsk".into();
    cfg3.allowed_tools = vec!["Read".into()];
    cfg3.record_to = rec.as_ref().map(|d| d.join("denied.raw.jsonl"));
    let third = Run::spawn(&cfg3)?.wait().await?;
    log("leg3-denied", &third);

    let same = [&second, &third]
        .iter()
        .all(|o| o.session_id.as_deref() == Some(session.as_str()));
    println!("same session across legs: {same}");
    println!(
        "total cost: ${:.4}",
        first.cost_usd() + second.cost_usd() + third.cost_usd()
    );
    Ok(())
}
