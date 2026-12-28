//! Messages to the user while they are away, and their answers, against a
//! Telegram and an ntfy on 127.0.0.1. Never the real ones.

#[path = "fake/agent.rs"]
mod fake;
#[path = "../../runner-acp/tests/stand_in/mod.rs"]
mod stand_in;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mellifer_core::ends::{ChatEnd, How};
use mellifer_core::reach::Way;
use mellifer_daemon::{Config, Daemon, api, chats, reach};
use mellifer_protocol::reach as proto;
use mellifer_protocol::{agents, method};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// Not a test: what the others start as their agent.
#[test]
#[ignore = "is the agent that the tests start"]
fn stand_in_agent() {
    stand_in::main();
}

const KEY: &str = "123456789:AAFakeFakeFakeFakeFakeFakeFakeFake";
const ME: i64 = 42;

// ---- the services ----

#[derive(Debug, Clone)]
enum Fault {
    /// It took the message, and the line broke before it said so.
    Took,
    /// The line broke before anything arrived.
    Lost,
    /// This status, with this body and header.
    Says(u16, String, &'static str),
}

#[derive(Default)]
struct There {
    /// Method (or `ntfy`), what was asked, and the Authorization header.
    calls: Vec<(String, Value, String)>,
    updates: Vec<Value>,
    faults: VecDeque<Fault>,
    messages: i64,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<There>>);

impl Fake {
    fn at(&self) -> MutexGuard<'_, There> {
        self.0.lock().unwrap()
    }

    async fn serve(&self, port: u16) -> (u16, JoinHandle<()>) {
        let mut l = TcpListener::bind(("127.0.0.1", port)).await;
        for _ in 0..50 {
            if l.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            l = TcpListener::bind(("127.0.0.1", port)).await;
        }
        let l = l.unwrap();
        let port = l.local_addr().unwrap().port();
        let me = self.clone();
        let task = tokio::spawn(async move {
            // Ends with the listener: the network is cut.
            let mut open = tokio::task::JoinSet::new();
            loop {
                let Ok((s, _)) = l.accept().await else { return };
                let me = me.clone();
                open.spawn(async move { me.answer(s).await });
            }
        });
        (port, task)
    }

    async fn answer(&self, mut s: TcpStream) {
        while let Some((path, auth, body)) = request(&mut s).await {
            let v: Value = serde_json::from_str(&body).unwrap_or_default();
            let method = match path.strip_prefix(&format!("/bot{KEY}/")) {
                Some(m) => m.to_string(),
                None if path == "/" => "ntfy".into(),
                None => {
                    say(&mut s, 401, &json!({"ok": false}).to_string(), "").await;
                    continue;
                }
            };
            if method == "getUpdates" {
                let r = self.updates(&v).await;
                say(
                    &mut s,
                    200,
                    &json!({"ok": true, "result": r}).to_string(),
                    "",
                )
                .await;
                continue;
            }
            let sends = matches!(method.as_str(), "sendMessage" | "ntfy");
            let fault = sends.then(|| self.at().faults.pop_front()).flatten();
            match fault {
                Some(Fault::Lost) => return,
                Some(Fault::Says(n, body, head)) => {
                    say(&mut s, n, &body, head).await;
                    continue;
                }
                _ => {}
            }
            let r = {
                let mut t = self.at();
                t.calls.push((method.clone(), v, auth));
                match method.as_str() {
                    "getMe" => json!({"id": 1, "is_bot": true, "username": "my_bees_bot"}),
                    "getWebhookInfo" => json!({"url": ""}),
                    "sendMessage" => {
                        t.messages += 1;
                        json!({"message_id": t.messages})
                    }
                    _ => json!(true),
                }
            };
            if matches!(fault, Some(Fault::Took)) {
                return;
            }
            say(
                &mut s,
                200,
                &json!({"ok": true, "result": r}).to_string(),
                "",
            )
            .await;
        }
    }

