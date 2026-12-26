#![cfg(windows)]
//! What works differently on Windows: Ctrl-C instead of SIGINT, the socket
//! server on threads.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use mellifer_daemon::{Config, Daemon};
use mellifer_protocol::{Client, StatusInfo, method};
use serde_json::{Value, json};

fn config(home: PathBuf) -> Config {
    Config {
        socket: home.join("d.sock"),
        db: home.join("mellifer.db"),
        home,
        claude_bin: "claude-not-used".into(),
        codex_bin: "codex-not-used".into(),
        gh_bin: "gh-not-used".into(),
        ssh_bin: "ssh-not-used".into(),
        max_live: 6,
        tick: Duration::from_millis(50),
        keep_awake: false,
        ssh_mux: false,
        box_link: None,
        auto_ports: false,
    }
}

#[test]
fn interrupt_is_ctrl_c() {
    mellifer_sys::set_interrupt_helper(env!("CARGO_BIN_EXE_melliferd").into());
    mellifer_sys::allow_ctrl_c();
    // ping -t runs until Ctrl-C, and then still prints its statistics: the
    // same shape as an agent that reports its result when interrupted.
    let mut cmd = Command::new("ping");
    cmd.args(["-t", "127.0.0.1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    let mut child = mellifer_sys::isolate(&mut cmd).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(child.try_wait().unwrap().is_none(), "ended by itself");

    mellifer_sys::interrupt(child.id()).unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > until {
            let _ = child.kill();
            panic!("still running after the interrupt");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut out = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    assert!(
        out.contains("100%") || out.contains("0%"),
        "no statistics: {out}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn socket_serves_clients_and_takes_local_goals() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success()
    );
    let commit = "-c user.name=t -c user.email=t@example.com commit -q --allow-empty -m init";
    let done = Command::new("git")
        .args(commit.split(' '))
        .current_dir(&repo)
        .status();
    assert!(done.unwrap().success());
    let cfg = config(tmp.path().join("home"));
    let socket = cfg.socket.clone();
    let d = Daemon::new(cfg.clone()).unwrap_or_else(|_| {
        std::fs::create_dir_all(&cfg.home).unwrap();
        Daemon::new(cfg.clone()).unwrap()
    });
    let srv = tokio::spawn(d.clone().serve(Duration::from_secs(2)));

    tokio::task::spawn_blocking(move || {
        let until = Instant::now() + Duration::from_secs(5);
        let mut a = loop {
            match Client::connect(&socket) {
                Ok(c) => break c,
                Err(e) if Instant::now() > until => panic!("{e}"),
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        // Two connections at once.
        let mut b = Client::connect(&socket).unwrap();
        let st: StatusInfo = a.call(method::STATUS, ()).unwrap();
        assert!(!st.status.hostname.is_empty());
        let _: Value = b
            .call(method::CREW_ADD, json!({"name": "web", "repo": repo}))
            .unwrap();
        // No box: the goal is taken and runs on this PC.
        let g: Value = a
            .call(method::GOAL_CREATE, json!({"crew": "web", "text": "x"}))
            .unwrap();
        assert_eq!(g["text"], "x");

        // A second daemon on the same socket is refused.
        let e = mellifer_daemon::server::bind(&socket).unwrap_err();
        assert!(e.to_string().contains("already running"), "{e}");
    })
    .await
    .unwrap();

    d.request_shutdown();
    srv.await.unwrap().unwrap();
    assert!(
        std::fs::symlink_metadata(&cfg.socket).is_err(),
        "socket left behind"
    );
}
