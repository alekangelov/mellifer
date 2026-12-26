//! This program in place of `claude`: writes a made-up answer the way
//! `claude -p --output-format stream-json` does. Also what the terminal prints.

use std::io::Write;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::json;

/// Set for the service, so that the agents it starts are this program.
pub const ENV: &str = "MELLIFER_BENCH_FAKE";
/// Words in an answer, and the time between two of them.
const WORDS: usize = 1500;
const EVERY: Duration = Duration::from_millis(10);

/// A piece of an answer with what answers have: prose, a list, code, a table.
pub fn markdown(n: usize) -> String {
    format!(
        "## Step {n}\n\nThe parser kept a **borrow** of the line it had just read, so the next \
         read moved it. I changed `read_line` to return an owned `String` and left the fast path \
         alone.\n\n- `src/parse.rs`: the reader owns its buffer\n- `src/main.rs`: no more \
         `clone()` in the loop\n- one test for lines over 64 KB\n\n```rust\nfn next(&mut self) \
         -> Option<Line> {{\n    let raw = self.inner.read_line()?;\n    // {n} lines so far\n    \
         Some(Line::parse(&raw, self.at))\n}}\n```\n\n| Case | Before | After |\n|---|---|---|\n\
         | short | 1.2 ms | 0.9 ms |\n| long | 14 ms | 3.1 ms |\n\n"
    )
}

/// `mellifer-bench` was started as an agent.
pub fn claude(args: &[String]) {
    if args.iter().any(|a| a == "--version") {
        println!("2.1.0 (mellifer-bench)");
        return;
    }
    if !args.iter().any(|a| a == "--output-format") {
        return;
    }
    let mut out = std::io::stdout().lock();
    let mut say = |v: serde_json::Value| writeln!(out, "{v}").and_then(|()| out.flush()).is_ok();
    say(json!({"type": "system", "subtype": "init", "session_id": "bench"}));
    let text: String = (1..40).map(markdown).collect();
    let mut told = String::new();
    for w in text.split_inclusive(' ').take(WORDS) {
        told.push_str(w);
        let go = say(
            json!({"type": "stream_event", "parent_tool_use_id": null, "event": {
            "type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": w}}}),
        );
        if !go {
            return;
        }
        std::thread::sleep(EVERY);
    }
    say(
        json!({"type": "assistant", "session_id": "bench", "message": {"id": "m1", "role": "assistant",
        "content": [{"type": "text", "text": told}]}}),
    );
    say(
        json!({"type": "result", "subtype": "success", "is_error": false, "result": "done",
        "session_id": "bench", "total_cost_usd": 0.0, "num_turns": 1, "duration_ms": 1,
        "permission_denials": []}),
    );
}

/// `mellifer-bench print <lines> <file>`: coloured lines like a build's. The
/// file gets when it began, how much it wrote, and how long that took.
pub fn print(lines: usize, file: &str) -> std::io::Result<()> {
    // Whoever watches begins to count frames now.
    println!("BENCH-GO\r");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let started = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let from = std::time::Instant::now();
    let mut out = std::io::BufWriter::with_capacity(32 << 10, std::io::stdout().lock());
    let mut bytes = 0;
    for i in 0..lines {
        let l = format!(
            "\x1b[32m   Compiling\x1b[0m crate-{i} v0.{}.{} \x1b[2m(/home/me/work/crate-{i})\x1b[0m\r\n",
            i % 40,
            i % 7
        );
        bytes += l.len();
        out.write_all(l.as_bytes())?;
    }
    out.flush()?;
    std::fs::write(
        file,
        format!("{started} {bytes} {}", from.elapsed().as_nanos()),
    )?;
    out.write_all(b"BENCH-DONE\r\n")?;
    out.flush()
}
