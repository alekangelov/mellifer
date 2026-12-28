//! Search, branches, asking both, standing instructions and schedules, with a
//! fake `claude`. No network and no real agents.

use std::path::{Path, PathBuf};
use std::time::Duration;

use mellifer_core::library::{ProjectSettings, Schedule, When};
use mellifer_core::session::{ChatMode, ChatOptions};
use mellifer_core::{Session, SessionKind, SessionState};
use mellifer_daemon::{Config, Daemon, chats, library, schedules};
use mellifer_protocol::ChatMessage;
use mellifer_protocol::library::BothParams;

#[cfg(windows)]
mod fake;

/// Says "the answer is teapot" for $0.25 and logs its arguments. With FAIL in
/// the message it fails.
fn fake_claude(dir: &Path) -> PathBuf {
    let init = r#"{"type":"system","subtype":"init","session_id":"s1"}"#;
    let says = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"the answer is teapot"}]}}"#;
    let result = |err: bool| {
        format!(
            r#"{{"type":"result","subtype":"success","is_error":{err},"result":"over","session_id":"s1","total_cost_usd":0.25,"num_turns":1,"duration_ms":1,"permission_denials":[]}}"#
        )
    };
    let (ok, bad) = (result(false), result(true));
    #[cfg(windows)]
    {
        let rules = [
            ("", format!("say {init}")),
            ("FAIL", format!("end {bad}")),
            ("", format!("say {says}")),
            ("", format!("say {ok}")),
        ];
        fake::claude(dir, &rules)
    }
    #[cfg(unix)]
    {
        let p = dir.join("claude");
        let text = format!(
            "#!/bin/sh\nl=; case \"$*\" in *--input-format*) while read -r l; do case \"$l\" in *'\"type\":\"user\"'*) break;; esac; done;; esac; set -- \"$* $l\"\necho \"$*\" >> \"$(dirname \"$0\")/args.log\"\necho '{init}'\n\
             case \"$*\" in *FAIL*) echo '{bad}'; exit 1;; esac\necho '{says}'\necho '{ok}'\n"
        );
        std::fs::write(&p, text).unwrap();
        runnable(&p);
        p
    }
}

struct Env {
    d: Daemon,
    tmp: tempfile::TempDir,
    project: i64,
}

async fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let folder = tmp.path().join("web");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    let d = Daemon::new(Config {
        socket: home.join("d.sock"),
        db: home.join("mellifer.db"),
        home,
        claude_bin: fake_claude(tmp.path()),
        codex_bin: "codex-not-installed".into(),
        gh_bin: "gh-not-used".into(),
        ssh_bin: "ssh-not-used".into(),
        max_live: 6,
        tick: Duration::from_millis(50),
        keep_awake: false,
        ssh_mux: false,
        box_link: None,
        auto_ports: false,
    })
    .unwrap();
    // The fake one ends after one answer: it must not pass for a ready one.
    d.keep_ready(0, Duration::ZERO);
    let project = chats::add_project(&d, &folder.to_string_lossy(), None)
        .await
        .unwrap()
        .id;
    Env { d, tmp, project }
}