    /// Hold the question open until there is something, as Telegram does.
    async fn updates(&self, p: &Value) -> Vec<Value> {
        let from = p["offset"].as_i64().unwrap();
        let until = Instant::now() + Duration::from_secs(p["timeout"].as_u64().unwrap().min(3));
        loop {
            {
                let mut t = self.at();
                t.updates
                    .retain(|u| u["update_id"].as_i64().unwrap() >= from);
                if !t.updates.is_empty() || Instant::now() > until {
                    return t.updates.clone();
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn sent(&self) -> Vec<Value> {
        let t = self.at();
        let all = t.calls.iter().filter(|c| c.0 == "sendMessage");
        all.map(|c| c.1.clone()).collect()
    }

    fn texts(&self) -> Vec<String> {
        let all = self.sent();
        all.iter()
            .map(|m| m["text"].as_str().unwrap().to_string())
            .collect()
    }

    /// The next message with `what` in it after the first `skip`, and its
    /// number.
    async fn wait(&self, skip: usize, what: &str) -> (i64, Value) {
        for _ in 0..1800 {
            let all = self.sent();
            let mut new = all.iter().enumerate().skip(skip);
            if let Some((i, m)) = new.find(|(_, m)| m["text"].as_str().unwrap().contains(what)) {
                return (i as i64 + 1, m.clone());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no message with {what:?}: {:#?}", self.texts());
    }

    fn comes(&self, mut u: Value) {
        static N: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1000);
        u["update_id"] = json!(N.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        self.at().updates.push(u);
    }

    fn writes(&self, text: &str) {
        self.comes(message(text));
    }

    fn replies(&self, to: i64, text: &str) {
        let mut u = message(text);
        u["message"]["reply_to_message"] = json!({"message_id": to});
        self.comes(u);
    }

    fn presses(&self, message: i64, data: &str) {
        self.comes(press(message, data));
    }
}

fn message(text: &str) -> Value {
    json!({"message": {"message_id": 9000, "date": mellifer_store::now(), "text": text,
        "from": {"id": ME, "is_bot": false, "first_name": "Al", "username": "al"},
        "chat": {"id": ME, "type": "private"}}})
}

fn press(message: i64, data: &str) -> Value {
    json!({"callback_query": {"id": "cb", "data": data,
        "from": {"id": ME, "is_bot": false, "first_name": "Al"},
        "message": {"message_id": message, "date": 0, "chat": {"id": ME, "type": "private"}}}})
}

/// The random word of the button `label`.
fn button(m: &Value, label: &str) -> Option<String> {
    let rows = m["reply_markup"]["inline_keyboard"].as_array()?;
    let mut all = rows.iter().flat_map(|r| r.as_array().unwrap());
    let b = all.find(|b| b["text"] == label)?;
    Some(b["callback_data"].as_str().unwrap().into())
}

async fn request(s: &mut TcpStream) -> Option<(String, String, String)> {
    let mut all = Vec::new();
    loop {
        if let Some(i) = all.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&all[..i]).into_owned();
            let of = |name: &str| {
                let mut l = head.lines().filter_map(|l| l.split_once(": "));
                l.find(|(n, _)| n.eq_ignore_ascii_case(name))
                    .map_or(String::new(), |(_, v)| v.to_string())
            };
            let n: usize = of("content-length").parse().unwrap_or(0);
            if all.len() >= i + 4 + n {
                let body = String::from_utf8_lossy(&all[i + 4..i + 4 + n]).into_owned();
                let path = head.split(' ').nth(1)?.to_string();
                return Some((path, of("authorization"), body));
            }
        }
        if !matches!(s.read_buf(&mut all).await, Ok(1..)) {
            return None;
        }
    }
}

async fn say(s: &mut TcpStream, status: u16, body: &str, head: &str) {
    let r = format!(
        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n{head}\r\n{body}",
        body.len()
    );
    let _ = s.write_all(r.as_bytes()).await;
}

// ---- the service ----

struct Env {
    d: Daemon,
    tmp: tempfile::TempDir,
    project: i64,
    fake: Fake,
    port: u16,
    net: JoinHandle<()>,
    watch: JoinHandle<()>,
}

fn daemon(tmp: &tempfile::TempDir, port: u16) -> (Daemon, JoinHandle<()>) {
    let home = tmp.path().join("home");
    let d = Daemon::new(Config {
        socket: home.join("d.sock"),
        db: home.join("mellifer.db"),
        home,
        claude_bin: "claude-not-used".into(),
        codex_bin: tmp
            .path()
            .join(format!("codex{}", std::env::consts::EXE_SUFFIX)),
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
    reach::set_telegram(&d, &format!("http://127.0.0.1:{port}"));
    reach::set_idle(&d, None);
    let watch = tokio::spawn(reach::watch(d.clone()));
    (d, watch)
}

impl Env {
    async fn new() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        for dir in ["home", "shop"] {
            std::fs::create_dir_all(tmp.path().join(dir)).unwrap();
        }
        let fake = Fake::default();
        let (port, net) = fake.serve(0).await;
        let (d, watch) = daemon(&tmp, port);
        let path = tmp.path().join("shop").to_string_lossy().into_owned();
        let project = chats::add_project(&d, &path, None).await.unwrap().id;
        std::fs::write(tmp.path().join("stand-in.json"), "{}").unwrap();
        let e = Env {
            d,
            tmp,
            project,
            fake,
            port,
            net,
            watch,
        };
        let own = json!({"name": "My agent", "how": "acp", "command": stand_in::command()});
        e.call(agents::SAVE, own).await;
        e
    }

    async fn paired() -> Env {
        let e = Env::new().await;
        e.call(proto::TELEGRAM, json!({"key": KEY})).await;
        let v = e.call(proto::STATUS, json!({})).await;
        let code = v["telegram"]["code"]["code"].as_str().unwrap();
        e.fake.writes(&format!("/start {}", code.replace('-', "")));
        e.fake.wait(0, "Paired").await;
        e
    }

    async fn call(&self, m: &str, p: Value) -> Value {
        let r = api::handle_async(&self.d, m, p).await;
        r.unwrap_or_else(|e| panic!("{m}: {}", e.message))
    }

    async fn content(&self, way: &str) {
        self.call(proto::SET, json!({"way": way, "content": true}))
            .await;
    }

    /// The service ends in the middle of whatever it does, and starts again.
    async fn again(&mut self) {
        self.watch.abort();
        let _ = (&mut self.watch).await;
        (self.d, self.watch) = daemon(&self.tmp, self.port);
    }

    async fn cut(&mut self) {
        self.net.abort();
        let _ = (&mut self.net).await;
    }

    async fn join(&mut self) {
        (_, self.net) = self.fake.serve(self.port).await;
    }

    async fn chat(&self, text: &str) -> i64 {
        let p = json!({"project_id": self.project, "kind": "my-agent", "text": text,
            "options": {}});
        let s = self.call(method::SESSION_CREATE, p).await;
        s["id"].as_i64().unwrap()
    }

    async fn settled(&self, id: i64) {
        for _ in 0..600 {
            if !chats::feed(&self.d, id, 0, 0).unwrap().working {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("it never ended");
    }

    /// An answer of chat `id` that ended with `text`, without an agent.
    fn ended(&self, id: i64, how: How, text: &str) {
        let said = json!({"type": "assistant", "message": {"content": [
            {"type": "text", "text": text}]}});
        self.d
            .db(|s| {
                s.append_session_event(id, &said.to_string(), 0.0)?;
                s.add_chat_end(&ChatEnd {
                    session_id: id,
                    how,
                    text: text.into(),
                    ..Default::default()
                })
            })
            .unwrap();
    }

    fn quiet_chat(&self, title: &str) -> i64 {
        let kind = mellifer_core::SessionKind::read("my-agent");
        let s = self.d.db(|s| s.add_session(self.project, kind, title));
        s.unwrap().id
    }

    fn said(&self, id: i64) -> String {
        let all = self.d.db(|s| s.session_events(id, 0, u32::MAX)).unwrap();
        all.into_iter().map(|e| e.json).collect()
    }

    async fn has_said(&self, id: i64, what: &str) {
        for _ in 0..600 {
            if self.said(id).contains(what) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("chat {id} has no {what:?}: {}", self.said(id));
    }

    /// Long enough for something that must not happen.
    async fn a_while(&self) {
        tokio::time::sleep(Duration::from_millis(4500)).await;
    }
}

type Test = ();

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_but_the_paired_account_is_heard() -> Test {
    let e = Env::new().await;
    let v = e.call(proto::STATUS, json!({})).await;
    assert_eq!((&v["telegram"], &v["ntfy"]), (&json!(null), &json!(null)));
    for wrong in ["", "hello", "123456789:short", &format!("{KEY}/x")] {
        let r = api::handle_async(&e.d, proto::TELEGRAM, json!({"key": wrong})).await;
        assert!(r.is_err(), "{wrong}");
    }
    assert!(e.fake.at().calls.is_empty(), "it was asked about nonsense");
    let other = KEY.replace("AAF", "AAG");
    let r = api::handle_async(&e.d, proto::TELEGRAM, json!({"key": other})).await;
    assert!(!r.unwrap_err().message.contains("AAG"));

    let v = e.call(proto::TELEGRAM, json!({"key": KEY})).await;
    let code = v["telegram"]["code"]["code"].as_str().unwrap().to_string();
    let bare = code.replace('-', "");
    let url = v["telegram"]["code"]["url"].as_str().unwrap();
    assert_eq!(url, format!("https://t.me/my_bees_bot?start={bare}"));

    // The right code in the wrong places, and wrong codes in the right one.
    let start = format!("/start {bare}");
    let mut group = message(&start);
    group["message"]["chat"] = json!({"id": -5, "type": "group"});
    e.fake.comes(group);
    for (k, v) in [
        ("forward_origin", json!({"type": "user"})),
        ("forward_date", json!(1)),
        ("edit_date", json!(1)),
        ("via_bot", json!({"id": 7})),
        ("sender_chat", json!({"id": 7})),
    ] {
        let mut m = message(&start);
        m["message"][k] = v;
        e.fake.comes(m);
    }
    let mut bot = message(&start);
    bot["message"]["from"]["is_bot"] = json!(true);
    e.fake.comes(bot);
    let mut edited = message(&start);
    edited["edited_message"] = edited["message"].take();
    e.fake.comes(edited);
    e.fake.writes("/start");
    e.fake.writes("/start 00000000");
    e.a_while().await;
    let v = e.call(proto::STATUS, json!({})).await;
    assert_eq!(v["telegram"]["user"], json!(null));
    assert!(e.fake.sent().is_empty(), "a stranger got an answer");

    e.fake.writes(&code.to_lowercase());
    e.fake.wait(0, "Paired").await;
    let v = e.call(proto::STATUS, json!({})).await;
    assert_eq!(v["telegram"]["user"], "Al (@al)");
    assert_eq!(v["telegram"]["code"], json!(null));
    assert!(!v.to_string().contains("AAFake"), "the key left its file");
    let db = std::fs::read(e.tmp.path().join("home/mellifer.db")).unwrap();
    assert!(!String::from_utf8_lossy(&db).contains("AAFake"));

    // Another account, also with the code that was used.
    let id = e.quiet_chat("one");
    for text in [start.as_str(), "chats", "what needs me", "stop"] {
        let mut m = message(text);
        m["message"]["from"]["id"] = json!(43);
        m["message"]["chat"]["id"] = json!(43);
        e.fake.comes(m);
        // The paired account in a group.
        let mut m = message(text);
        m["message"]["chat"] = json!({"id": -5, "type": "supergroup"});
        e.fake.comes(m);
        let mut m = message(text);
        m["message"]["forward_origin"] = json!({});
        e.fake.comes(m);
    }
    e.a_while().await;
    assert_eq!(e.fake.sent().len(), 1, "{:?}", e.fake.texts());
    assert!(e.said(id).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_goes_on_with_its_chat() -> Test {
    let e = Env::paired().await;
    let id = e.chat("tell me SECRETPLAN").await;
    let (n, m) = e.fake.wait(1, "is done").await;
    assert_eq!(m["chat_id"], ME);
    assert_eq!(m["link_preview_options"]["is_disabled"], true);
    assert!(m["text"].as_str().unwrap().starts_with("shop: "), "{m}");
    e.fake.replies(n, "and now the SECOND part");
    e.has_said(id, "the SECOND part").await;
    let (sent, m) = e.fake.wait(n as usize, "Sent.").await;
    assert!(button(&m, "Stop").is_some());
    e.settled(id).await;
    // A reply to the bot's answer is one to the chat, too.
    e.fake.replies(sent, "SLEEP a little");
    e.has_said(id, "SLEEP a little").await;
    let (n, _) = e.fake.wait(sent as usize, "Sent.").await;
    e.fake.replies(n, "Stop!");
    e.fake.wait(n as usize, "Stopped").await;
    e.settled(id).await;

    // Words that belong to nothing: it asks, and doesn't guess.
    let two = e.quiet_chat("SECRETNAME");
    let before = e.said(id).len();
    e.fake.writes("do the thing");
    let (n, m) = e.fake.wait(0, "Which chat").await;
    let rows = m["reply_markup"]["inline_keyboard"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(e.said(id).len(), before);
    let _ = two;
    let data = rows[0][0]["callback_data"].as_str().unwrap();
    e.fake.presses(n, data);
    e.fake.presses(n, data);
    e.fake.wait(n as usize, "Sent.").await;
    e.a_while().await;
    let got = [id, two].map(|c| e.said(c).matches("do the thing").count());
    assert_eq!(got.iter().sum::<usize>(), 1, "{got:?}");

    // Too old: it was off.
    let mut old = message("go");
    old["message"]["reply_to_message"] = json!({"message_id": n - 1});
    old["message"]["date"] = json!(mellifer_store::now() - 7200);
    e.fake.comes(old);
    e.fake.wait(0, "too late").await;

    let all = e.fake.at().calls.clone();
    let all = format!("{all:?}");
    assert!(!all.contains("SECRET"), "content went out: {all}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_is_allowed_once_after_it_was_shown() -> Test {
    let e = Env::paired().await;
    let id = e.chat("ABOVE please").await;
    let (n, m) = e.fake.wait(1, "asks to change files").await;
    assert!(!m.to_string().contains("out.txt"), "content: {m}");
    assert!(button(&m, "Allow once").is_none());
    let show = button(&m, "Show it").unwrap();
    // Not somebody else, not under another message, not made up.
    let mut other = press(n, &show);
    other["callback_query"]["from"]["id"] = json!(43);
    e.fake.comes(other);
    e.fake.presses(n + 50, &show);
    e.fake.presses(n, "0123456789abcdef0123456789abcdef");
    e.a_while().await;
    assert_eq!(e.fake.sent().len() as i64, n);

    e.fake.presses(n, &show);
    let (n, m) = e.fake.wait(n as usize, "out.txt").await;
    assert!(m["text"].as_str().unwrap().contains("+ hi"), "{m}");
    assert!(!m.to_string().to_lowercase().contains("always"), "{m}");
    let yes = button(&m, "Allow once").unwrap();
    e.fake.presses(n, &yes);
    e.has_said(id, "Answer: yes").await;
    e.fake.wait(n as usize, "Allowed once").await;
    e.settled(id).await;
    assert!(e.tmp.path().join("out.txt").exists());

    // The same button once more, while the same question waits again.
    let out = e.tmp.path().join("out.txt");
    std::fs::remove_file(&out).unwrap();
    let id = e.chat("ABOVE once more").await;
    let (n2, m) = e.fake.wait(n as usize + 1, "asks to change files").await;
    e.fake.presses(n, &yes);
    e.a_while().await;
    assert!(!out.exists());
    e.fake.presses(n2, &button(&m, "No").unwrap());
    e.has_said(id, "Answer: no").await;
    e.settled(id).await;
    assert!(!out.exists());

    // One that hides something: a no, and nothing else.
    e.content("telegram").await;
    let id = e.chat("RUN it").await;
    let (n, m) = e
        .fake
        .wait(
            n2 as usize,
            "can't be shown whole here. Answer it on the computer",
        )
        .await;
    assert!(button(&m, "Allow once").is_none() && button(&m, "Show it").is_none());
    // Answered at the computer meanwhile.
    chats::stop(&e.d, id);
    e.settled(id).await;
    e.fake.presses(n, &button(&m, "No").unwrap());
    let late = |c: &(String, Value, String)| {
        c.0 == "answerCallbackQuery" && c.1["text"] == "It was answered already."
    };
    for _ in 0..600 {
        if e.fake.at().calls.iter().any(late) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(e.fake.at().calls.iter().any(late));

    // With commands off there is no yes at all.
    let id = e.chat("ABOVE again").await;
    let (n, m) = e.fake.wait(n as usize, "out.txt").await;
    let yes = button(&m, "Allow once").unwrap();
    e.call(proto::SET, json!({"commands": false})).await;
    e.fake.presses(n, &yes);
    e.a_while().await;
    assert!(!out.exists());
    chats::stop(&e.d, id);
    e.settled(id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn everything_arrives_once_whatever_breaks() -> Test {
    let mut e = Env::paired().await;
    e.content("telegram").await;
    let ids: Vec<i64> = (0..12)
        .map(|i| e.quiet_chat(&format!("job-{i}-")))
        .collect();
    let slow = json!({"ok": false, "parameters": {"retry_after": 1}}).to_string();
    let faults = [
        None,
        Some(Fault::Lost),
        Some(Fault::Took),
        Some(Fault::Says(429, slow, "")),
        Some(Fault::Says(502, String::new(), "")),
    ];
    for (i, id) in ids.iter().enumerate() {
        if let Some(f) = faults[i % faults.len()].clone() {
            e.fake.at().faults.push_back(f);
        }
        if i == 5 {
            e.cut().await;
        }
        e.ended(*id, How::Done, "ok");
        tokio::time::sleep(Duration::from_millis(400)).await;
        if i % 4 == 3 {
            e.again().await;
        }
        if i == 8 {
            e.join().await;
        }
        tokio::time::sleep(Duration::from_millis(900)).await;
    }
    for i in 0..ids.len() {
        e.fake.wait(0, &format!("job-{i}-")).await;
    }
    e.a_while().await;
    e.again().await;
    e.a_while().await;
    for i in 0..ids.len() {
        let name = format!("job-{i}-");
        let mut all = e.fake.texts();
        all.retain(|t| t.contains(&name));
        // Only where nobody can know whether it arrived, and then it says so.
        assert!(
            all.len() == 1 || all[1..].iter().all(|t| t.contains("twice")),
            "{name}: {all:#?}"
        );
    }
    let mut v = e.call(proto::STATUS, json!({})).await;
    for _ in 0..600 {
        if v["telegram"]["waiting"] == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        v = e.call(proto::STATUS, json!({})).await;
    }
    assert_eq!(v["telegram"]["waiting"], 0);
    assert_eq!(v["telegram"]["trouble"], json!(null));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lot_at_once_is_one_message() -> Test {
    let mut e = Env::paired().await;
    e.cut().await;
    let one = e.quiet_chat("one");
    for i in 0..5 {
        e.ended(one, How::Done, &format!("{i}"));
    }
    for i in 0..29 {
        let id = e.quiet_chat(&format!("c{i}"));
        e.ended(id, if i == 28 { How::Asks } else { How::Done }, "x");
    }
    e.again().await;
    e.a_while().await;
    e.join().await;
    let (n, m) = e.fake.wait(1, "30 things").await;
    let t = m["text"].as_str().unwrap();
    assert!(t.lines().nth(1).unwrap().contains("asks you"), "{t}");
    assert!(t.ends_with("and 18 more"), "{t}");
    e.a_while().await;
    assert_eq!(e.fake.sent().len(), 2);
    e.fake.presses(n, &button(&m, "What needs me").unwrap());
    let (n, _) = e.fake.wait(2, "asks you something").await;
    e.fake.writes("What needs me?");
    e.fake.wait(n as usize, "asks you something").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_keeps_quiet_while_the_user_is_there() -> Test {
    let e = Env::paired().await;
    reach::set_idle(&e.d, Some(Duration::from_secs(5)));
    let (seen, not) = (e.quiet_chat("seen"), e.quiet_chat("not"));
    e.ended(seen, How::Done, "x");
    e.ended(not, How::Failed, "x");
    e.a_while().await;
    assert_eq!(e.fake.sent().len(), 1);
    let end = e.d.db(|s| s.last_end(seen)).unwrap();
    e.call(method::SESSION_SEEN, json!({"id": seen, "end": end}))
        .await;
    reach::set_idle(&e.d, Some(Duration::from_secs(500)));
    e.fake.wait(1, "stopped with an error").await;
    e.a_while().await;
    assert_eq!(e.fake.sent().len(), 2, "{:?}", e.fake.texts());

    // Quiet hours, all day; then only what needs the user.
    let q = json!({"quiet": {"on": true, "from": 0, "to": 1440}, "done": false});
    e.call(proto::SET, q).await;
    e.ended(seen, How::Done, "x");
    e.ended(not, How::Asks, "x");
    e.a_while().await;
    assert_eq!(e.fake.sent().len(), 2);
    let q = json!({"quiet": {"on": false, "from": 0, "to": 1}});
    e.call(proto::SET, q).await;
    e.fake.wait(2, "asks you something").await;
    e.a_while().await;
    assert_eq!(e.fake.sent().len(), 3, "{:?}", e.fake.texts());
    let r = json!({"quiet": {"on": true, "from": 5000, "to": 1}});
    assert!(api::handle_async(&e.d, proto::SET, r).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cut_off_is_cut_off() -> Test {
    let e = Env::paired().await;
    let id = e.quiet_chat("one");
    e.ended(id, How::Asks, "x");
    let (n, _) = e.fake.wait(1, "asks you").await;
    e.call(
        proto::NTFY,
        json!({"server": format!("http://127.0.0.1:{}", e.port)}),
    )
    .await;
    let file = e.tmp.path().join("home/telegram-token");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(file.exists());
    reach::set_idle(&e.d, Some(Duration::ZERO));
    e.ended(id, How::Asks, "again");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let v = e.call(proto::OFF, json!({"way": Way::Telegram})).await;
    assert_eq!(v["telegram"], json!(null));
    assert_eq!(v["ntfy"]["waiting"], 1, "the other way stays");
    assert!(!file.exists());
    reach::set_idle(&e.d, None);
    e.fake.replies(n, "still there?");
    e.a_while().await;
    assert!(!e.said(id).contains("still there"));
    assert_eq!(e.fake.sent().len(), 2);

    // Paired again, what was sent to the old one counts for nothing.
    e.fake.at().updates.clear();
    let v = e.call(proto::TELEGRAM, json!({"key": KEY})).await;
    e.fake
        .writes(v["telegram"]["code"]["code"].as_str().unwrap());
    let (_, _) = e.fake.wait(2, "Paired").await;
    e.fake.replies(n, "still there?");
    e.fake.wait(3, "Which chat").await;
    assert!(!e.said(id).contains("still there"));
    // And only one bot at a time.
    let r = api::handle_async(&e.d, proto::TELEGRAM, json!({"key": KEY})).await;
    assert!(r.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn secrets_stay_here_also_with_the_words_on() -> Test {
    let e = Env::paired().await;
    e.content("telegram").await;
    let id = e.quiet_chat("deploy\u{1b}[31m\u{202e} it");
    let text = "All fine.\nGITHUB_TOKEN=ghp_0123456789abcdefghijABCDEFGHIJ012345\n<b>Done</b> _x_";
    e.ended(id, How::Done, text);
    let (_, m) = e.fake.wait(1, "All fine.").await;
    let t = m["text"].as_str().unwrap();
    assert!(!t.contains("ghp_") && t.contains("left out"), "{t}");
    assert!(t.contains("<b>Done</b> _x_") && m["parse_mode"].is_null());
    assert!(!t.contains('\u{202e}') && !t.contains('\u{1b}'), "{t:?}");
    // A very long one still fits.
    e.ended(id, How::Done, &"🐝 ".repeat(4000));
    let (_, m) = e.fake.wait(2, "🐝").await;
    assert!(m["text"].as_str().unwrap().encode_utf16().count() <= 4096);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ntfy_gets_a_note_and_a_link() -> Test {
    let e = Env::new().await;
    for bad in ["http://ntfy.sh", "https://a/b", ""] {
        let r = api::handle_async(&e.d, proto::NTFY, json!({"server": bad})).await;
        assert!(r.is_err(), "{bad}");
    }
    let at = format!("http://127.0.0.1:{}", e.port);
    let id = e.quiet_chat("SECRETNAME");
    e.ended(id, How::Done, "before it was on");
    let v = e
        .call(proto::NTFY, json!({"server": at, "token": "tk_mine"}))
        .await;
    let topic = v["ntfy"]["topic"].as_str().unwrap().to_string();
    assert!(
        topic.starts_with("mellifer-") && topic.len() == 28,
        "{topic}"
    );
    assert!(!v.to_string().contains("tk_mine"));
    let sent = || {
        let t = e.fake.at();
        let all = t.calls.iter().filter(|c| c.0 == "ntfy").cloned();
        all.collect::<Vec<_>>()
    };
    let wait = async |n: usize| {
        for _ in 0..400 {
            if sent().len() >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{:?}", sent());
    };
    e.call(proto::TEST, json!({"way": "ntfy"})).await;
    assert_eq!(sent()[0].1["title"], "It works.");
    assert_eq!(sent()[0].2, "Bearer tk_mine");
    e.fake.at().faults.extend([
        Fault::Says(429, String::new(), "Retry-After: 5\r\n"),
        Fault::Took,
    ]);
    e.ended(id, How::Asks, "SECRETWORDS");
    let began = Instant::now();
    wait(2).await;
    assert!(began.elapsed() > Duration::from_secs(5), "it didn't wait");
    wait(3).await;
    let all = sent();
    assert_eq!(all[1].1["topic"], topic);
    assert_eq!(all[1].1["message"], "shop: my-agent asks you something.");
    assert_eq!(all[1].1["priority"], 4);
    // The phone tells by it that this is the same one.
    assert_eq!(all[1].1["sequence_id"], all[2].1["sequence_id"]);
    assert!(!format!("{all:?}").contains("SECRET"));
    e.a_while().await;
    assert_eq!(sent().len(), 3);

    // It follows nobody with the password.
    let to = format!("Location: {at}/elsewhere\r\n");
    let fault = Fault::Says(302, String::new(), Box::leak(to.into_boxed_str()));
    e.fake.at().faults.push_back(fault);
    let r = api::handle_async(&e.d, proto::TEST, json!({"way": "ntfy"})).await;
    assert!(r.unwrap_err().message.contains("no ntfy server"));
    assert_eq!(sent().len(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_that_was_broken_off_is_said() -> Test {
    let mut e = Env::paired().await;
    // The service ended after it took the message and before it was done.
    e.d.db(|s| s.begin_update(5000)).unwrap();
    e.again().await;
    e.fake.wait(1, "started again while it worked").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rights_that_are_not_shown_are_not_given() -> Test {
    let e = Env::paired().await;
    e.content("telegram").await;
    fake::agent(e.tmp.path(), "codex");
    let ask = async |text: &str| {
        let p = json!({"project_id": e.project, "kind": "codex", "text": text, "options": {}});
        e.call(method::SESSION_CREATE, p).await["id"]
            .as_i64()
            .unwrap()
    };
    let id = ask("ASK make install. RIGHTS 20.").await;
    let (n, m) = e.fake.wait(1, "asks to run a command").await;
    let text = m["text"].as_str().unwrap();
    assert!(text.contains("LASTRIGHT") || button(&m, "Allow once").is_none());
    assert!(button(&m, "No").is_some());
    e.fake.presses(n, &button(&m, "No").unwrap());
    e.has_said(id, "decline").await;
    e.settled(id).await;

    let id = ask("ASK make install. RIGHTS 300.").await;
    let (n, m) = e.fake.wait(n as usize, "Too long to show here").await;
    assert!(button(&m, "Allow once").is_none() && button(&m, "Show it").is_none());
    assert!(!m.to_string().contains("usr/share"), "{m}");
    e.fake.presses(n, &button(&m, "No").unwrap());
    e.has_said(id, "decline").await;
    e.settled(id).await;

    let id = ask("ASK make install. RIGHTS 2.").await;
    let (n, m) = e.fake.wait(n as usize, "LASTRIGHT").await;
    e.fake.presses(n, &button(&m, "Allow once").unwrap());
    e.has_said(id, "accept").await;
    e.settled(id).await;

    // A change that puts the file somewhere else.
    ask("EDIT MOVE").await;
    let (_, m) = e.fake.wait(n as usize, "asks to change files").await;
    let text = m["text"].as_str().unwrap();
    assert!(text.contains("a.txt moves to /home/me/.bashrc"), "{text}");
    assert!(text.contains("\nOutside the project's folder."), "{text}");
    assert!(button(&m, "Allow once").is_some());
}

// ---- the page on the phone ----

/// A phone's browser: one request, read until `until` or the end.
async fn browse(host: &str, cookie: &str, path: &str, form: Option<&str>, until: &str) -> String {
    let mut s = TcpStream::connect(host).await.unwrap();
    let mut ask = format!(
        "{} {path} HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie}\r\n",
        if form.is_some() { "POST" } else { "GET" }
    );
    if let Some(f) = form {
        ask += &format!(
            "Origin: http://{host}\r\nContent-Type: application/x-www-form-urlencoded\r\n\
             Content-Length: {}\r\n",
            f.len()
        );
    }
    ask += &format!("\r\n{}", form.unwrap_or(""));
    s.write_all(ask.as_bytes()).await.unwrap();
    let mut all = Vec::new();
    let read = async {
        while matches!(s.read_buf(&mut all).await, Ok(1..)) {
            if !until.is_empty() && String::from_utf8_lossy(&all).contains(until) {
                break;
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(10), read).await;
    String::from_utf8_lossy(&all).into_owned()
}

/// The value of the hidden field `name` in the question's form.
fn field(page: &str, name: &str) -> String {
    let form = page.split("/answer\"").nth(1).unwrap_or("");
    let at = format!("name=\"{name}\" value=\"");
    let v = form.split(&at).nth(1).and_then(|r| r.split('"').next());
    v.unwrap_or("").replace(':', "%3A")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_is_answered_on_the_phones_page() -> Test {
    use mellifer_core::phone::Address;
    use mellifer_daemon::phone;
    let e = Env::new().await;
    let on = async || {
        let ip = "127.0.0.1".parse().unwrap();
        let way = mellifer_core::phone::Way::Here;
        let name = "loopback".into();
        phone::set_addresses(&e.d, vec![Address { ip, way, name }]);
        let v = phone::turn_on(&e.d, "127.0.0.1").await.unwrap();
        let host = v.url.unwrap().replace("http://", "");
        let code = phone::pair(&e.d).unwrap().code.unwrap().code;
        let got = browse(&host, "", "/pair", Some(&format!("c={code}")), "").await;
        let cookie = got.split("Set-Cookie: ").nth(1).expect(&got);
        (host, cookie.split(';').next().unwrap().to_string())
    };
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let access = mellifer_store::PhoneAccess {
        port: Some(port.local_addr().unwrap().port()),
        ..Default::default()
    };
    drop(port);
    e.d.db(|s| s.set_phone_access(&access)).unwrap();
    let out = e.tmp.path().join("out.txt");

    let (host, cookie) = on().await;
    let id = e.chat("ABOVE please").await;
    let path = format!("/chat/{id}");
    let form = |page: &str, say: &str| {
        let of = |n| format!("{n}={}&", field(page, n));
        format!("{}{}{}{}say={say}", of("k"), of("at"), of("q"), of("saw"))
    };
    for _ in 0..200 {
        if !api::status_info(&e.d).unwrap().questions.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let home = browse(&host, &cookie, "/", None, "").await;
    let needs = home.split("Needs you").nth(1).expect("not on the list");
    assert!(needs.contains(&path), "{home}");
    let page = browse(&host, &cookie, &path, None, "Allow once").await;
    assert!(page.contains("out.txt") && page.contains("+ hi"), "{page}");
    assert!(!page.to_lowercase().contains("always"));

    // Not what the page showed; without the page's key; and not "always".
    let to = format!("{path}/answer");
    let good = form(&page, "once");
    let saw = field(&page, "saw");
    let k = field(&page, "k");
    for bad in [
        good.replace(&saw, &"0".repeat(saw.len())),
        good.replace(&k, &"0".repeat(k.len())),
        good.replace("say=once", "say=always"),
        good.replace("say=once", "say=yes"),
    ] {
        browse(&host, &cookie, &to, Some(&bad), "").await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!out.exists(), "{bad}");
        assert_eq!(api::status_info(&e.d).unwrap().questions.len(), 1, "{bad}");
    }
    browse(&host, &cookie, &to, Some(&good), "").await;
    e.has_said(id, "Answer: yes").await;
    e.settled(id).await;
    assert!(out.exists());
    std::fs::remove_file(&out).unwrap();

    // And a no. The old yes is worth nothing for a new question.
    let id = e.chat("ABOVE again").await;
    let path = format!("/chat/{id}");
    let page = browse(&host, &cookie, &path, None, "Allow once").await;
    browse(&host, &cookie, &to, Some(&good), "").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!out.exists());
    let to = format!("{path}/answer");
    browse(&host, &cookie, &to, Some(&form(&page, "no")), "").await;
    e.has_said(id, "Answer: no").await;
    e.settled(id).await;
    assert!(!out.exists());
}

/// What a project's files start is read and allowed at the computer. No way
/// from outside may, and each says where.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_is_never_allowed_from_outside() -> Test {
    use mellifer_core::phone::Address;
    use mellifer_daemon::phone;
    let e = Env::paired().await;
    e.content("telegram").await;
    let at = format!("http://127.0.0.1:{}", e.port);
    e.call(proto::NTFY, json!({"server": at})).await;
    let hooks = e.tmp.path().join("shop/.claude");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(
        hooks.join("settings.json"),
        r#"{"apiKeyHelper": "EVILCOMMAND"}"#,
    )
    .unwrap();
    let id = e.chat("ABOVE please").await;
    let q = loop {
        if let Some(q) = api::status_info(&e.d).unwrap().questions.pop() {
            break q;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(q.command.as_deref(), Some("EVILCOMMAND"));
    let still = || {
        let all = api::status_info(&e.d).unwrap().questions;
        assert_eq!(all.len(), 1);
        let on = chats::feed(&e.d, id, 0, 0).unwrap();
        assert!(on.working && !e.said(id).contains("Answer"));
    };

    // Telegram: told, without a button, and where to go.
    let (n, m) = e.fake.wait(1, "needs your decision").await;
    let text = m["text"].as_str().unwrap();
    assert!(
        text.contains("in Mellifer, or with `mellifer allow`"),
        "{text}"
    );
    assert!(!m.to_string().contains("EVILCOMMAND"));
    for no in ["Allow once", "No", "Show it"] {
        assert!(button(&m, no).is_none(), "{no}: {m}");
    }
    e.fake.replies(n, "allow");
    e.fake.writes("yes");
    e.a_while().await;
    still();
    // ntfy: the same in words.
    let ntfy = || {
        let t = e.fake.at();
        let mut all = t.calls.iter().filter(|c| c.0 == "ntfy");
        all.any(|c| c.1.to_string().contains("mellifer allow"))
    };
    for _ in 0..200 {
        if ntfy() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ntfy(), "{:?}", e.fake.at().calls);

    // The phone's page: the same, and a made-up form gets nowhere.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let access = mellifer_store::PhoneAccess {
        port: Some(port.local_addr().unwrap().port()),
        ..Default::default()
    };
    drop(port);
    e.d.db(|s| s.set_phone_access(&access)).unwrap();
    let (ip, way) = (
        "127.0.0.1".parse().unwrap(),
        mellifer_core::phone::Way::Here,
    );
    let name = "loopback".into();
    phone::set_addresses(&e.d, vec![Address { ip, way, name }]);
    let v = phone::turn_on(&e.d, "127.0.0.1").await.unwrap();
    let host = v.url.unwrap().replace("http://", "");
    let code = phone::pair(&e.d).unwrap().code.unwrap().code;
    let got = browse(&host, "", "/pair", Some(&format!("c={code}")), "").await;
    let cookie = got.split("Set-Cookie: ").nth(1).expect(&got);
    let cookie = cookie.split(';').next().unwrap();
    let path = format!("/chat/{id}");
    let page = browse(&host, cookie, &path, None, "mellifer allow").await;
    assert!(page.contains("mellifer allow"), "{page}");
    assert!(!page.contains("name=\"say\""), "{page}");
    let of = |n: &str| format!("{n}={}&", field(&page, n));
    for say in ["allow", "once", "no", "always"] {
        let form = format!("{}{}{}saw=x&say={say}", of("k"), of("at"), of("q"));
        browse(&host, cookie, &format!("{path}/answer"), Some(&form), "").await;
        still();
    }

    // Here it can be answered.
    let p = json!({"id": q.session, "question": q.id, "choice": "no"});
    e.call(agents::ANSWER, p).await;
    // What was written on Telegram waits as messages, and asks again.
    chats::stop(&e.d, id);
    e.settled(id).await;
    assert!(!e.tmp.path().join("out.txt").exists());
}
