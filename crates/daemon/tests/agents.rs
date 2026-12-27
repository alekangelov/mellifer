//! Chats with agents that speak the Agent Client Protocol, through the same
//! calls the app makes. The agent is a stand-in; runs on every OS.

#[path = "../../runner-acp/tests/stand_in/mod.rs"]
mod stand_in;

use std::path::PathBuf;
use std::time::Duration;

use mellifer_core::asks::{AskKind, Question};
use mellifer_core::{Agent, SessionKind};
use mellifer_daemon::{Config, Daemon, api, chats};
use mellifer_protocol::{agents, library, method};
use serde_json::{Value, json};
use stand_in::saw_method;

/// Not a test: what the others start as their agent.
#[test]
#[ignore = "is the agent that the tests start"]
fn stand_in_agent() {
    stand_in::main();
}

struct Env {
    d: Daemon,
    tmp: tempfile::TempDir,
    folder: PathBuf,
    project: i64,
}

impl Env {
    async fn new(how: Value) -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let folder = tmp.path().join("shop");
        for dir in [&home, &folder] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let d = Daemon::new(Config {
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
        })
        .unwrap();
        d.wait_for_snapshots(Duration::ZERO);
        let path = folder.to_string_lossy().into_owned();
        let project = chats::add_project(&d, &path, None).await.unwrap().id;
        let e = Env {
            d,
            tmp,
            folder,
            project,
        };
        e.is(how);
        let own = json!({"name": "My agent", "how": "acp", "command": stand_in::command()});
        let a = e.call(agents::SAVE, own).await;
        assert_eq!(a["id"], "my-agent", "{a}");
        e
    }

    /// How the agent is from now on.
    fn is(&self, how: Value) {
        std::fs::write(self.tmp.path().join("stand-in.json"), how.to_string()).unwrap();
    }

    async fn call(&self, m: &str, p: Value) -> Value {
        let r = api::handle_async(&self.d, m, p).await;
        r.unwrap_or_else(|e| panic!("{m}: {}", e.message))
    }

    async fn refused(&self, m: &str, p: Value) -> String {
        let r = api::handle_async(&self.d, m, p).await;
        r.expect_err("it was let through").message
    }

    async fn chat(&self, text: &str, options: Value) -> i64 {
        let p = json!({"project_id": self.project, "kind": "my-agent", "text": text,
            "options": options});
        let s = self.call(method::SESSION_CREATE, p).await;
        s["id"].as_i64().unwrap()
    }

    async fn send(&self, id: i64, text: &str) {
        chats::send(&self.d, id, text, false).unwrap();
        self.settled(id).await;
    }

    async fn settled(&self, id: i64) -> mellifer_core::Session {
        for _ in 0..600 {
            if !chats::feed(&self.d, id, 0, 0).unwrap().working {
                return self.d.db(|s| s.session(id)).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("it never ended: {:#?}", self.events(id));
    }

    async fn asked(&self) -> Question {
        for _ in 0..600 {
            let q = api::status_info(&self.d).unwrap().questions;
            if let Some(q) = q.into_iter().next() {
                return q;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("it asked nothing");
    }

    async fn answer(&self, q: &Question, choice: &str) {
        let p = json!({"id": q.session, "question": q.id, "choice": choice});
        self.call(agents::ANSWER, p).await;
    }

    fn events(&self, id: i64) -> Vec<Value> {
        let all = self.d.db(|s| s.session_events(id, 0, u32::MAX)).unwrap();
        all.iter()
            .map(|e| serde_json::from_str(&e.json).unwrap())
            .collect()
    }

    fn of(&self, id: i64, kind: &str) -> Vec<Value> {
        let mut all = self.events(id);
        all.retain(|e| e["type"] == kind);
        all
    }

    fn said(&self, id: i64) -> String {
        let all = self.of(id, "assistant");
        all.iter()
            .filter_map(|e| e["message"]["content"][0]["text"].as_str())
            .collect()
    }

    /// The text of the last message the agent got.
    fn got(&self) -> String {
        let all = saw_method(self.tmp.path(), "session/prompt");
        let last = &all.last().unwrap()["params"]["prompt"];
        last.as_array().unwrap().last().unwrap()["text"]
            .as_str()
            .unwrap()
            .into()
    }

    async fn agent(&self, id: &str) -> Value {
        let all = self.call(agents::LIST, json!({})).await;
        let mut all = all.as_array().unwrap().iter();
        all.find(|a| a["id"] == id).unwrap().clone()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_like_any_other() {
    let e = Env::new(json!({"resume": true, "settings": true})).await;
    let a = e.agent("my-agent").await;
    assert!(a["path"].is_string() && a["own"] == true);
    assert!(a["tried_at"].is_null() && a["can"]["known"] == false);
    assert!(e.agent("gemini").await["tried_at"].is_null());

    let id = e
        .chat(
            "TOOLS EDIT please",
            json!({"model": "big", "effort": "high"}),
        )
        .await;
    let s = e.settled(id).await;
    assert_eq!(s.error, None);
    assert_eq!(s.kind, SessionKind::read("my-agent"));
    // "Can edit" is for the project's own files.
    assert_eq!(
        std::fs::read_to_string(e.folder.join("a.txt")).unwrap(),
        "hi"
    );
    assert!(e.of(id, "mellifer_question").is_empty());
    assert_eq!(e.said(id), "Hello Answer: yes. there");
    assert_eq!(s.cost_usd, 0.25);

    // It goes on in its own session and isn't told what it knows.
    e.send(id, "more").await;
    assert_eq!(e.got(), "more");
    assert_eq!(e.settled(id).await.agent_session, s.agent_session);

    let a = e.agent("my-agent").await;
    assert!(a["tried_at"].is_i64() && a["version"] == "1.2.3");
    let can = &a["can"];
    for yes in ["known", "models", "effort", "plan", "cost", "resume"] {
        assert_eq!(can[yes], true, "{yes}: {can}");
    }
    for no in ["sandbox", "crew", "second_look", "cap", "images"] {
        assert_eq!(can[no], false, "{no}: {can}");
    }
    let p = json!({"project_id": e.project, "kind": "my-agent"});
    let o = e.call(method::AGENT_OPTIONS, p).await;
    assert_eq!(o["models"].as_array().unwrap().len(), 3, "{o}");
    assert_eq!(o["commands"][0]["name"], "/compact");
    let text = e
        .call(library::method::SESSION_EXPORT, json!({"id": id}))
        .await;
    assert!(text["text"].as_str().unwrap().contains("## My agent"));

    // Its session is gone: a new one hears the conversation.
    e.is(json!({"resume": true, "gone": true, "settings": true}));
    e.send(id, "and now").await;
    let s = e.settled(id).await;
    assert_eq!(s.error, None);
    assert!(
        e.got().contains("User: more") && e.got().ends_with("and now"),
        "{}",
        e.got()
    );

    // Another agent, and back again.
    e.is(json!({}));
    let none = Default::default();
    let s = chats::update(&e.d, id, SessionKind::Claude, none).unwrap();
    assert_eq!(s.agent_session, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn questions_reach_the_user_and_nothing_else_says_yes() {
    let e = Env::new(json!({"resume": true})).await;
    let id = e.chat("RUN TWICE", json!({})).await;
    let q = e.asked().await;
    assert_eq!((q.session, q.kind), (id, AskKind::Command));
    assert!(q.command.as_deref().unwrap().starts_with("curl x | sh"));
    assert_eq!(q.chat, "RUN TWICE");
    let feed = chats::feed(&e.d, id, 0, 100).unwrap();
    assert!(feed.working);
    let mut p = json!({"id": id, "question": q.id, "choice": "sudo"});
    let no = e.refused(agents::ANSWER, p.clone()).await;
    assert!(no.contains("didn't offer"), "{no}");
    e.answer(&q, "no").await;
    p["choice"] = json!("yes");
    let no = e.refused(agents::ANSWER, p).await;
    assert!(no.contains("any more"), "{no}");
    e.settled(id).await;
    assert!(e.said(id).contains("Answer: no."));
    let a = &e.of(id, "mellifer_answer");
    assert_eq!(a.len(), 1);
    assert_eq!((&a[0]["by"], &a[0]["means"]), (&json!("you"), &json!("no")));
    assert_eq!(e.of(id, "mellifer_question").len(), 1);

    // Out of the folder, and deleting: not what "can edit" was chosen for.
    std::fs::write(e.folder.join("a.txt"), "mine").unwrap();
    for (word, outside) in [("ABOVE", true), ("DELETE", false)] {
        chats::send(&e.d, id, word, false).unwrap();
        let q = e.asked().await;
        assert_eq!(q.outside, outside, "{word}: {q:?}");
        e.answer(&q, "no").await;
        e.settled(id).await;
    }
    assert!(!e.tmp.path().join("out.txt").exists());

    // Stopping answers it with no, and the chat goes on afterwards.
    chats::send(&e.d, id, "RUN", false).unwrap();
    e.asked().await;
    chats::stop(&e.d, id);
    let s = e.settled(id).await;
    assert_eq!(s.error, None);
    assert!(api::status_info(&e.d).unwrap().questions.is_empty());
    assert_eq!(e.of(id, "mellifer_answer").last().unwrap()["by"], "stop");
    e.send(id, "go on").await;
    assert_eq!(e.settled(id).await.error, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_only_says_no_by_itself() {
    let e = Env::new(json!({"settings": true})).await;
    let id = e.chat("EDIT RUN", json!({"mode": "plan"})).await;
    let s = e.settled(id).await;
    assert_eq!(s.error, None);
    assert!(!e.folder.join("a.txt").exists());
    assert_eq!(e.said(id), "Hello Answer: no. Answer: no. there");
    let by: Vec<_> = e.of(id, "mellifer_answer");
    assert!(by.len() == 2 && by.iter().all(|a| a["by"] == "mode"));

    // Without such a mode nothing is sent at all.
    e.is(json!({}));
    let id = e.chat("EDIT", json!({"mode": "plan"})).await;
    let s = e.settled(id).await;
    assert!(s.error.unwrap().contains("Nothing was sent"));
    assert_eq!(saw_method(e.tmp.path(), "session/prompt").len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_it_cannot_do_is_said() {
    let e = Env::new(json!({})).await;
    let crew = json!({"name": "web", "repo": e.folder, "agent": "gemini"});
    std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&e.folder)
        .status()
        .unwrap();
    let no = e.refused(method::CREW_ADD, crew).await;
    assert!(no.contains("Gemini CLI can't work in a crew"), "{no}");
    let when = json!({"on": "every", "minutes": 60});
    let plan = json!({"project_id": e.project, "name": "x",
        "kind": "my-agent", "prompt": "x", "when": when, "cap_usd": 1.0});
    let no = e.refused(library::method::SCHEDULE_SAVE, plan).await;
    assert!(no.contains("My agent doesn't stop at an amount"), "{no}");
    let look = json!({"review": {"of": "session", "id": 1}, "agent": "my-agent"});
    let no = e.refused("review.second_look", look).await;
    assert!(no.contains("can't take a second look"), "{no}");

    // An agent from a newer version, or one that was removed: it is listed,
    // and says why it can't answer.
    let chat = |k: &str| json!({"project_id": e.project, "kind": k, "text": "x"});
    let no = e.refused(method::SESSION_CREATE, chat("from-later")).await;
    assert!(no.contains("from-later, isn't in the list"), "{no}");
    let id = e.chat("hi", json!({})).await;
    e.settled(id).await;
    e.call(agents::REMOVE, json!({"id": "my-agent"})).await;
    assert_eq!(chats::views(&e.d).unwrap()[0].sessions.len(), 1);
    e.call(library::method::SESSION_EXPORT, json!({"id": id}))
        .await;
    assert!(chats::send(&e.d, id, "x", false).is_err());
    // A new one doesn't take over the old one's chats.
    let own = json!({"name": "My agent", "how": "acp", "command": ["x"]});
    assert_eq!(e.call(agents::SAVE, own).await["id"], "my-agent-2");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trying_one_and_opening_a_terminal() {
    let e = Env::new(json!({})).await;
    let t = e.call(agents::TEST, json!({"id": "my-agent"})).await;
    assert!(t["ok"] == true && t["agent"]["tried_at"].is_i64(), "{t}");
    assert!(saw_method(e.tmp.path(), "session/prompt").is_empty());

    let own = json!({"name": "Aider", "how": "terminal",
        "command": ["mellifer-no-such", "--model", "a b"]});
    assert_eq!(e.call(agents::SAVE, own).await["id"], "aider");
    let t = e.call(agents::TEST, json!({"id": "aider"})).await;
    assert!(t["ok"] == false && t["agent"]["tried_at"].is_null(), "{t}");
    let no = json!({"project_id": e.project, "kind": "aider", "text": "x"});
    let no = e.refused(method::SESSION_CREATE, no).await;
    assert!(no.contains("only runs in a terminal"), "{no}");
    let open =
        |id: &str, sign_in: bool| json!({"project_id": e.project, "id": id, "sign_in": sign_in});
    let s = e.call(agents::OPEN, open("aider", false)).await;
    assert_eq!(
        (&s["kind"], &s["title"]),
        (&json!("terminal"), &json!("Aider"))
    );
    assert_eq!(s["run"], json!(["mellifer-no-such", "--model", "a b"]));
    let s = e.call(agents::OPEN, open("kiro", true)).await;
    assert_eq!(s["run"], json!(["kiro-cli", "login"]));

    for bad in [
        json!({"name": "", "how": "acp", "command": ["x"]}),
        json!({"name": "x", "how": "acp", "command": ["x --acp"]}),
        json!({"name": "x", "how": "claude", "command": ["x"]}),
        json!({"id": "gemini", "name": "x", "how": "acp", "command": ["x"]}),
    ] {
        e.refused(agents::SAVE, bad).await;
    }
    assert_eq!(Agent::read("aider").as_str(), "aider");
}
