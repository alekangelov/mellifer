//! A Mellifer home of our own, with a project and chats in it.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use mellifer_core::SessionKind;
use mellifer_store::Store;
use serde_json::json;

use crate::fake::markdown;

/// Items in the long chat, as the window counts them.
pub const HUGE: usize = 5000;
/// Items one turn makes: a message, two paragraphs, five tools, the end.
const PER_TURN: usize = 9;
pub const CHATS: usize = 10;

pub struct Home {
    pub dir: PathBuf,
    /// Ordinary chats, 5 turns each.
    pub chats: Vec<i64>,
    /// One with [`HUGE`] items.
    pub huge: i64,
    /// What the long chat holds, in bytes.
    pub huge_bytes: usize,
}

/// `chats`: how many ordinary ones. `huge`: with the long one as well.
pub fn make(dir: &Path, chats: usize, huge: bool) -> Result<Home> {
    let work = dir.join("work");
    std::fs::create_dir_all(work.join("src"))?;
    for i in 0..200 {
        std::fs::write(
            work.join(format!("src/file{i}.rs")),
            format!("pub fn f{i}() -> usize {{\n    {i}\n}}\n"),
        )?;
    }
    for args in [
        &["init", "-q"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=bench",
            "-c",
            "user.email=bench@localhost",
            "commit",
            "-qm",
            "first",
        ],
    ] {
        let ok = Command::new("git")
            .args(args)
            .current_dir(&work)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("git is needed")?
            .success();
        if !ok {
            bail!("git {args:?} failed in {}", work.display());
        }
    }
    let db = dir.join("mellifer.db");
    let store = Store::open(&db)?;
    let work = mellifer_sys::canonicalize(&work)?;
    let project = store.add_project("work", &work.to_string_lossy(), None)?;
    let mut ids = Vec::new();
    for i in 0..chats {
        let title = format!("Chat {}", i + 1);
        ids.push(
            store
                .add_session(project.id, SessionKind::Claude, &title)?
                .id,
        );
    }
    let long = match huge {
        true => {
            store
                .add_session(project.id, SessionKind::Claude, "The long one")?
                .id
        }
        false => 0,
    };
    drop(store);
    // All at once: one commit for each event would take minutes.
    let mut c = rusqlite::Connection::open(&db)?;
    let tx = c.transaction()?;
    for id in &ids {
        fill(&tx, *id, 5)?;
    }
    let huge_bytes = match huge {
        true => fill(&tx, long, HUGE.div_ceil(PER_TURN))?,
        false => 0,
    };
    tx.commit()?;
    Ok(Home {
        dir: dir.to_path_buf(),
        chats: ids,
        huge: long,
        huge_bytes,
    })
}

fn fill(c: &rusqlite::Connection, id: i64, turns: usize) -> Result<usize> {
    let mut st = c.prepare(
        "INSERT INTO session_events (session_id, seq, at, cost_usd, json) VALUES (?1,?2,?3,?4,?5)",
    )?;
    let (mut seq, mut bytes) = (0, 0);
    let from = mellifer_store::now() - turns as i64 * 60;
    let mut add = |at: i64, cost: f64, v: serde_json::Value| -> Result<()> {
        seq += 1;
        let s = v.to_string();
        bytes += s.len();
        st.execute(rusqlite::params![id, seq, at, cost, s])?;
        Ok(())
    };
    for t in 0..turns {
        let at = from + t as i64 * 60;
        let said = |text: String| {
            json!({"type": "assistant", "session_id": "s", "message": {"role": "assistant",
                "content": [{"type": "text", "text": text}]}})
        };
        add(
            at,
            0.,
            json!({"type": mellifer_protocol::USER_MESSAGE,
                "text": format!("Please look at case {t} and fix what is wrong with it.")}),
        )?;
        add(at, 0., said("I'll read the code first.".into()))?;
        for k in 0..5 {
            let tool = format!("t{t}-{k}");
            let (name, input) = match k {
                4 => (
                    "Edit",
                    json!({"file_path": format!("src/file{}.rs", t % 200),
                    "old_string": "let a = 1;\nlet b = 2;", "new_string": "let a = 2;\nlet b = 3;"}),
                ),
                _ => (
                    "Bash",
                    json!({"command": format!("cargo test case_{t}_{k} -- --nocapture")}),
                ),
            };
            add(
                at,
                0.,
                json!({"type": "assistant", "session_id": "s", "message": {"role": "assistant",
                    "content": [{"type": "tool_use", "id": tool, "name": name, "input": input}]}}),
            )?;
            add(
                at,
                0.,
                json!({"type": "user", "session_id": "s", "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": tool,
                     "content": "running 12 tests\ntest result: ok\n".repeat(20)}]}}),
            )?;
        }
        add(at, 0., said(markdown(t)))?;
        add(
            at,
            0.01,
            json!({"type": "result", "subtype": "success", "is_error": false, "result": "done",
                "session_id": "s", "total_cost_usd": 0.01 * (t + 1) as f64}),
        )?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_home_the_service_can_open() {
        let t = tempfile::tempdir().unwrap();
        let h = make(t.path(), 2, false).unwrap();
        let s = Store::open(&t.path().join("mellifer.db")).unwrap();
        assert_eq!(s.sessions().unwrap().len(), 2);
        // A message, two texts, five tools with results, the end: five times.
        assert_eq!(s.last_session_seq(h.chats[1]).unwrap(), 5 * 14);
    }
}
