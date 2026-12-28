//! Questions of claude and codex, and agents that stay ready between
//! messages, end to end with a program that talks like both.

use std::time::Duration;

use mellifer_core::asks::Question;
use mellifer_core::session::{ChatMode, ChatOptions};
use mellifer_core::{Session, SessionKind, SessionState};
use mellifer_daemon::{Config, Daemon, api, chats};
use mellifer_protocol::agents::{self as proto, Allowed};
use serde_json::{Value, json};

#[path = "fake/agent.rs"]
mod fake;

struct Env {
    d: Daemon,
    tmp: tempfile::TempDir,
    project: i64,
}

fn config(tmp: &std::path::Path) -> Config {
    let home = tmp.join("home");
    let exe = |n: &str| tmp.join(format!("{n}{}", std::env::consts::EXE_SUFFIX));
    Config {
        socket: home.join("d.sock"),
        db: home.join("mellifer.db"),
        home,
        claude_bin: exe("claude"),
        codex_bin: exe("claude"),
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

async fn env() -> Env {
    // As `main` does. Without, a Ctrl-C can go nowhere, and the agent ends 10 s later.
    #[cfg(windows)]
    {
        mellifer_sys::set_interrupt_helper(env!("CARGO_BIN_EXE_melliferd").into());
        mellifer_sys::allow_ctrl_c();
    }
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("home")).unwrap();
    std::fs::create_dir_all(tmp.path().join("web")).unwrap();
    fake::agent(tmp.path(), "claude");
    let d = Daemon::new(config(tmp.path())).unwrap();
    // Not the user's own: their agents write there while this runs.
    d.agents_home(tmp.path().join("user"));
    let folder = tmp.path().join("web").to_string_lossy().into_owned();
    let project = chats::add_project(&d, &folder, None).await.unwrap().id;
    Env { d, tmp, project }
}

const CLAUDE: SessionKind = SessionKind::Claude;

impl Env {
    fn chat(&self, kind: SessionKind, text: &str) -> i64 {
        let o = ChatOptions::default();
        chats::create(&self.d, self.project, kind, o, text.into())
            .unwrap()
            .id
    }

    async fn done(&self, id: i64) -> Session {
        for _ in 0..3000 {
            let s = self.d.db(|s| s.session(id)).unwrap();
            if s.state != SessionState::Working {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("still working; {:?}", self.log("in.log"));
    }

    async fn say(&self, id: i64, text: &str) -> Session {
        chats::send(&self.d, id, text, false).unwrap();
        self.done(id).await
    }

    fn questions(&self) -> Vec<Question> {
        api::status_info(&self.d).unwrap().questions
    }

    async fn asked(&self) -> Question {
        for _ in 0..600 {
            if let Some(q) = self.questions().pop() {
                return q;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no question; {:?}", self.log("in.log"));
    }

    async fn call(&self, m: &str, p: Value) -> Result<Value, String> {
        let r = api::handle_async(&self.d, m, p).await;
        r.map_err(|e| e.message)
    }

    async fn answer(&self, q: &Question, choice: &str, reason: &str) -> Result<Value, String> {
        let p = json!({"id": q.session, "question": q.id, "choice": choice, "reason": reason});
        self.call(proto::ANSWER, p).await
    }

    fn log(&self, name: &str) -> Vec<String> {
        let text = std::fs::read_to_string(self.tmp.path().join(name)).unwrap_or_default();
        text.lines().map(str::to_string).collect()
    }

    fn starts(&self) -> usize {
        self.log("starts.log").len()
    }

    fn events(&self, id: i64) -> Vec<Value> {
        let all = self.d.db(|s| s.session_events(id, 0, 5000)).unwrap();
        all.iter()
            .map(|e| serde_json::from_str(&e.json).unwrap())
            .collect()
    }

    /// What the agent said last.
    fn last(&self, id: i64) -> String {
        let all = self.events(id);
        let text = |e: &Value| {
            e.pointer("/message/content/0/text")
                .or(e.pointer("/params/item/text"))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        all.iter().rev().find_map(text).unwrap_or_default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_asks_and_waits() {
    let e = env().await;
    let id = e.chat(CLAUDE, "ASK git push origin main.");
    let q = e.asked().await;
    assert_eq!(q.command.as_deref(), Some("git push origin main"));
    assert!(q.folder.ends_with("web") && q.machine.is_empty(), "{q:?}");
    let ids: Vec<&str> = q.choices.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["once", "chat", "project", "no"], "git has no prefix");
    // It waits, and says so.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let s = e.d.db(|s| s.session(id)).unwrap();
    assert_eq!(s.state, SessionState::Working);
    assert!(e.answer(&q, "never", "").await.is_err());
    assert_eq!(e.questions().len(), 1, "a wrong answer takes nothing away");

    e.answer(&q, "once", "").await.unwrap();
    assert_eq!(e.done(id).await.error, None);
    assert!(e.last(id).contains("'behavior':'allow'"), "{}", e.last(id));
    assert!(e.answer(&q, "once", "").await.is_err(), "only one answer");

    // Once was once.
    chats::send(&e.d, id, "ASK git push origin main.", false).unwrap();
    let q = e.asked().await;
    e.answer(&q, "no", "wait for the\u{1b}[31m review")
        .await
        .unwrap();
    assert_eq!(e.done(id).await.error, None);
    let last = e.last(id);
    assert!(last.contains("'behavior':'deny'"), "{last}");
    assert!(last.contains("They say: wait for the review"), "{last}");
    let said: Vec<Value> = e.events(id);
    let answers: Vec<&Value> = said
        .iter()
        .filter(|e| e["type"] == "mellifer_answer")
        .collect();
    assert_eq!(answers[1]["reason"], "wait for the review");
    // What claude and we tell each other stays between us.
    assert!(!said.iter().any(|e| e["type"] == "control_request"));

    // Nobody loosened anything, and nothing says who starts it.
    let args = &e.log("starts.log")[0];
    assert!(args.contains("--permission-mode auto") && args.contains("=stdio"));
    assert!(!args.contains("bypass") && !args.contains("dangerously"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_is_for_that_command_here() {
    let e = env().await;
    let id = e.chat(CLAUDE, "ASK git push.");
    let q = e.asked().await;
    e.answer(&q, "chat", "").await.unwrap();
    e.done(id).await;
    assert_eq!(e.say(id, "ASK git push.").await.error, None);
    assert!(e.last(id).contains("allow") && e.questions().is_empty());
    // Another command, and the same one in another chat, are asked.
    chats::send(&e.d, id, "ASK git push --force.", false).unwrap();
    let q = e.asked().await;
    e.answer(&q, "no", "").await.unwrap();
    e.done(id).await;
    let other = e.chat(CLAUDE, "ASK git push.");
    let q = e.asked().await;
    e.answer(&q, "project", "").await.unwrap();
    e.done(other).await;
    let third = e.chat(CLAUDE, "ASK git push.");
    assert_eq!(e.done(third).await.error, None);
    assert!(e.last(third).contains("allow"));
    // Codex is another agent.
    let codex = e.chat(SessionKind::Codex, "ASK git push.");
    let q = e.asked().await;
    e.answer(&q, "no", "").await.unwrap();
    e.done(codex).await;

    // A beginning, for tests: only what still is one.
    chats::send(&e.d, id, "ASK cargo test -p core.", false).unwrap();
    let q = e.asked().await;
    let c = q.choices.iter().find(|c| c.id == "prefix").unwrap();
    assert_eq!(c.name, "Always “cargo test …” in this project");
    e.answer(&q, "prefix", "").await.unwrap();
    e.done(id).await;
    e.say(id, "ASK cargo test --workspace.").await;
    assert!(e.last(id).contains("allow") && e.questions().is_empty());
    for bad in ["cargo test; rm -rf x", "cargo test && x", "cargo testy"] {
        chats::send(&e.d, id, format!("ASK {bad}.").as_str(), false).unwrap();
        let q = e.asked().await;
        assert_eq!(q.command.as_deref(), Some(bad));
        e.answer(&q, "no", "").await.unwrap();
        e.done(id).await;
    }

    // They can be seen and taken back.
    let of = json!({"project_id": e.project});
    let all = e.call(proto::ALLOWED, of.clone()).await.unwrap();
    let all: Vec<Allowed> = serde_json::from_value(all).unwrap();
    assert_eq!(all.len(), 3, "{all:?}");
    for a in &all {
        e.call(proto::FORGET, json!({"id": a.id})).await.unwrap();
    }
    chats::send(&e.d, id, "ASK git push.", false).unwrap();
    let q = e.asked().await;
    chats::stop(&e.d, id);
    e.done(id).await;
    assert!(e.questions().is_empty(), "stopped: nobody waits any more");
    assert!(e.answer(&q, "once", "").await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_cannot_be_read_cannot_be_allowed() {
    let e = env().await;
    let id = e.chat(CLAUDE, "BIG");
    let q = e.asked().await;
    assert!(q.cut);
    let ids: Vec<&str> = q.choices.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["no"]);
    for yes in ["once", "chat", "project"] {
        assert!(e.answer(&q, yes, "").await.is_err(), "{yes}");
    }
    e.answer(&q, "no", "").await.unwrap();
    e.done(id).await;

    // A letter that turns the text around is written out, and never for good.
    chats::send(&e.d, id, "ASK rm \u{202e}txt.", false).unwrap();
    let q = e.asked().await;
    assert_eq!(q.command.as_deref(), Some("rm \\u{202e}txt"));
    assert_eq!(q.choices.len(), 2, "{:?}", q.choices);
    e.answer(&q, "no", "").await.unwrap();
    e.done(id).await;

    chats::send(&e.d, id, "EDIT", false).unwrap();
    let q = e.asked().await;
    assert!(q.outside && q.edits[0].old.as_deref() == Some("a"), "{q:?}");
    assert_eq!(q.choices.len(), 2, "no yes for good for a file");
    e.answer(&q, "once", "").await.unwrap();
    e.done(id).await;

    // Taken back by claude.
    assert_eq!(e.say(id, "BACK").await.error, None);
    assert!(e.questions().is_empty());
    let all = e.events(id);
    let last = all.iter().rev().find(|e| e["type"] == "mellifer_answer");
    assert_eq!(last.unwrap()["by"], "stop");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_its_own_check_refused_is_tried_again() {
    let e = env().await;
    let id = e.chat(CLAUDE, "HOOK git push.");
    let q = e.asked().await;
    assert!(q.careful && q.detail.contains("It pushes"), "{q:?}");
    assert_eq!(q.choices.len(), 2, "no yes for good: it decides anew");
    e.answer(&q, "once", "").await.unwrap();
    e.done(id).await;
    assert!(e.last(id).contains("'retry':true"), "{}", e.last(id));
    let got = e.log("in.log");
    let n = got.len();
    assert!(got[n - 2].contains("run this exact command, once:\\n\\ngit push"));
    // The user didn't write that in the feed.
    let said = e.events(id);
    let mine = said.iter().filter(|e| e["type"] == "mellifer_user");
    assert!(mine.count() <= 1);

    chats::send(&e.d, id, "HOOK git push.", false).unwrap();
    let q = e.asked().await;
    e.answer(&q, "no", "").await.unwrap();
    e.done(id).await;
    assert!(!e.last(id).contains("retry"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_asks_and_hears_why_not() {
    let e = env().await;
    let id = e.chat(SessionKind::Codex, "ASK npm test.");
    let q = e.asked().await;
    assert_eq!(q.command.as_deref(), Some("npm test"));
    assert_eq!(q.folder, "/elsewhere", "where it said it runs");
    assert!(q.detail.contains("needs it"));
    e.answer(&q, "once", "").await.unwrap();
    e.done(id).await;
    assert_eq!(e.last(id), "accept");

    chats::send(&e.d, id, "ASK npm test. STEER", false).unwrap();
    let q = e.asked().await;
    e.answer(&q, "no", "use pnpm").await.unwrap();
    assert_eq!(e.done(id).await.error, None);
    assert_eq!(e.last(id), "use pnpm");
    assert!(e.log("in.log").iter().any(|l| l.contains("decline")));

    chats::send(&e.d, id, "EDIT", false).unwrap();
    let q = e.asked().await;
    assert_eq!(q.edits[0].old.as_deref(), Some("one\n"));
    assert_eq!(q.edits[0].new, "two\n");
    assert!(!q.outside);
    e.answer(&q, "once", "").await.unwrap();
    e.done(id).await;
    assert_eq!(e.starts(), 1, "one server for all of it");
    let first = e.log("in.log").join("\n");
    assert!(first.contains(r#""approvalPolicy":"on-request""#));
    assert!(first.contains(r#""sandbox":"workspace-write""#));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn asks_first_makes_them_ask() {
    let e = env().await;
    // As on a computer where codex can.
    e.d.codex_waits(false);
    for kind in [CLAUDE, SessionKind::Codex] {
        let o = ChatOptions {
            mode: ChatMode::Ask,
            ..Default::default()
        };
        let s = chats::create(&e.d, e.project, kind, o, "EDIT".into()).unwrap();
        let q = e.asked().await;
        assert_eq!(q.kind, mellifer_core::asks::AskKind::Edit);
        let yes = q.choices.iter().find(|c| c.means == proto::Means::Once);
        e.answer(&q, &yes.unwrap().id, "").await.unwrap();
        assert_eq!(e.done(s.id).await.error, None);
    }
    let args = &e.log("starts.log")[0];
    assert!(
        args.contains("--permission-mode default --permission-prompt-tool=stdio"),
        "{args}"
    );
    let got = e.log("in.log").join("\n");
    assert!(got.contains(r#""approvalPolicy":"untrusted""#) && got.contains("workspace-write"));
}

/// What comes from a box, an older app or the phone is set to "asks first".
/// It must neither hang nor do more than the user wanted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_codex_that_cant_ask_first_only_plans() {
    let e = env().await;
    e.d.codex_waits(true);
    let ask = || ChatOptions {
        mode: ChatMode::Ask,
        ..Default::default()
    };
    // A chat on a box keeps it, until it comes to this computer.
    let there =
        e.d.db(|s| s.add_project("web", "/srv/web", Some("box")))
            .unwrap();
    let codex = SessionKind::Codex;
    let s = chats::create(&e.d, there.id, codex, ask(), "".into()).unwrap();
    assert_eq!(s.options.mode, ChatMode::Ask);
    e.d.db(|x| x.move_session(s.id, e.project)).unwrap();
    let done = e.say(s.id, "hi").await;
    assert_eq!((done.error, done.options.mode), (None, ChatMode::Plan));
    let got = e.log("in.log").join("\n");
    assert!(got.contains("read-only") && got.contains(r#""approvalPolicy":"never""#));
    assert!(!got.contains("workspace-write") && !got.contains("untrusted"));
    e.say(s.id, "more").await;
    let said = e.notes(s.id);
    assert_eq!(said.len(), 1, "once: {said:?}");
    assert!(said[0].contains("Codex can't ask first") && said[0].contains("Plan only"));

    // Claude can, and the app hears who can.
    let c = chats::create(&e.d, e.project, CLAUDE, ask(), "hi".into()).unwrap();
    assert_eq!(e.done(c.id).await.options.mode, ChatMode::Ask);
    let list = api::handle_async(&e.d, proto::LIST, serde_json::json!({}));
    let list = list.await.unwrap();
    let all = list.as_array().unwrap();
    let asks = |n: usize| all[n]["can"]["asks"].as_bool().unwrap();
    assert_eq!((asks(0), asks(1)), (true, false), "{list}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_only_asks_nothing() {
    let e = env().await;
    for kind in [CLAUDE, SessionKind::Codex] {
        let o = ChatOptions {
            mode: ChatMode::Plan,
            ..Default::default()
        };
        let s = chats::create(&e.d, e.project, kind, o, "hi".into()).unwrap();
        assert_eq!(e.done(s.id).await.error, None);
    }
    let args = &e.log("starts.log")[0];
    assert!(args.contains("--permission-mode plan --permission-prompts none"));
    let got = e.log("in.log").join("\n");
    assert!(got.contains(r#""approvalPolicy":"never""#) && got.contains("read-only"));
    assert!(!got.contains("initialize\",\"hooks"));
}

/// The first message of a chat is answered by an agent that writes in the
/// user's folder while it starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_that_writes_at_its_start_stays() {
    for (n, kind) in [CLAUDE, SessionKind::Codex].into_iter().enumerate() {
        let e = env().await;
        let user = e.tmp.path().join("user");
        std::fs::create_dir_all(user.join(".codex")).unwrap();
        std::fs::create_dir_all(user.join(".claude/plugins")).unwrap();
        let id = e.chat(kind, "one");
        assert_eq!(e.done(id).await.error, None);
        assert_eq!(e.d.ready_agents().await, 1, "{kind:?}");
        // Another one of the user's, meanwhile.
        e.done(e.chat(kind, "one")).await;
        assert_eq!(e.say(id, "two").await.error, None);
        assert_eq!(e.starts(), 2, "{kind:?}");
        // What it really reads is another matter.
        let f = [
            ".claude/plugins/installed_plugins.json",
            ".codex/config.toml",
        ][n];
        std::fs::write(user.join(f), "model = \"x\"\n").unwrap();
        assert_eq!(e.say(id, "three").await.error, None);
        assert_eq!(e.starts(), 3, "{kind:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_process_answers_many_messages() {
    let e = env().await;
    let id = e.chat(CLAUDE, "one");
    e.done(id).await;
    for n in 2..=4 {
        let s = e.say(id, "more").await;
        assert_eq!((s.error, s.state), (None, SessionState::Idle));
        // claude tells the running total; each answer cost a quarter.
        assert_eq!(s.cost_usd, 0.25 * f64::from(n));
    }
    assert_eq!((e.starts(), e.d.ready_agents().await), (1, 1));

    // Another model needs another process, which goes on in the session and
    // counts on from what the first one wrote when it ended.
    let o = ChatOptions {
        model: Some("haiku".into()),
        ..Default::default()
    };
    chats::update(&e.d, id, CLAUDE, o).unwrap();
    let s = e.say(id, "more").await;
    assert_eq!((s.cost_usd, e.starts()), (1.25, 2));
    assert_eq!(e.log("ends.log").len(), 1, "the first one ended by itself");
    let args = e.log("starts.log").pop().unwrap();
    assert!(args.contains("--resume s") && args.contains("--model=haiku"));

    // So does a changed setting of the project.
    std::fs::write(e.tmp.path().join("web/CLAUDE.md"), "be brief").unwrap();
    e.say(id, "more").await;
    assert_eq!(e.starts(), 3);
    // One that failed or was stopped isn't used again.
    assert_eq!(e.say(id, "FAIL").await.state, SessionState::Failed);
    assert_eq!(e.d.ready_agents().await, 0);
    e.say(id, "SIDE").await;
    assert_eq!((e.starts(), e.d.ready_agents().await), (4, 1));
    let got = e.log("got.log").len();
    chats::send(&e.d, id, "SLOW", false).unwrap();
    for _ in 0..500 {
        if e.log("got.log").len() > got {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    chats::stop(&e.d, id);
    e.done(id).await;
    assert_eq!(e.d.ready_agents().await, 0);
    let s = e.say(id, "after").await;
    assert_eq!((s.state, s.error), (SessionState::Idle, None));
    assert_eq!((e.starts(), e.log("two.log").len()), (5, 0));

    // Codex takes over, and nothing of the other one is left.
    chats::update(&e.d, id, SessionKind::Codex, ChatOptions::default()).unwrap();
    e.say(id, "hi").await;
    e.say(id, "hi").await;
    assert_eq!((e.starts(), e.d.ready_agents().await), (6, 1));
    chats::remove(&e.d, id).unwrap();
    for _ in 0..100 {
        if e.d.ready_agents().await == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the agent of a deleted chat is still there");
}

impl Env {
    fn left(&self, id: i64) -> Vec<String> {
        chats::feed(&self.d, id, 0, 1).unwrap().left
    }

    fn notes(&self, id: i64) -> Vec<String> {
        let all = self.events(id);
        let notes = all.iter().filter(|e| e["type"] == "mellifer_note");
        notes.map(|e| e["text"].as_str().unwrap().into()).collect()
    }

    /// Until it is so.
    async fn until(&self, what: &str, is: impl Fn() -> bool) {
        for _ in 0..500 {
            if is() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("never: {what}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_runs_on_after_the_answer() {
    for kind in [CLAUDE, SessionKind::Codex] {
        let e = env().await;
        // None stays ready here, and one is old at once.
        e.d.keep_ready(0, Duration::ZERO);
        let id = e.chat(kind, "SIDE");
        assert_eq!(e.done(id).await.error, None);
        assert_eq!(e.left(id), ["npm run dev"]);
        assert!(!chats::feed(&e.d, id, 0, 1).unwrap().working);
        for _ in 0..3 {
            e.d.tidy_ready().await;
        }
        // It doesn't take the place of another one.
        e.d.keep_ready(1, Duration::from_secs(60));
        let other = e.chat(kind, "hi");
        e.done(other).await;
        assert_eq!((e.starts(), e.d.ready_agents().await), (2, 2));

        // The next message goes to the same process, and the server stays.
        assert_eq!(e.say(id, "more").await.error, None);
        assert_eq!((e.starts(), e.left(id).len()), (2, 1));

        // It has to end for other settings: that is said, and nothing lost.
        let o = ChatOptions {
            model: Some("haiku".into()),
            ..Default::default()
        };
        chats::update(&e.d, id, kind, o.clone()).unwrap();
        assert_eq!(e.say(id, "and now").await.error, None);
        assert_eq!((e.starts(), e.left(id).len()), (3, 0));
        let said = e.notes(id).join("");
        assert!(said.starts_with("Not running any more: npm run dev. "));
        assert!(said.contains("how this chat works was changed"), "{said}");

        // Stop ends it, without a word about it.
        e.say(id, "SIDE").await;
        assert_eq!(e.left(id).len(), 1);
        chats::stop(&e.d, id);
        e.until("it is stopped", || e.left(id).is_empty()).await;
        assert_eq!(e.say(id, "again").await.error, None);
        assert_eq!((e.starts(), e.notes(id).len()), (4, 1));

        // So does deleting the chat.
        e.say(id, "SIDE").await;
        chats::remove(&e.d, id).unwrap();
        e.until("it is gone", || e.left(id).is_empty()).await;
        assert_eq!(e.log("two.log").len(), 0, "two in one session");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_it_says_about_its_server_is_heard() {
    let e = env().await;
    let id = e.chat(CLAUDE, "SIDE");
    e.done(id).await;
    let cost = e.done(id).await.cost_usd;
    std::fs::write(e.tmp.path().join("stop-server"), "").unwrap();
    for _ in 0..200 {
        e.d.tidy_ready().await;
        if e.last(id) == "the server ended" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let s = e.done(id).await;
    assert_eq!(e.last(id), "the server ended");
    assert_eq!((s.error, s.cost_usd), (None, cost));
    assert!(e.left(id).is_empty());
    // A message that comes in the middle of that has its own answer.
    e.say(id, "SIDE").await;
    std::fs::write(e.tmp.path().join("stop-server"), "").unwrap();
    e.until("it says so", || !e.tmp.path().join("stop-server").exists())
        .await;
    assert_eq!(e.say(id, "SLOW").await.error, None);
    assert_eq!((e.starts(), e.log("two.log").len()), (1, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_that_takes_its_time_to_end_keeps_nobody_waiting() {
    let e = env().await;
    e.d.keep_ready(0, Duration::ZERO);
    let id = e.chat(CLAUDE, "LINGER");
    e.done(id).await;
    assert!(
        e.log("ends.log").is_empty(),
        "the answer waited for its end"
    );
    // The next one does: two may not write the same session.
    assert_eq!(e.say(id, "more").await.error, None);
    assert_eq!((e.starts(), e.log("two.log").len()), (2, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_that_outlived_a_service_ends_first() {
    let e = env().await;
    let id = e.chat(CLAUDE, "SIDE");
    e.done(id).await;
    let held = e.d.db(|s| s.held_by(id)).unwrap().unwrap();
    let pid: u32 = e.log("starts.log")[0]
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(held.contains(&pid.to_string()), "{held}");
    // What a service finds that starts after a crash.
    let d = Daemon::new(config(e.tmp.path())).unwrap();
    d.agents_home(e.tmp.path().join("user"));
    chats::resume_held(&d);
    chats::send(&d, id, "more", false).unwrap();
    for _ in 0..500 {
        if d.db(|s| s.session(id)).unwrap().state != SessionState::Working {
            break;
        }
        // The one that is gone is still a child of ours here.
        e.d.tidy_ready().await;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let s = d.db(|s| s.session(id)).unwrap();
    assert_eq!((s.state, s.error), (SessionState::Idle, None));
    assert_eq!((e.starts(), e.log("two.log").len()), (2, 0));
    assert!(!mellifer_sys::runs(pid, "claude"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_that_is_gone_or_wanders_off_is_replaced() {
    let e = env().await;
    let id = e.chat(CLAUDE, "one LATER");
    e.done(id).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    // It did something by itself after the answer: that isn't the next one's.
    let s = e.say(id, "two").await;
    assert_eq!((s.error, e.starts()), (None, 2));
    assert_eq!(e.last(id), "done");

    // It ended, but its output didn't: it must not get the message.
    e.say(id, "GONE").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let s = e.say(id, "two and a half").await;
    assert_eq!((s.error, e.starts()), (None, 3));

    // Killed from outside.
    let pid = e.log("starts.log").pop().unwrap();
    let pid: u32 = pid.split(' ').next().unwrap().parse().unwrap();
    mellifer_sys::end_group(pid);
    let s = e.say(id, "three").await;
    assert_eq!((s.error, e.starts()), (None, 4));

    let s = e.say(id, "DIE").await;
    assert_eq!(s.state, SessionState::Failed, "and that is said");
    assert_eq!(e.say(id, "four").await.error, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_few_stay_and_not_for_ever() {
    let e = env().await;
    e.d.keep_ready(2, Duration::from_secs(600));
    let mut all = Vec::new();
    for _ in 0..4 {
        let id = e.chat(CLAUDE, "hi");
        e.done(id).await;
        all.push(id);
    }
    // Done is said before the agent is put aside.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(e.d.ready_agents().await, 2);
    e.say(all[3], "again").await;
    assert_eq!(e.starts(), 4, "the last one is still there");
    e.d.keep_ready(2, Duration::from_millis(1));
    tokio::time::sleep(Duration::from_millis(20)).await;
    e.d.tidy_ready().await;
    assert_eq!(e.d.ready_agents().await, 0);
    e.d.keep_ready(0, Duration::from_secs(600));
    e.say(all[3], "again").await;
    assert_eq!((e.starts(), e.d.ready_agents().await), (5, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_says_what_happened() {
    let e = env().await;
    let id = e.chat(CLAUDE, "ASK git push.");
    e.asked().await;
    // As if this service was killed: another one opens the same store.
    let d = Daemon::new(config(e.tmp.path())).unwrap();
    d.keep_ready(0, Duration::ZERO);
    let served = tokio::spawn(d.clone().serve(Duration::from_secs(5)));
    let mut note = false;
    for _ in 0..200 {
        let all = e.events(id);
        note = all.iter().any(|e| {
            e["type"] == "mellifer_note" && e["text"].as_str().unwrap().contains("was not done")
        });
        if note {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(note, "{:?}", e.events(id));
    let s = d.db(|s| s.session(id)).unwrap();
    assert_eq!(s.state, SessionState::Failed);
    d.request_shutdown();
    served.await.unwrap().unwrap();
    chats::stop(&e.d, id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn always_in_one_shell_is_not_always_in_another() {
    let e = env().await;
    let id = e.chat(CLAUDE, "ASK cargo test -p a.");
    let q = e.asked().await;
    e.answer(&q, "prefix", "").await.unwrap();
    e.done(id).await;
    e.say(id, "ASK cargo test -p b.").await;
    assert!(e.last(id).contains("'allow'") && e.questions().is_empty());
    chats::send(&e.d, id, "PWSH cargo test -p b.", false).unwrap();
    let q = e.asked().await;
    e.answer(&q, "chat", "").await.unwrap();
    e.done(id).await;
    e.say(id, "PWSH cargo test -p b.").await;
    assert!(e.last(id).contains("'allow'") && e.questions().is_empty());
    let all = e.d.db(|s| s.allowed(e.project)).unwrap();
    let agents: Vec<&str> = all.iter().map(|a| a.agent.as_str()).collect();
    assert_eq!(agents, ["claude in PowerShell", "claude"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_nobody_knows_is_not_named() {
    let e = env().await;
    let id = e.chat(CLAUDE, "ASK cargo test.");
    let q = e.asked().await;
    assert!(q.folder.ends_with("web"));
    e.answer(&q, "project", "").await.unwrap();
    e.done(id).await;
    // It is asked again, for it would run somewhere else, and nothing is
    // allowed for good for a place nobody knows.
    chats::send(&e.d, id, "WENT ASK cargo test.", false).unwrap();
    let q = e.asked().await;
    let ids: Vec<&str> = q.choices.iter().map(|c| c.id.as_str()).collect();
    assert_eq!((q.folder.as_str(), &ids[..]), ("", &["once", "no"][..]));
    assert!(q.detail.contains("changed its folder"), "{}", q.detail);
    e.answer(&q, "no", "").await.unwrap();
    e.done(id).await;
    // The same process stays there for the next message.
    chats::send(&e.d, id, "ASK cargo test.", false).unwrap();
    let q = e.asked().await;
    assert_eq!((q.folder.as_str(), e.starts()), ("", 1));
    e.answer(&q, "no", "").await.unwrap();
    e.done(id).await;
}

/// claude begins nearly every command with a `cd` to where it already is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cd_to_its_own_folder_changes_nothing() {
    let e = env().await;
    let id = e.chat(CLAUDE, "STAYS ASK cargo test -p a.");
    let q = e.asked().await;
    assert!(q.folder.ends_with("web") && !q.detail.contains("changed its folder"));
    let whole = q.command.as_deref().unwrap();
    assert!(whole.starts_with("cd \"") && whole.ends_with("/web\" && cargo test -p a"));
    let c = q.choices.iter().find(|c| c.id == "prefix");
    assert_eq!(
        c.map(|c| c.name.as_str()),
        Some("Always “cargo test …” in this project")
    );
    e.answer(&q, "prefix", "").await.unwrap();
    e.done(id).await;
    // With it and without it, and nothing hides behind it.
    e.say(id, "STAYS ASK cargo test -p b.").await;
    e.say(id, "ASK cargo test -p b.").await;
    chats::send(&e.d, id, "STAYS ASK cargo test; rm -rf x.", false).unwrap();
    let q = e.asked().await;
    e.answer(&q, "no", "").await.unwrap();
    e.done(id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_move_and_a_deleted_cell_are_said() {
    let e = env().await;
    let id = e.chat(SessionKind::Codex, "EDIT MOVE");
    let q = e.asked().await;
    assert_eq!(q.paths, ["a.txt", "/home/me/.bashrc"]);
    assert!(q.outside, "where it goes counts");
    assert!(
        q.detail.contains("a.txt moves to /home/me/.bashrc"),
        "{}",
        q.detail
    );
    e.answer(&q, "no", "").await.unwrap();
    e.done(id).await;

    let id = e.chat(CLAUDE, "NOTEB");
    let q = e.asked().await;
    assert_eq!(q.edits[0].old.as_deref(), Some("(all of the cell c7)"));
    assert_eq!(q.edits[0].new, "");
    assert!(q.detail.contains("Deletes the cell c7"), "{}", q.detail);
    e.answer(&q, "no", "").await.unwrap();
    e.done(id).await;
    let cell = json!({"cells": [{"id": "c7", "source": ["one\n", "two"]}]});
    std::fs::write(e.tmp.path().join("web/a.ipynb"), cell.to_string()).unwrap();
    chats::send(&e.d, id, "NOTEB", false).unwrap();
    let q = e.asked().await;
    let old = q.edits[0].old.as_deref();
    assert_eq!(old, Some("(all of the cell c7)\none\ntwo"));
    e.answer(&q, "no", "").await.unwrap();
    e.done(id).await;
}

/// All of a question that is sent to a phone.
fn sent(q: &Question) -> String {
    format!("{:?}", mellifer_core::reach::offer(q))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_shell_and_every_place_are_said() {
    let e = env().await;
    let mut said = Vec::new();
    for how in ["ASK ls.", "PWSH ls."] {
        let id = e.chat(CLAUDE, how);
        let q = e.asked().await;
        said.push(sent(&q));
        e.answer(&q, "no", "").await.unwrap();
        e.done(id).await;
    }
    assert!(said[0].contains("Shell: Bash"), "{said:?}");
    assert!(said[1].contains("Shell: PowerShell"), "{said:?}");

    let id = e.chat(CLAUDE, "MULTI");
    let q = e.asked().await;
    let said = sent(&q);
    assert_eq!(said.matches("everywhere in the file").count(), 1, "{said}");
    let (one, two) = said.split_once("everywhere in the file").unwrap();
    assert!(one.contains("+ two") && two.contains("+ y"), "{said}");
    e.answer(&q, "no", "").await.unwrap();
    e.done(id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_warning_stays_when_more_messages_wait() {
    let e = env().await;
    let id = e.chat(CLAUDE, "one");
    e.done(id).await;
    chats::send(&e.d, id, "SLOW", false).unwrap();
    chats::send(&e.d, id, "MUTE", false).unwrap();
    chats::send(&e.d, id, "three", false).unwrap();
    assert_eq!(e.done(id).await.error, None);
    assert_eq!(e.log("did.log").len(), 1);
    let all: Vec<String> = e.events(id).iter().map(Value::to_string).collect();
    let at = |t: &str| all.iter().position(|e| e.contains(t));
    let warned = at(mellifer_core::asks::UNSURE).expect("the user is told");
    assert!(at("MUTE") < Some(warned) && Some(warned) < at("three"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_done_twice_when_a_ready_one_dies() {
    let e = env().await;
    for (n, kind) in [(1, CLAUDE), (2, SessionKind::Codex)] {
        // A line that belongs to the first answer is no word about the second.
        let id = e.chat(kind, "one TARDY");
        assert_eq!(e.done(id).await.error, None);
        let s = e.say(id, "MUTE").await;
        assert_eq!(e.log("did.log").len(), n, "{kind:?} did it once");
        let why = s.error.unwrap_or_default();
        assert!(why.contains(mellifer_core::asks::UNSURE), "{why}");
        // The user sends the next one.
        assert_eq!(e.say(id, "three").await.error, None);
    }
}

/// What we add to an answer, with an agent that needs no time itself. Run it
/// with `--ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement"]
async fn how_long_a_message_takes() {
    for (name, most) in [("a process for each message", 0), ("one that stays", 3)] {
        for kind in [CLAUDE, SessionKind::Codex] {
            let e = env().await;
            e.d.keep_ready(most, Duration::from_secs(600));
            let id = e.chat(kind, "hi");
            e.done(id).await;
            // From the user's Enter to the agent that has the message.
            let mut all = Vec::new();
            for n in 1..=30 {
                let now = std::time::SystemTime::now();
                let sent = now.duration_since(std::time::UNIX_EPOCH).unwrap();
                e.say(id, "hi").await;
                tokio::time::sleep(Duration::from_millis(100)).await;
                let got: f64 = e.log("got.log")[n].parse().unwrap();
                all.push((got - sent.as_micros() as f64) / 1000.0);
            }
            all.sort_by(f64::total_cmp);
            println!(
                "{name}, {kind:?}: {:.1} ms at least, {:.1} in the middle, {:.1} at most, {} starts",
                all[0],
                all[15],
                all[29],
                e.starts()
            );
        }
    }
}
