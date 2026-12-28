//! Reviewing what an agent changed, over the same calls the app makes. Real
//! repositories in temporary folders, a fake `claude`; runs on every OS.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use mellifer_core::ends::{ChatEnd, How};
use mellifer_core::session::ChatOptions;
use mellifer_core::{SessionKind, SessionState};
use mellifer_daemon::{Config, Daemon, api, chats};
use mellifer_protocol::review::{Found, LineKind, Review, ReviewComment, method};
use mellifer_store::NewCrew;
use serde_json::{Value, json};

/// Logs its arguments, writes a file it is told to with `WRITE`, and waits for the next message, as
/// the real one does: one that ends by itself can take the next message with it. A compiled program,
/// because Windows can't pass a message of several lines to a `.cmd`.
const FAKE: &str = r##"use std::io::Write;
fn answer(args: &[String]) {
    let log = std::env::current_exe().unwrap().with_file_name("args.log");
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(log).unwrap();
    writeln!(f, "call {}", args.join(" ")).unwrap();
    for a in args {
        if let Some(name) = a.trim().strip_prefix("WRITE ") {
            std::fs::write(name, "by the agent\n").unwrap();
        }
        // As the real one does it: its model speaks first, soon or after a while.
        for (word, ms) in [("SOON ", 0), ("LATER ", 1500)] {
            let Some(name) = a.trim().strip_prefix(word) else { continue };
            std::thread::sleep(std::time::Duration::from_millis(ms));
            println!("{}", r#"{"type":"stream_event","event":{"type":"message_start"}}"#);
            std::thread::sleep(std::time::Duration::from_millis(10));
            std::fs::write(name, "by the agent\n").unwrap();
        }
    }
    println!("{}", r#"{"type":"system","subtype":"init","session_id":"s1"}"#);
    println!("{}", r#"{"type":"result","subtype":"success","is_error":false,"result":"ok","session_id":"s1","total_cost_usd":0.1}"#);
}
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.iter().any(|a| a.starts_with("--input-format")) {
        return answer(&args);
    }
    // Each message comes as a line, and the input stays open.
    for l in std::io::stdin().lines().map_while(Result::ok) {
        let Some((_, t)) = l.split_once(r#""text":""#) else { continue };
        let t = t.split(r#"","type""#).next().unwrap().split(r#""}"#).next().unwrap();
        let mut args = args.clone();
        args.push(t.replace("\\n", "\n"));
        answer(&args);
    }
}
"##;

fn git(dir: &Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    let auto = ["-c", "core.autocrlf=false"];
    let mut c = Command::new("git");
    c.args(who).args(auto).args(args).current_dir(dir);
    let out = c.output().unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().into()
}

struct Env {
    d: Daemon,
    tmp: tempfile::TempDir,
    repo: PathBuf,
    chat: i64,
}

impl Env {
    /// A chat in a repository with `files` committed.
    fn new(files: &[(&str, &str)]) -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let (home, repo) = (tmp.path().join("home"), tmp.path().join("repo"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "core.autocrlf", "false"]);
        let src = tmp.path().join("fake.rs");
        std::fs::write(&src, FAKE).unwrap();
        let exe = tmp
            .path()
            .join(format!("claude{}", std::env::consts::EXE_SUFFIX));
        let built = Command::new("rustc").arg(&src).arg("-o").arg(&exe).status();
        assert!(built.unwrap().success());
        let d = Daemon::new(Config {
            socket: home.join("d.sock"),
            db: home.join("mellifer.db"),
            home,
            claude_bin: exe,
            codex_bin: "codex-not-used".into(),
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
        let path = repo.to_string_lossy().into_owned();
        let chat = d.db(|s| {
            let p = s.add_project("web", &path, None)?;
            s.add_session(p.id, SessionKind::Claude, "a chat")
        });
        let e = Env {
            d,
            tmp,
            repo,
            chat: chat.unwrap().id,
        };
        for (name, text) in files {
            e.write(name, text);
        }
        git(&e.repo, &["add", "-A"]);
        git(&e.repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
        e
    }

    fn write(&self, name: &str, text: &str) {
        let p = self.repo.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    async fn ask(&self, m: &str, mut p: Value) -> Result<Value, String> {
        // `goal` in `p` means that goal instead of the chat.
        let of = match p.as_object_mut().unwrap().remove("goal") {
            Some(id) => json!({"of": "goal", "id": id}),
            None => json!({"of": "session", "id": self.chat}),
        };
        match m {
            method::LOOK => p
                .as_object_mut()
                .unwrap()
                .extend(of.as_object().unwrap().clone()),
            _ => p["review"] = of,
        }
        api::handle_async(&self.d, m, p)
            .await
            .map_err(|e| e.message)
    }

    async fn look(&self, p: Value) -> Review {
        let r = self.ask(method::LOOK, p).await.unwrap();
        serde_json::from_value(r).unwrap()
    }

    async fn comment(&self, comment: Value) -> ReviewComment {
        let r = self.ask(method::COMMENT, json!({"comment": comment}));
        serde_json::from_value(r.await.unwrap()).unwrap()
    }

    async fn settled(&self, chat: i64) {
        for _ in 0..800 {
            let s = self.d.db(|s| s.session(chat)).unwrap();
            if s.state != SessionState::Working {
                assert_eq!(s.state, SessionState::Idle, "{:?}", s.error);
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("still working");
    }

    fn event(&self, e: Value) {
        let id = self.chat;
        let e = e.to_string();
        self.d.db(|s| s.append_session_event(id, &e, 0.0)).unwrap();
    }

    fn tool(&self, id: &str, name: &str, input: Value, bad: bool, said: &str) {
        self.event(json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": id, "name": name, "input": input}]}}));
        self.event(json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "is_error": bad, "content": said}]}}));
    }

    fn says(&self, text: &str) {
        self.event(json!({"type": "assistant", "message": {"content": [
            {"type": "text", "text": text}]}}));
    }
}

const TEN: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_shows_the_changes_and_waits_for_the_next() {
    let e = Env::new(&[("a.txt", TEN), ("b.txt", "b\n")]);
    let r = e.look(json!({})).await;
    assert_eq!((r.files.len(), &r.note, r.shared), (0, &None, false));

    e.write("a.txt", &TEN.replace("two", "TWO"));
    e.write("new.rs", "fn main() {\n    todo!()\n}\n");
    let r = e.look(json!({})).await;
    let names: Vec<_> = r.files.iter().map(|f| &f.path[..]).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    let a = r.files.iter().find(|f| f.path == "a.txt").unwrap();
    assert_eq!((a.added, a.removed, a.left_out), (1, 1, 0));
    let new = a.hunks[0].lines.iter().find(|l| l.kind == LineKind::Added);
    assert_eq!(new.map(|l| (&l.text[..], l.new)), Some(("TWO", Some(2))));

    // The same version is not sent again, and nothing is lost by asking late.
    let again = e.look(json!({"seen": r.version})).await;
    assert!(again.same && again.files.is_empty() && again.version == r.version);

    e.write("b.txt", "quick\n");
    let r = e.look(json!({"seen": r.version})).await;
    assert_eq!((r.same, r.files.len()), (false, 3));

    // A change ends the wait.
    let wait = e.look(json!({"seen": r.version, "wait": 20}));
    let change = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        e.write("b.txt", "later\n");
    };
    let began = Instant::now();
    let (r, ()) = tokio::join!(wait, change);
    assert_eq!((r.same, r.files.len()), (false, 3));
    assert!(began.elapsed() < Duration::from_secs(15));

    // So does a mark, and it stays on the hunk while others change.
    let hunk = r.files.iter().find(|f| f.path == "a.txt").unwrap().hunks[0]
        .id
        .clone();
    let wait = e.look(json!({"seen": r.version, "wait": 20}));
    let mark = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let p = json!({"hunks": [hunk], "seen": true});
        e.ask(method::SEEN, p).await.unwrap();
    };
    let (r, _) = tokio::join!(wait, mark);
    let seen = |r: &Review| {
        let hunks = r.files.iter().flat_map(|f| &f.hunks);
        hunks
            .filter(|h| h.seen)
            .map(|h| h.id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(seen(&r), std::slice::from_ref(&hunk));
    e.write("b.txt", "later still\n");
    assert_eq!(seen(&e.look(json!({})).await), [hunk]);
    // Another change there is a new one.
    e.write("a.txt", &TEN.replace("two", "2"));
    assert_eq!(seen(&e.look(json!({})).await), [""; 0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_without_git_says_so() {
    let e = Env::new(&[]);
    let plain = e.tmp.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    let path = plain.to_string_lossy().into_owned();
    let chat = e.d.db(|s| {
        let p = s.add_project("plain", &path, None)?;
        s.add_session(p.id, SessionKind::Claude, "x")
    });
    let p = json!({"of": "session", "id": chat.unwrap().id});
    let r = api::handle_async(&e.d, method::LOOK, p).await;
    let r: Review = serde_json::from_value(r.map_err(|e| e.message).unwrap()).unwrap();
    assert!(r.files.is_empty() && r.note.is_some(), "{r:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn comments_follow_their_line_and_go_to_the_agent() {
    let e = Env::new(&[("a.txt", TEN)]);
    e.write("a.txt", &TEN.replace("two\nthree", "TWO\nTHREE"));
    let quote = "TWO\nTHREE";
    let c = json!({"id": 0, "path": "a.txt", "line": 2, "quote": quote, "text": "why so loud?"});
    let c = e.comment(c).await;
    assert!(c.id > 0 && !c.sent);
    let old = json!({"id": 0, "path": "a.txt", "line": 2, "removed": true, "quote": "two",
                     "text": "this was needed"});
    let old = e.comment(old).await;
    // On a line that didn't change, far from any that did.
    let far = json!({"id": 0, "path": "a.txt", "line": 10, "quote": "ten", "text": "and this?"});
    let far = e.comment(far).await;
    let at = |r: &Review, id: i64| r.comments.iter().find(|c| c.id == id).unwrap().line;
    let r = e.look(json!({})).await;
    assert_eq!(
        (at(&r, c.id), at(&r, old.id), at(&r, far.id)),
        (Some(2), Some(2), Some(10))
    );

    let more = TEN.replace("one\ntwo\nthree", "zero\nzero\none\nTWO\nTHREE");
    e.write("a.txt", &more);
    let r = e.look(json!({})).await;
    assert_eq!(
        (at(&r, c.id), at(&r, old.id), at(&r, far.id)),
        (Some(4), Some(2), Some(12))
    );

    e.write("a.txt", &more.replace("THREE", "3").replace("ten", "10"));
    let r = e.look(json!({})).await;
    assert_eq!(
        (at(&r, c.id), at(&r, old.id), at(&r, far.id)),
        (None, Some(2), None)
    );
    // Undone, it is there again.
    e.write("a.txt", &more);
    assert_eq!(at(&e.look(json!({})).await, c.id), Some(4));

    // Changed, removed, and sent as one message.
    let p = json!({"id": far.id, "path": "a.txt", "line": 12, "quote": "ten", "text": "gone?"});
    assert_eq!(e.comment(p.clone()).await.text, "gone?");
    e.ask(method::COMMENT, json!({"comment": p, "remove": true}))
        .await
        .unwrap();
    e.ask(method::SEND, json!({})).await.unwrap();
    e.settled(e.chat).await;
    let log = std::fs::read_to_string(e.tmp.path().join("args.log")).unwrap();
    assert_eq!(log.matches("call ").count(), 1);
    for has in [
        "`a.txt`, lines 4-5:\n```\nTWO\nTHREE\n```\nwhy so loud?",
        "this was needed",
    ] {
        assert!(log.contains(has), "{log}");
    }
    assert!(!log.contains("gone?"), "{log}");
    let r = e.look(json!({})).await;
    assert!(r.comments.len() == 2 && r.comments.iter().all(|c| c.sent));
    // Nothing is sent twice by itself.
    assert!(e.ask(method::SEND, json!({})).await.is_err());
    let empty = json!({"comment": {"id": 0, "path": "a.txt", "quote": "", "text": " "}});
    assert!(e.ask(method::COMMENT, empty).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_says_which_step_wrote_it_and_what_the_answer_leaves_out() {
    let e = Env::new(&[("a.txt", TEN)]);
    let path = e.repo.join("a.txt").to_string_lossy().into_owned();
    e.event(json!({"type": "mellifer_user", "text": "make it loud"}));
    e.tool(
        "1",
        "Bash",
        json!({"command": "cargo test"}),
        true,
        "Exit code 101\nFAILED",
    );
    e.says("Now two.");
    let input = json!({"file_path": path, "old_string": "two", "new_string": "let two = shout();"});
    e.tool("2", "Edit", input, false, "ok");
    e.write("a.txt", &TEN.replace("two", "let two = shout();"));
    e.says("Done. All tests pass.");
    let r = e.look(json!({})).await;
    let why = r.files[0].hunks[0].why.as_ref().expect("the edit is known");
    assert_eq!(why.asked, "make it loud");
    assert_eq!(why.run, None);
    let events = e.d.db(|s| s.session_events(e.chat, 0, 100)).unwrap();
    let edit = events.iter().find(|x| x.seq == why.event).unwrap();
    assert!(edit.json.contains("new_string"), "{}", edit.json);
    assert_eq!(r.claims.len(), 1, "{:?}", r.claims);
    assert_ne!(r.claims[0].found, Found::Shown);
    let same = e.look(json!({"seen": r.version})).await;
    assert!(same.same, "the same is the same");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_chat_in_the_folder_is_named() {
    let e = Env::new(&[("a.txt", TEN)]);
    e.write("a.txt", "x\n");
    assert!(!e.look(json!({})).await.shared);
    e.d.db(|s| {
        let p = s.session(e.chat)?.project_id;
        let other = s.add_session(p, SessionKind::Claude, "b")?.id;
        let end = |file: &str| ChatEnd {
            session_id: other,
            files: vec![file.into()],
            ..ChatEnd::default()
        };
        s.add_chat_end(&end("unrelated.txt"))?;
        Ok(())
    })
    .unwrap();
    assert!(!e.look(json!({})).await.shared);
    e.d.db(|s| {
        let p = s.session(e.chat)?.project_id;
        let other = s.sessions()?.into_iter().find(|x| x.id != e.chat);
        assert_eq!(other.as_ref().unwrap().project_id, p);
        s.add_chat_end(&ChatEnd {
            session_id: other.unwrap().id,
            files: vec!["a.txt".into()],
            ..ChatEnd::default()
        })
    })
    .unwrap();
    assert!(e.look(json!({})).await.shared);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_branch_of_a_goal() {
    let e = Env::new(&[("a.txt", TEN)]);
    let repo = e.repo.clone();
    let goal = e.d.db(|s| {
        let c = s.add_crew(&NewCrew::new("web", repo))?;
        s.create_goal(c.id, "make it loud", None, 1.0)
    });
    let goal = goal.unwrap().id;
    let r = e.look(json!({"goal": goal})).await;
    assert!(r.files.is_empty() && r.note.is_some(), "{r:?}");

    git(&e.repo, &["checkout", "-q", "-b", "goal/1-loud"]);
    e.write("a.txt", &TEN.replace("two", "TWO"));
    git(&e.repo, &["commit", "-qam", "loud"]);
    git(&e.repo, &["checkout", "-q", "main"]);
    // What came to main meanwhile, or lies in the folder, isn't the goal's.
    e.write("b.txt", "b\n");
    git(&e.repo, &["add", "-A"]);
    git(&e.repo, &["commit", "-qm", "other"]);
    e.write("c.txt", "c\n");
    e.d.db(|s| s.set_goal_branch(goal, "goal/1-loud")).unwrap();
    let r = e.look(json!({"goal": goal})).await;
    assert_eq!(r.note, None);
    assert_eq!(r.files.len(), 1);
    assert_eq!((&r.files[0].path[..], r.files[0].added), ("a.txt", 1));
    let c = json!({"id": 0, "path": "a.txt", "line": 2, "quote": "TWO", "text": "no"});
    e.ask(method::COMMENT, json!({"goal": goal, "comment": c}))
        .await
        .unwrap();
    let r = e.look(json!({"goal": goal})).await;
    assert_eq!(r.comments[0].line, Some(2));
    // Nobody is left to read it, and that is what it says.
    let no = e
        .ask(method::SEND, json!({"goal": goal}))
        .await
        .unwrap_err();
    assert!(no.contains("open a chat"), "{no}");
    let r = e.look(json!({"goal": goal})).await;
    assert!(!r.comments[0].sent);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn since_the_chat_began_and_since_its_last_message() {
    let mut e = Env::new(&[("a.txt", TEN)]);
    // Nothing was noted for this one: everything is shown, and it says so.
    e.write("mine.txt", "the user's own\n");
    let r = e.look(json!({"since": "chat"})).await;
    assert_eq!(r.files.len(), 1);
    let note = r.note.unwrap();
    assert!(note.contains("everything since the last commit"), "{note}");

    let p = e.d.db(|s| Ok(s.session(e.chat)?.project_id)).unwrap();
    let o = ChatOptions::default();
    e.d.wait_for_snapshots(Duration::from_secs(120));
    let s = chats::create(&e.d, p, SessionKind::Claude, o, "WRITE first.txt".into());
    e.chat = s.unwrap().id;
    e.settled(e.chat).await;
    chats::send(&e.d, e.chat, "WRITE second.txt", false).unwrap();
    e.settled(e.chat).await;
    let names = async |since: &str| {
        let r = e.look(json!({"since": since})).await;
        assert_eq!(r.note, None);
        let names = r.files.iter().map(|f| f.path.clone());
        names.collect::<Vec<_>>().join(" ")
    };
    assert_eq!(names("base").await, "first.txt mine.txt second.txt");
    assert_eq!(names("chat").await, "first.txt second.txt");
    assert_eq!(names("answer").await, "second.txt");
}

/// An agent that is ready gets its message while git still notes how the
/// folder is. What comes too late must not pass for how it was before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_note_that_comes_too_late_is_none() {
    let mut e = Env::new(&[("a.txt", TEN)]);
    let p = e.d.db(|s| Ok(s.session(e.chat)?.project_id)).unwrap();
    e.d.wait_for_snapshots(Duration::from_secs(120));
    e.d.snapshots_meanwhile();
    let first = "WRITE 1.txt".into();
    let s = chats::create(&e.d, p, SessionKind::Claude, ChatOptions::default(), first);
    e.chat = s.unwrap().id;
    e.settled(e.chat).await;
    for (say, name, known) in [
        ("LATER 2.txt", "2.txt", true),
        ("SOON 3.txt", "3.txt", false),
        ("LATER 4.txt", "4.txt", true),
    ] {
        while e.d.ready_agents().await == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        chats::send(&e.d, e.chat, say, false).unwrap();
        e.settled(e.chat).await;
        let r = e.look(json!({"since": "answer"})).await;
        let names: Vec<&str> = r.files.iter().map(|f| &f.path[..]).collect();
        match known {
            true => assert_eq!((r.note, names), (None, vec![name])),
            false => {
                assert!(r.note.unwrap().contains("too long"), "{say}");
                assert!(names.contains(&name) && names.len() > 1, "{names:?}");
            }
        }
    }
}

fn seen_lines(r: &Review) -> Vec<u32> {
    let hunks = r.files.iter().flat_map(|f| &f.hunks);
    hunks.filter(|h| h.seen).map(|h| h.old_start).collect()
}

/// Two places in a file that nothing but their line tells apart.
fn twins() -> String {
    let part = "a\nb\nc\ncheck();\nd\ne\nf\n";
    format!("{part}{}{part}", "between\n".repeat(20))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_never_seen_never_shows_as_seen() {
    let e = Env::new(&[("a.txt", &twins())]);
    let all = twins();
    let one = all.replacen("check();\n", "", 1);
    let at = all.rfind("check();\n").unwrap();
    let two = format!("{}{}", &all[..at], &all[at + 9..]);
    let mark = async |seen: bool| {
        let r = e.look(json!({})).await;
        assert_eq!(r.files[0].hunks.len(), 1);
        let p = json!({"hunks": [r.files[0].hunks[0].id], "seen": seen});
        e.ask(method::SEEN, p).await.unwrap();
    };
    e.write("a.txt", &one);
    mark(true).await;
    assert_eq!(seen_lines(&e.look(json!({})).await), [1]);
    // That is taken back, and the same goes on elsewhere.
    e.write("a.txt", &two);
    assert_eq!(seen_lines(&e.look(json!({})).await), [0; 0]);
    // Both: only the first was seen.
    e.write("a.txt", &one.replace("check();\n", ""));
    let r = e.look(json!({})).await;
    assert_eq!((r.files[0].hunks.len(), seen_lines(&r)), (2, vec![1]));
    // A commit takes the first away and moves the second to its line.
    e.write("a.txt", &two[two.find("between").unwrap()..]);
    e.write("a.txt", &all[7..]);
    let tail = &all[all.rfind("a\nb\nc").unwrap()..];
    e.write("a.txt", tail);
    git(&e.repo, &["commit", "-qam", "only the second is left"]);
    e.write("a.txt", &tail.replace("check();\n", ""));
    let r = e.look(json!({})).await;
    assert_eq!((r.files[0].hunks[0].old_start, seen_lines(&r)), (1, vec![]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_seen_stays_seen_when_only_its_line_moves() {
    let e = Env::new(&[("a.txt", TEN), ("b.txt", "b\n")]);
    e.write("a.txt", &TEN.replace("eight", "8"));
    let r = e.look(json!({})).await;
    let id = r.files[0].hunks[0].id.clone();
    let p = json!({"hunks": [id], "seen": true});
    e.ask(method::SEEN, p).await.unwrap();
    // Lines above it: uncommitted, then committed, twice.
    e.write("a.txt", &format!("top\n{}", TEN.replace("eight", "8")));
    assert_eq!(seen_lines(&e.look(json!({})).await), [5]);
    for n in 1..3 {
        e.write("a.txt", &format!("{}{TEN}", "top\n".repeat(n)));
        git(&e.repo, &["commit", "-qam", "above"]);
        let now = TEN.replace("eight", "8");
        e.write("a.txt", &format!("{}{now}", "top\n".repeat(n)));
        let r = e.look(json!({})).await;
        assert_eq!(seen_lines(&r), [5 + n as u32]);
    }
    // Taken back, it is unseen under every line it had.
    let r = e.look(json!({})).await;
    let p = json!({"hunks": [r.files[0].hunks[0].id], "seen": false});
    e.ask(method::SEEN, p).await.unwrap();
    assert_eq!(seen_lines(&e.look(json!({})).await), [0; 0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_missing_without_a_word() {
    let e = Env::new(&[("a.txt", TEN), ("b.txt", "b\n"), ("gone.txt", "g\n")]);
    git(&e.repo, &["update-index", "--assume-unchanged", "a.txt"]);
    e.write("a.txt", "quiet\n");
    git(&e.repo, &["rm", "-q", "--cached", "b.txt"]);
    e.write(".gitignore", "b.txt\n");
    std::fs::remove_file(e.repo.join("gone.txt")).unwrap();
    e.write("inner/x.txt", "x\n");
    git(&e.repo.join("inner"), &["init", "-q"]);
    let r = e.look(json!({})).await;
    let file = |path: &str| r.files.iter().find(|f| f.path == path).unwrap();
    assert_eq!(file("a.txt").added, 1);
    let note = file("a.txt").note.as_ref().unwrap();
    assert!(note.contains("told to ignore"), "{note}");
    assert!(file("a.txt").hidden && !file("gone.txt").hidden);
    assert!(file("b.txt").untracked && file("b.txt").hunks.is_empty());
    assert!(!file("gone.txt").untracked && file("gone.txt").removed == 1);
    let note = r.note.as_ref().unwrap();
    assert!(note.contains("what is in inner"), "{note}");
    // A change that only the note has ends the wait too.
    let wait = e.look(json!({"seen": r.version, "wait": 20}));
    let change = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        std::fs::remove_file(e.repo.join("b.txt")).unwrap();
    };
    let (r, ()) = tokio::join!(wait, change);
    let b = r.files.iter().find(|f| f.path == "b.txt").unwrap();
    assert!(!b.untracked && b.removed == 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_an_ended_chat_wrote_with_commands_counts_too() {
    let e = Env::new(&[("a.txt", TEN)]);
    e.write("a.txt", "x\n");
    let add = || {
        let r = e.d.db(|s| {
            let p = s.session(e.chat)?.project_id;
            Ok(s.add_session(p, SessionKind::Claude, "b")?.id)
        });
        r.unwrap()
    };
    let run = |chat: i64, command: &str, more: Option<Value>| {
        let mut all = vec![json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "1", "name": "Bash", "input": {"command": command}}]}})];
        all.extend(more.map(|m| {
            json!({"type": "user", "tool_use_result": m, "message": {"content": [
                {"type": "tool_result", "tool_use_id": "1", "content": ""}]}})
        }));
        for v in all {
            let v = v.to_string();
            e.d.db(|s| s.append_session_event(chat, &v, 0.0)).unwrap();
        }
    };
    let look = async || {
        let r = e.look(json!({})).await;
        (
            r.shared,
            r.note.is_some_and(|n| n.contains("may be shared")),
        )
    };
    let reads = add();
    run(reads, "cat a.txt && git diff", Some(json!({})));
    assert_eq!(look().await, (false, false));
    // Stopped in the middle: nobody knows.
    let stopped = add();
    run(stopped, "python make.py", None);
    assert_eq!(look().await, (false, true));
    // Claude says which files its command changed.
    let told = add();
    let file = e.repo.join("a.txt").to_string_lossy().into_owned();
    let diff = json!({"bashEditDiff": {"changedFiles": [file], "moreFiles": 0}});
    run(told, "sed -i s/one/x/ a.txt", Some(diff));
    assert_eq!(look().await, (true, false));
    // This chat wrote all of it itself.
    e.d.db(|s| s.remove_session(told)).unwrap();
    e.write("a.txt", &format!("{TEN}a line of this chat's own\n"));
    assert_eq!(look().await, (false, true));
    let i = json!({"file_path": e.repo.join("a.txt"), "old_string": "ten\n",
        "new_string": "ten\na line of this chat's own\n"});
    e.tool("9", "Edit", i, false, "ok");
    assert_eq!(look().await, (false, false));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_chat_in_a_folder_around_or_inside_counts_too() {
    let e = Env::new(&[("a.txt", TEN), ("web/w.txt", "w\n")]);
    e.write("web/w.txt", "changed\n");
    let add = |path: String, file: &str| {
        let r = e.d.db(|s| {
            let p = s.add_project("p", &path, None)?;
            let other = s.add_session(p.id, SessionKind::Claude, "b")?.id;
            s.add_chat_end(&ChatEnd {
                session_id: other,
                how: How::Stopped,
                files: vec![file.into()],
                ..ChatEnd::default()
            })?;
            Ok(other)
        });
        r.unwrap()
    };
    let root = e.repo.to_string_lossy().into_owned();
    let shared = async || e.look(json!({})).await.shared;
    add(format!("{root}-other"), "web/w.txt");
    add(format!("{root}/web"), "unrelated.txt");
    assert!(!shared().await);
    let inside = add(format!("{root}/web/"), "w.txt");
    assert!(shared().await);
    e.d.db(|s| s.remove_session(inside)).unwrap();
    assert!(!shared().await);
    let around = e.tmp.path().to_string_lossy().into_owned();
    add(around, "repo/web/w.txt");
    assert!(shared().await);
}

/// 200 files with 20,000 changed lines. The time is printed: `--nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_large_change_comes_back_whole() {
    let text = |f: u32, v: &str| -> String {
        (0..400)
            .map(|n| match n % 8 {
                0 => format!("    let value_{n} = compute_{v}({f}, {n});\n"),
                _ => format!("    // step {n} of file {f}\n"),
            })
            .collect()
    };
    let e = Env::new(&[]);
    for f in 0..200 {
        e.write(&format!("src/m{}/f{f}.rs", f % 10), &text(f, "old"));
    }
    git(&e.repo, &["add", "-A"]);
    git(&e.repo, &["commit", "-qm", "many"]);
    for f in 0..200 {
        e.write(&format!("src/m{}/f{f}.rs", f % 10), &text(f, "new"));
    }
    let began = Instant::now();
    let r = e.look(json!({})).await;
    let first = began.elapsed();
    let changed: u32 = r.files.iter().map(|f| f.added + f.removed).sum();
    assert_eq!((r.files.len(), changed), (200, 20_000));
    assert!(r.files.iter().all(|f| f.left_out == 0));
    let began = Instant::now();
    assert!(e.look(json!({"seen": r.version})).await.same);
    println!("first {first:?}, nothing new {:?}", began.elapsed());
}