impl Env {
    async fn settled(&self, id: i64) -> Session {
        for _ in 0..400 {
            let s = self.d.db(|s| s.session(id)).unwrap();
            if s.state != SessionState::Working {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("still working");
    }

    fn chat(&self, text: &str) -> Session {
        let (kind, o) = (SessionKind::Claude, ChatOptions::default());
        chats::create(&self.d, self.project, kind, o, text.into()).unwrap()
    }

    fn calls(&self) -> Vec<String> {
        let log = std::fs::read_to_string(self.tmp.path().join("args.log")).unwrap();
        log.lines().map(str::to_string).collect()
    }

    fn schedule(&self, prompt: &str, when: When) -> Schedule {
        serde_json::from_value(serde_json::json!({
            "project_id": self.project, "name": "nightly", "prompt": prompt,
            "kind": "claude", "when": when,
        }))
        .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chats_are_found_branched_and_exported() {
    let e = env().await;
    let s = e.chat("where is the kettle");
    e.settled(s.id).await;
    chats::send(&e.d, s.id, "and the cups", false).unwrap();
    e.settled(s.id).await;

    let found = library::search(&e.d, "teap").unwrap();
    assert_eq!((found.chats.len(), found.reading), (1, false));
    assert_eq!(found.chats[0].hits.len(), 2);
    let first = found.chats[0].hits.last().unwrap();
    assert_eq!(
        &first.text[first.marks[0].0..first.marks[0].1],
        "teapot",
        "{first:?}"
    );

    // From the first answer on, without what came after it.
    let b = library::branch(&e.d, s.id, first.seq).unwrap();
    assert_eq!((b.agent_session.clone(), b.cost_usd), (None, 0.0));
    assert!(
        e.d.db(|s| s.unread())
            .unwrap()
            .iter()
            .all(|u| u.session_id != b.id)
    );
    // Long enough to go on stdin: a .cmd takes no line breaks as arguments.
    let mug = format!("instead a mug {}", "x".repeat(30_000));
    chats::send(&e.d, b.id, mug.as_str(), false).unwrap();
    let s2 = e.settled(b.id).await;
    assert_eq!((s2.cost_usd, s2.error), (0.25, None));
    let before = e.d.db(|st| st.session_events(s.id, 0, 99)).unwrap().len();
    let text = library::export(&e.d, b.id).unwrap();
    assert_eq!(text.name, "where-is-the-kettle-2.md");
    assert!(
        text.text.contains("## You\n\nwhere is the kettle"),
        "{text:?}"
    );
    assert!(text.text.contains("instead a mug") && !text.text.contains("cups"));
    let old = e.d.db(|st| st.session_events(s.id, 0, 99)).unwrap();
    assert_eq!(old.len(), before, "the old chat is as it was");
    assert!(library::export(&e.d, s.id).unwrap().text.contains("cups"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_chats_get_the_projects_instructions() {
    let e = env().await;
    let before = e.chat("one");
    e.settled(before.id).await;
    let set = ProjectSettings {
        instructions: "  Use tabs  ".into(),
        ..Default::default()
    };
    library::save_settings(&e.d, e.project, set).unwrap();
    // Not a chat that was there already.
    chats::send(&e.d, before.id, "two", false).unwrap();
    e.settled(before.id).await;
    let s = e.chat("three");
    e.settled(s.id).await;
    chats::send(&e.d, s.id, "four", false).unwrap();
    e.settled(s.id).await;
    let told: Vec<bool> = e.calls().iter().map(|c| c.contains("Use tabs")).collect();
    assert_eq!(told, [false, false, true, true]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_are_asked_and_one_is_kept() {
    let e = env().await;
    let ask = |attachments: Vec<String>| BothParams {
        project_id: e.project,
        message: ChatMessage {
            text: "which way".into(),
            attachments,
        },
        claude: ChatOptions::default(),
        codex: ChatOptions::default(),
    };
    assert!(library::both(&e.d, ask(vec!["/no/such.png".into()])).is_err());
    assert!(e.d.db(|s| s.sessions()).unwrap().is_empty());

    let two = library::both(&e.d, ask(Vec::new())).unwrap();
    let (a, b) = (two[0].id, two[1].id);
    assert_eq!(e.d.db(|s| s.pairs()).unwrap(), [(a, b), (b, a)]);
    assert_eq!(e.settled(a).await.options.mode, ChatMode::Plan);
    assert_eq!(e.settled(b).await.state, SessionState::Failed);
    assert_eq!(library::keep(&e.d, a).unwrap().options.mode, ChatMode::Edit);
    chats::remove(&e.d, b).unwrap();
    assert!(e.d.db(|s| s.pairs()).unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_schedule_sends_once_after_missed_times() {
    let e = env().await;
    let now = mellifer_store::now();
    let s = e.schedule("good morning", When::Every { minutes: 60 });
    let s = schedules::save(&e.d, s, now).unwrap();
    assert_eq!(s.next_at, Some(now + 3600));
    schedules::run_due(&e.d, now).unwrap();
    assert!(e.d.db(|s| s.sessions()).unwrap().is_empty());

    // Off for five hours: one chat, not five, and it says so.
    let later = now + 5 * 3600;
    schedules::run_due(&e.d, later).unwrap();
    let ran = e.d.db(|st| st.schedule(s.id)).unwrap();
    assert!(ran.running && ran.note.unwrap().starts_with("Sent late"));
    assert_eq!(ran.next_at, Some(later + 3600));
    let chat = e.settled(ran.last_session.unwrap()).await;
    assert_eq!(chat.title, "nightly");
    schedules::run_due(&e.d, later).unwrap();
    let ran = e.d.db(|st| st.schedule(s.id)).unwrap();
    assert_eq!((ran.running, ran.spent_usd, ran.failures), (false, 0.25, 0));
    assert_eq!(e.d.db(|s| s.sessions()).unwrap().len(), 1);

    // Paused, it sends nothing.
    schedules::pause(&e.d, s.id, true, later).unwrap();
    schedules::run_due(&e.d, later + 99_999).unwrap();
    assert_eq!(e.d.db(|s| s.sessions()).unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_schedule_is_changed_by_one_at_a_time() {
    let e = env().await;
    let at = mellifer_store::now();
    for round in 0..12 {
        let when = When::Every { minutes: 60 };
        let s = schedules::save(&e.d, e.schedule("hi", when), at).unwrap();
        let (now, before) = (at + 3600, e.d.db(|s| s.sessions()).unwrap().len());
        let gate = std::sync::Barrier::new(4);
        let rt = tokio::runtime::Handle::current();
        std::thread::scope(|t| {
            for who in 0..4 {
                let (d, gate, rt, id) = (&e.d, &gate, &rt, s.id);
                t.spawn(move || {
                    let _rt = rt.enter();
                    gate.wait();
                    match who {
                        0 | 1 => schedules::run_due(d, now).unwrap(),
                        // Refused when the clock was first.
                        2 => drop(schedules::run_now(d, id, now)),
                        _ => {
                            std::thread::sleep(Duration::from_millis(round));
                            schedules::pause(d, id, true, now).unwrap();
                        }
                    }
                });
            }
        });
        let sent = e.d.db(|s| s.sessions()).unwrap().len() - before;
        assert_eq!(sent, 1, "sent {sent} times");
        let s = e.d.db(|st| st.schedule(s.id)).unwrap();
        assert_eq!((s.paused, s.next_at), (true, None), "the pause was undone");
        e.settled(s.last_session.unwrap()).await;
        schedules::remove(&e.d, s.id).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_limit_is_for_all_answers_of_the_chat() {
    let e = env().await;
    let now = mellifer_store::now();
    let s = Schedule {
        cap_usd: Some(0.4),
        ..e.schedule("work", When::Every { minutes: 60 })
    };
    let s = schedules::save(&e.d, s, now).unwrap();
    let ran = schedules::run_now(&e.d, s.id, now).unwrap();
    let chat = ran.last_session.unwrap();
    // The user adds something while it runs.
    chats::send(&e.d, chat, "and this", false).unwrap();
    e.settled(chat).await;
    let calls = e.calls();
    assert!(calls[0].contains("--max-budget-usd=0.40"), "{calls:?}");
    assert!(calls[1].contains("--max-budget-usd=0.15"), "{calls:?}");
    // Nothing left: the agent isn't started.
    e.d.db(|st| st.append_session_event(chat, "{}", 0.15))
        .unwrap();
    chats::send(&e.d, chat, "more", false).unwrap();
    let over = e.settled(chat).await;
    assert!(over.error.unwrap().contains("limit of $0.40"));
    assert_eq!(e.calls().len(), 2);
    schedules::run_due(&e.d, now).unwrap();
    let s = e.d.db(|st| st.schedule(s.id)).unwrap();
    assert!(s.paused && s.note.unwrap().starts_with("Off: it spent"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_schedule_turns_itself_off() {
    let e = env().await;
    let mut now = mellifer_store::now();
    let every = When::Every { minutes: 15 };
    let bad = schedules::save(&e.d, e.schedule("FAIL", every.clone()), now).unwrap();
    let dear = Schedule {
        cap_usd: Some(0.4),
        ..e.schedule("work", every)
    };
    let codex = Schedule {
        kind: SessionKind::Codex,
        ..dear.clone()
    };
    assert!(schedules::save(&e.d, codex, now).is_err(), "it has no cost");
    let dear = schedules::save(&e.d, dear, now).unwrap();
    for _ in 0..5 {
        now += 15 * 60;
        schedules::run_due(&e.d, now).unwrap();
        for s in e.d.db(|s| s.sessions()).unwrap() {
            e.settled(s.id).await;
        }
        schedules::run_due(&e.d, now).unwrap();
    }
    let get = |id| e.d.db(|s| s.schedule(id)).unwrap();
    let b = get(bad.id);
    assert_eq!((b.paused, b.failures, b.next_at), (true, 3, None));
    assert!(b.note.unwrap().contains("3 failures"));
    let c = get(dear.id);
    assert_eq!((c.paused, c.spent_usd), (true, 0.5));
    assert!(c.note.unwrap().starts_with("Off: it spent"));
    // The second time only had what was left.
    let calls = e.calls();
    assert!(
        calls.iter().any(|c| c.contains("--max-budget-usd=0.40")),
        "{calls:#?}"
    );
    assert!(
        calls.iter().any(|c| c.contains("--max-budget-usd=0.15")),
        "{calls:#?}"
    );

    let again = schedules::pause(&e.d, bad.id, false, now).unwrap();
    assert_eq!((again.failures, again.next_at), (0, Some(now + 900)));
    let once = e.schedule("x", When::Once { at: now - 1 });
    assert!(schedules::save(&e.d, once, now).is_err());
}

/// Make the script `p` a program. `cp` writes the file that is started: were
/// it ours, a test that starts something meanwhile would hold it open too,
/// and Linux refuses to start it ("text file busy").
#[cfg(unix)]
fn runnable(p: &std::path::Path) {
    let sh = "cp \"$0\" \"$0.new\" && chmod 755 \"$0.new\" && mv \"$0.new\" \"$0\"";
    let mut c = std::process::Command::new("sh");
    assert!(c.args(["-c", sh]).arg(p).status().unwrap().success());
}
