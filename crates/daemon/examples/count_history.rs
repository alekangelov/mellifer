//! How much of the chats that Claude and Codex keep Mellifer would understand.
//! It opens the files to read, writes nothing and prints numbers only: no
//! names, no paths, no text.
//!
//!     cargo run --release -p mellifer-daemon --example count_history -- --mine
//!     cargo run --release -p mellifer-daemon --example count_history -- <folder>
//!
//! `--mine` reads the user's own files, so only the user should ask for it. A
//! folder has `claude/projects` and `codex/sessions` in it.

use std::path::Path;

use mellifer_daemon::history::files::{Places, count};

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(from), None) = (args.next(), args.next()) else {
        eprintln!("Say --mine, or name a folder with claude/projects and codex/sessions in it.");
        std::process::exit(2);
    };
    let nowhere = Path::new("nowhere");
    let at = match from.as_str() {
        "--mine" => Places::from_env(nowhere),
        folder => Places {
            claude: Path::new(folder).join("claude/projects"),
            codex: Path::new(folder).join("codex/sessions"),
            home: None,
            ours: nowhere.into(),
        },
    };
    let from = std::time::Instant::now();
    print!("{}", count(&at));
    println!("{:.1} s", from.elapsed().as_secs_f32());
}
