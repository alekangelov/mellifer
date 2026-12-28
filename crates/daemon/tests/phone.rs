//! Chats from a phone, over real connections to 127.0.0.1 and with a fake
//! `claude`. Each rule that keeps strangers out has a test here.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use mellifer_core::phone::{Address, Way};
use mellifer_core::session::{ChatMode, ChatOptions};
use mellifer_core::{Session, SessionKind, SessionState};
use mellifer_daemon::{Config, Daemon, chats, phone};
use mellifer_protocol::ChatMessage;
use mellifer_store::PhoneAccess;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

#[cfg(windows)]
mod fake;

/// Writes one piece of an answer, waits, then says the whole of it.
fn fake_claude(dir: &Path) -> PathBuf {
    let evil = "<script>alert(1)</script> **done**";
    let one = format!(
        "{}\n{}\n",
        r#"{"type":"system","subtype":"init","session_id":"s1"}"#,
        serde_json::json!({"type": "stream_event", "parent_tool_use_id": null, "event": {
            "type": "content_block_delta", "index": 0,
            "delta": {"type": "text_delta", "text": "<script>alert(1)"}}})
    );
    let two = format!(
        "{}\n{}\n",
        serde_json::json!({"type": "assistant", "session_id": "s1", "message": {
            "role": "assistant", "content": [{"type": "text", "text": evil}]}}),
        r#"{"type":"result","subtype":"success","is_error":false,"result":"done","session_id":"s1","total_cost_usd":0.25,"num_turns":1,"duration_ms":1,"permission_denials":[]}"#
    );
    std::fs::write(dir.join("one"), one).unwrap();
    std::fs::write(dir.join("two"), two).unwrap();
    #[cfg(windows)]
    {
        let rules = [
            ("", "show one".into()),
            ("LONG", "wait 10000".into()),
            ("SLOW", "wait 2000".into()),
            ("", "show two".into()),
        ];
        fake::claude(dir, &rules)
    }
    #[cfg(unix)]
    {
        let p = dir.join("claude");
        std::fs::write(
            &p,
            "#!/bin/sh\nl=; case \"$*\" in *--input-format*) while read -r l; do case \"$l\" in *'\"type\":\"user\"'*) break;; esac; done;; esac; set -- \"$* $l\"\nd=$(dirname \"$0\")\necho \"$*\" >> \"$d/args.log\"\ncat \"$d/one\"\n\
             case \"$*\" in *LONG*) sleep 10;; *SLOW*) sleep 2;; esac\ncat \"$d/two\"\n",
        )
        .unwrap();
        runnable(&p);
        p
    }
}

struct Env {
    d: Daemon,
    tmp: tempfile::TempDir,
    project: i64,
}

/// Nothing but loopback, ever: a real address would ask the firewall.
fn loopback(way: Way) -> Vec<Address> {
    vec![Address {
        ip: "127.0.0.1".parse().unwrap(),
        way,
        name: "loopback".into(),
    }]
}

fn here() -> Vec<Address> {
    loopback(Way::Here)
}

/// A port no other test looks at, also not one in another run beside this.
fn own_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let run = (std::process::id() % 400) as u16;
    12_000 + run * 40 + NEXT.fetch_add(1, Ordering::Relaxed)
}

async fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let folder = tmp.path().join("shop");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    let d = Daemon::new(Config {
        socket: home.join("d.sock"),
        db: home.join("mellifer.db"),
        home,
        claude_bin: fake_claude(tmp.path()),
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
    // The fake one ends after one answer: it must not pass for a ready one.
    d.keep_ready(0, Duration::ZERO);
    phone::set_addresses(&d, here());
    let port = Some(own_port());
    d.db(|s| {
        s.set_phone_access(&PhoneAccess {
            port,
            ..Default::default()
        })
    })
    .unwrap();
    let project = chats::add_project(&d, &folder.to_string_lossy(), None)
        .await
        .unwrap()
        .id;
    Env { d, tmp, project }
}

/// An answer: its status, head and body.
struct Got {
    status: u16,
    head: String,
    body: String,
}

impl Got {
    fn header(&self, name: &str) -> &str {
        let n = format!("{name}: ");
        self.head
            .lines()
            .find_map(|l| l.strip_prefix(n.as_str()))
            .unwrap_or("")
    }
}

/// A phone's browser, as far as it matters.
#[derive(Clone)]
struct Browser {
    /// `127.0.0.1:7345`
    host: String,
    cookie: String,
    csrf: String,
    /// The phone's own address.
    from: IpAddr,
}

impl Browser {
    /// The same browser, copied to another device.
    #[cfg(not(target_os = "macos"))] // which has no 127.0.0.2
    fn at(&self, from: [u8; 4]) -> Browser {
        Browser {
            from: from.into(),
            ..self.clone()
        }
    }

    async fn connect(&self) -> std::io::Result<TcpStream> {
        let s = TcpSocket::new_v4()?;
        s.bind((self.from, 0).into())?;
        s.connect(self.host.parse().unwrap()).await
    }

    async fn raw(&self, request: &str) -> Got {
        let mut s = self.connect().await.unwrap();
        // It may be refused before it is all sent.
        let _ = s.write_all(request.as_bytes()).await;
        let mut all = Vec::new();
        let _ = s.read_to_end(&mut all).await;
        let all = String::from_utf8_lossy(&all).into_owned();
        let (head, body) = all.split_once("\r\n\r\n").unwrap_or((&all, ""));
        Got {
            status: head.get(9..12).and_then(|s| s.parse().ok()).unwrap_or(0),
            head: head.into(),
            body: body.into(),
        }
    }

    fn get_text(&self, path: &str, host: &str, more: &str) -> String {
        format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nCookie: {}\r\n{more}\r\n",
            self.cookie
        )
    }

    async fn get(&self, path: &str) -> Got {
        self.raw(&self.get_text(path, &self.host, "")).await
    }

    fn post_text(&self, path: &str, origin: &str, form: &str) -> String {
        let origin = match origin {
            "" => String::new(),
            o => format!("Origin: {o}\r\n"),
        };
        format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\nCookie: {}\r\nUser-Agent: Mozilla/5.0 (iPhone)\r\n\
             {origin}Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{form}",
            self.host,
            self.cookie,
            form.len()
        )
    }

    /// Who has the port, and for how long: for the message of a test that fails.
    async fn held(&self) -> String {
        let port = self.host.rsplit(':').next().unwrap();
        let mut all = format!("this is {}\n", std::process::id());
        for wait in [0, 100, 1000] {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            let mut c = std::process::Command::new("lsof");
            let out = c.args(["-nP", &format!("-iTCP:{port}")]).output();
            let out = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
            all += &format!("after {wait} ms: {}\n", out.unwrap_or_default());
        }
        all
    }

    /// Nobody answers from the start, and within a second nobody is there and
    /// it stays so. On a Mac a program that is being started has the port for
    /// a moment longer: the system accepts for it, and then resets.
    async fn is_gone(&self) -> bool {
        let until = Instant::now() + Duration::from_secs(1);
        let mut refused = 0;
        while refused < 3 {
            // WSL lets a connection to a closed port hang instead of refusing it.
            let there = tokio::time::timeout(Duration::from_secs(3), self.connect()).await;
            if let Ok(Ok(mut tcp)) = there {
                refused = 0;
                let ask = self.get_text("/", &self.host, "");
                let mut said = Vec::new();
                let _ = tcp.write_all(ask.as_bytes()).await;
                let end = tcp.read_to_end(&mut said);
                let _ = tokio::time::timeout(Duration::from_secs(2), end).await;
                if !said.is_empty() || Instant::now() > until {
                    println!("{}\n{}", String::from_utf8_lossy(&said), self.held().await);
                    return false;
                }
            } else {
                refused += 1;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        true
    }

    /// A form of ours, with its hidden fields.
    async fn post(&self, path: &str, form: &str) -> Got {
        let origin = format!("http://{}", self.host);
        let form = format!("k={}&{form}", self.csrf);
        self.raw(&self.post_text(path, &origin, &form)).await
    }
}

fn between<'a>(s: &'a str, a: &str, b: &str) -> &'a str {
    s.split_once(a)
        .and_then(|(_, r)| r.split_once(b))
        .map_or("", |x| x.0)
}

impl Env {
    async fn on(&self) -> Browser {
        let v = phone::turn_on(&self.d, "127.0.0.1").await.unwrap();
        let url = v.url.unwrap();
        Browser {
            host: url.strip_prefix("http://").unwrap().into(),
            cookie: String::new(),
            csrf: String::new(),
            from: [127, 0, 0, 1].into(),
        }
    }

    async fn paired(&self) -> Browser {
        let mut b = self.on().await;
        let code = phone::pair(&self.d).unwrap().code.unwrap().code;
        let got = b.post("/pair", &format!("c={code}")).await;
        assert_eq!(got.status, 303, "{}", got.body);
        b.cookie = between(&got.head, "Set-Cookie: ", ";").into();
        let new = b.get("/new").await;
        b.csrf = between(&new.body, "name=\"k\" value=\"", "\"").into();
        assert_eq!(b.csrf.len(), 64);
        b
    }

    /// What an agent said, `n` times.
    fn said(&self, id: i64, text: &str, n: usize) {
        let e = serde_json::json!({"type": "assistant", "message": {"role": "assistant",
            "content": [{"type": "text", "text": text}]}});
        let e = e.to_string();
        for _ in 0..n {
            self.d.db(|s| s.append_session_event(id, &e, 0.0)).unwrap();
        }
    }

    fn chat(&self, text: &str) -> Session {
        let (k, o) = (SessionKind::Claude, ChatOptions::default());
        chats::create(&self.d, self.project, k, o, text.into()).unwrap()
    }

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

    fn calls(&self) -> String {
        std::fs::read_to_string(self.tmp.path().join("args.log")).unwrap_or_default()
    }

    fn sessions(&self) -> Vec<Session> {
        self.d.db(|s| s.sessions()).unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_is_off_until_switched_on_and_ends_at_once() {
    let e = env().await;
    let v = phone::view(&e.d).unwrap();
    assert_eq!((v.on, v.url), (None, None));
    assert!(phone::pair(&e.d).is_err(), "no codes while it is off");
    // The service starting doesn't switch it on.
    phone::look(&e.d).await.unwrap();
    assert_eq!(phone::view(&e.d).unwrap().url, None);

    let b = e.paired().await;
    let s = e.chat("SLOW hello");
    let mut open = TcpStream::connect(&b.host).await.unwrap();
    let path = format!("/chat/{}", s.id);
    let ask = b.get_text(&path, &b.host, "");
    open.write_all(ask.as_bytes()).await.unwrap();
    let mut buf = [0u8; 64];
    open.read_exact(&mut buf).await.unwrap();

    let v = phone::turn_off(&e.d).await.unwrap();
    assert_eq!((v.on, v.url), (None, None));
    assert_eq!(v.phones.len(), 1, "a paired phone stays for the next time");
    // The open answer ended with it, long before the agent did.
    let mut rest = Vec::new();
    let end = tokio::time::timeout(Duration::from_millis(500), open.read_to_end(&mut rest)).await;
    assert!(end.is_ok(), "the connection is still open");
    assert_eq!(
        e.d.db(|x| x.session(s.id)).unwrap().state,
        SessionState::Working
    );
    assert!(b.is_gone().await);
    phone::look(&e.d).await.unwrap();
    assert!(b.is_gone().await, "it stays off");
    chats::stop(&e.d, s.id);
    e.settled(s.id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_listens_only_where_the_user_said() {
    let e = env().await;
    for no in ["0.0.0.0", "", "::", "8.8.8.8", "192.168.1.5", "127.0.0.2"] {
        assert!(phone::turn_on(&e.d, no).await.is_err(), "{no}");
    }
    assert_eq!(phone::view(&e.d).unwrap().on, None);
    let b = e.on().await;
    assert!(b.host.starts_with("127.0.0.1:"));
    // The same port again, so an icon on the home screen goes on working.
    let port = |e: &Env| e.d.db(|s| s.phone_access()).unwrap().port.unwrap();
    assert!(b.host.ends_with(&format!(":{}", port(&e))));
    phone::turn_off(&e.d).await.unwrap();
    assert!(b.host.ends_with(&format!(":{}", port(&e))));
    e.on().await;

    // Another network: off, and it stays off when the first one is back.
    phone::set_addresses(&e.d, Vec::new());
    phone::look(&e.d).await.unwrap();
    let v = phone::view(&e.d).unwrap();
    assert_eq!((v.on, v.url), (None, None));
    assert!(v.trouble.is_some());
    phone::set_addresses(&e.d, here());
    phone::look(&e.d).await.unwrap();
    assert_eq!(phone::view(&e.d).unwrap().url, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_comes_back_with_the_service() {
    let e = env().await;
    let b = e.paired().await;
    phone::hang_up(&e.d).await;
    assert!(b.is_gone().await);
    phone::look(&e.d).await.unwrap();
    assert_eq!(b.get("/").await.status, 200);

    // Something else took its port. It must not move: phones go on asking
    // there, and would be sent on by nobody.
    phone::hang_up(&e.d).await;
    assert!(b.is_gone().await);
    let other = TcpListener::bind(&b.host).await.unwrap();
    phone::look(&e.d).await.unwrap();
    let v = phone::view(&e.d).unwrap();
    assert_eq!((v.on, v.url), (Some(Way::Here), None));
    assert!(v.trouble.unwrap().contains("taken by another program"));
    drop(other);
    phone::look(&e.d).await.unwrap();
    let v = phone::view(&e.d).unwrap();
    assert_eq!(
        (v.url, v.trouble),
        (Some(format!("http://{}", b.host)), None)
    );
    assert_eq!(b.get("/").await.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_is_for_one_local_network_only() {
    let e = env().await;
    phone::set_addresses(&e.d, loopback(Way::Lan));
    phone::set_network(&e.d, None);
    let no = phone::turn_on(&e.d, "127.0.0.1").await;
    assert!(no.is_err(), "it could not be told from others later");
    assert_eq!(phone::view(&e.d).unwrap().on, None);

    phone::set_network(&e.d, Some("192.168.1.1 aa:aa"));
    let b = e.on().await;
    phone::look(&e.d).await.unwrap();
    assert!(!b.is_gone().await);

    // While the router can't be asked nobody is let in, also not after the
    // service was started again. It is on again when it is the same network.
    for restart in [false, true] {
        phone::set_network(&e.d, None);
        if restart {
            phone::hang_up(&e.d).await;
        }
        phone::look(&e.d).await.unwrap();
        let v = phone::view(&e.d).unwrap();
        assert_eq!((v.on, v.url), (Some(Way::Lan), None));
        assert!(v.trouble.is_some() && b.is_gone().await);
        phone::set_network(&e.d, Some("192.168.1.1 aa:aa"));
        phone::look(&e.d).await.unwrap();
        assert!(!b.is_gone().await);
    }

    // The same address in somebody else's network: off for good.
    phone::set_network(&e.d, Some("192.168.1.1 bb:bb"));
    phone::look(&e.d).await.unwrap();
    let v = phone::view(&e.d).unwrap();
    assert_eq!((v.on, v.url), (None, None));
    assert!(v.trouble.unwrap().contains("network changed"));
    assert!(b.is_gone().await);
    phone::set_network(&e.d, Some("192.168.1.1 aa:aa"));
    phone::look(&e.d).await.unwrap();
    assert!(b.is_gone().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn long_text_from_an_agent_holds_up_nothing() {
    let e = env().await;
    let b = e.paired().await;
    let s = e.chat("hello");
    e.settled(s.id).await;
    for part in ["`", "[", "https://@"] {
        e.said(s.id, &part.repeat(300 * 1024 / part.len()), 1);
    }
    let path = format!("/chat/{}", s.id);
    let began = Instant::now();
    let got = b.get(&path).await;
    let took = began.elapsed();
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(got.body.contains(&"[".repeat(300 * 1024)));

    // Switched off in the middle of much more than that.
    let much = "`a` **b** [c](https://d.example) ".repeat(1800);
    e.said(s.id, &much, 500);
    let mut open = b.connect().await.unwrap();
    let ask = b.get_text(&path, &b.host, "");
    open.write_all(ask.as_bytes()).await.unwrap();
    let mut buf = [0u8; 64];
    open.read_exact(&mut buf).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let began = Instant::now();
    phone::turn_off(&e.d).await.unwrap();
    let took = began.elapsed();
    assert!(took < Duration::from_millis(1000), "{took:?}");
    let mut rest = Vec::new();
    let _ = open.read_to_end(&mut rest).await;
    assert!(!rest.ends_with(b"0\r\n\r\n"), "it was done before");
}

#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copied_cookie_is_worth_nothing_elsewhere() {
    let e = env().await;
    let b = e.paired().await;
    let thief = b.at([127, 0, 0, 2]);
    assert_eq!(thief.get("/").await.status, 401);
    assert_eq!(thief.post("/new", "text=x").await.status, 401);
    assert_eq!(b.get("/").await.status, 200);
    // Nor when phones are let in another way.
    phone::hang_up(&e.d).await;
    e.d.db(|s| {
        let a = s.phone_access()?;
        s.set_phone_access(&PhoneAccess {
            way: Some(Way::Lan),
            network: "n".into(),
            ..a
        })
    })
    .unwrap();
    phone::set_addresses(&e.d, loopback(Way::Lan));
    phone::set_network(&e.d, Some("n"));
    phone::look(&e.d).await.unwrap();
    // Loopback is no address of a local network, so not a word.
    assert_eq!(b.get("/").await.status, 0);
}

#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_neighbour_cannot_spoil_the_code_or_take_all_places() {
    let e = env().await;
    let b = e.on().await;
    let code = phone::pair(&e.d).unwrap().code.unwrap().code;
    let form = format!("c={code}");
    let bad = b.at([127, 0, 0, 2]);
    for _ in 0..8 {
        assert_eq!(bad.post("/pair", "c=0000-0000").await.status, 403);
    }
    let got = bad.post("/pair", &form).await;
    assert_eq!(got.status, 403, "it has to wait, also with the right one");
    assert!(got.body.contains("Too many wrong codes"));
    let got = b.post("/pair", &form).await;
    assert_eq!(got.status, 303, "the code still works for the user");
    let mut phone = b.clone();
    phone.cookie = between(&got.head, "Set-Cookie: ", ";").into();
    assert_eq!(phone.get("/").await.status, 200);

    // Everybody together gets a hundred tries.
    phone::pair(&e.d).unwrap();
    for n in 0..20 {
        assert!(phone::view(&e.d).unwrap().code.is_some(), "{n}");
        for _ in 0..5 {
            b.at([127, 0, 1, n + 1]).post("/pair", "c=0").await;
        }
    }
    assert!(phone::view(&e.d).unwrap().code.is_none());

    // Strangers that hold connections, before and after a restart.
    for restart in [false, true] {
        if restart {
            phone::hang_up(&e.d).await;
            phone::look(&e.d).await.unwrap();
        }
        // The service lets go of a connection that is silent for ten seconds,
        // so a round that took longer (a busy computer) says nothing.
        let mut rounds = 0;
        let (stranger, mine) = loop {
            let begun = Instant::now();
            let mut held = Vec::new();
            for n in 1..=6 {
                for _ in 0..12 {
                    held.push(b.at([127, 0, 2, n]).connect().await.unwrap());
                }
            }
            // Taken in the order they came: those above are all in by now.
            let stranger = b.at([127, 0, 2, 9]).get("/pair").await.status;
            let mine = phone.get("/").await.status;
            if begun.elapsed() < Duration::from_secs(10) {
                break (stranger, mine);
            }
            rounds += 1;
            assert!(rounds < 20, "too slow to tell");
        };
        assert_eq!((stranger, mine), (0, 200), "restart: {restart}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_works_once_and_not_for_guessers() {
    let e = env().await;
    let b = e.on().await;
    // A link preview or a look at the page doesn't use it up.
    let v = phone::pair(&e.d).unwrap().code.unwrap();
    assert!(v.left <= 180 && v.url.starts_with(&format!("http://{}/pair?c=", b.host)));
    let path = v.url.split_once(&b.host).unwrap().1;
    let page = b.get(path).await;
    assert_eq!(page.status, 200);
    assert!(page.body.contains(&v.code.replace('-', "")));
    assert_eq!(page.header("Set-Cookie"), "");

    let form = format!("c={}", v.code.to_lowercase());
    let got = b.post("/pair", &form).await;
    assert_eq!((got.status, got.header("Location")), (303, "/"));
    let cookie = got.header("Set-Cookie");
    for has in ["HttpOnly", "SameSite=Strict", "Path=/"] {
        assert!(cookie.contains(has), "{cookie}");
    }
    assert_eq!(b.post("/pair", &form).await.status, 403, "only once");

    // The token itself is nowhere on this computer.
    let token = between(cookie, "=", ";");
    assert_eq!(token.len(), 64);
    let phones = e.d.db(|s| s.phones()).unwrap();
    assert_eq!((phones.len(), phones[0].name.as_str()), (1, "iPhone"));
    assert_ne!(phones[0].token_hash, token.as_bytes());
    assert!(!format!("{:?}", e.d.db(|s| s.audit(50)).unwrap()).contains(token));

    // Five wrong ones end the guessing from here, one of them the code above
    // that no longer worked.
    let right = phone::pair(&e.d).unwrap().code.unwrap().code;
    for _ in 0..4 {
        assert_eq!(b.post("/pair", "c=0000-0000").await.status, 403);
    }
    let got = b.post("/pair", &format!("c={right}")).await;
    assert_eq!(got.status, 403);
    assert!(got.body.contains("Too many wrong codes"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_else_gets_in() {
    let e = env().await;
    let b = e.paired().await;
    let s = e.chat("hello");
    e.settled(s.id).await;
    let path = format!("/chat/{}", s.id);
    assert_eq!(b.get(&path).await.status, 200);

    let mut stranger = b.clone();
    for cookie in [
        "",
        "mellifer_phone=",
        "mellifer_phone=0",
        &format!("mellifer_phone={}", "0".repeat(64)),
        &format!("other={}", between(&b.cookie, "=", "\0")),
    ] {
        stranger.cookie = cookie.into();
        for p in ["/", "/new", &path] {
            let got = stranger.get(p).await;
            assert_eq!(got.status, 401, "{cookie} {p}");
            assert!(!got.body.contains("hello") && !got.body.contains("shop"));
        }
        let got = stranger.post(&format!("{path}/send"), "text=x").await;
        assert_eq!(got.status, 401);
    }

    // Another page on this address planted some. The phone's own still counts.
    let mut planted = b.clone();
    let x = "mellifer_phone=x; ";
    for (more, status) in [(1, 200), (3, 200), (4, 401)] {
        planted.cookie = format!("{}{}", x.repeat(more), b.cookie);
        assert_eq!(planted.get("/").await.status, status, "{more}");
    }
    planted.cookie = format!("{}; mellifer_phone=x", b.cookie);
    assert_eq!(planted.get("/").await.status, 200);
    let got = planted.post("/new", "text=").await;
    assert_eq!(got.status, 303, "its forms work as well");

    // Removed: at once, also from a chat that is open.
    let slow = e.chat("SLOW one");
    let mut open = TcpStream::connect(&b.host).await.unwrap();
    let ask = b.get_text(&format!("/chat/{}", slow.id), &b.host, "");
    open.write_all(ask.as_bytes()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let id = phone::view(&e.d).unwrap().phones[0].id;
    assert!(phone::remove(&e.d, id).unwrap().phones.is_empty());
    let began = Instant::now();
    let mut rest = Vec::new();
    open.read_to_end(&mut rest).await.unwrap();
    assert!(began.elapsed() < Duration::from_millis(900));
    assert_eq!(b.get("/").await.status, 401);
    chats::stop(&e.d, slow.id);
    e.settled(slow.id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn other_sites_cannot_use_the_phone() {
    let e = env().await;
    let b = e.paired().await;
    let s = e.chat("hello");
    e.settled(s.id).await;
    let ours = format!("http://{}", b.host);

    // A name that was pointed at this address, and another port's page.
    let port = b.host.split_once(':').unwrap().1;
    for host in [
        "evil.example",
        "127.0.0.1",
        "localhost",
        &format!("evil.example:{port}"),
        "127.0.0.1:1",
    ] {
        assert_eq!(
            b.raw(&b.get_text("/", host, "")).await.status,
            403,
            "{host}"
        );
    }
    let twice = format!("Host: {}\r\n", b.host);
    assert_eq!(b.raw(&b.get_text("/", &b.host, &twice)).await.status, 400);
    let from = "Origin: http://evil.example\r\n";
    assert_eq!(b.raw(&b.get_text("/", &b.host, from)).await.status, 403);

    let path = format!("/chat/{}/send", s.id);
    let form = format!("k={}&at={}&text=evil", b.csrf, s.created_at);
    for origin in [
        "",
        "null",
        "http://evil.example",
        "http://127.0.0.1:1",
        &format!("https://{}", b.host),
    ] {
        let got = b.raw(&b.post_text(&path, origin, &form)).await;
        assert_eq!(got.status, 403, "{origin}");
        let got = b.raw(&b.post_text("/pair", origin, "c=0000-0000")).await;
        assert_eq!(got.status, 403, "{origin}");
    }
    // Right site, but not a form of ours.
    for k in ["", "k=&", "k=0&", &format!("k={}&", "0".repeat(64))] {
        let form = format!("{k}at={}&text=evil", s.created_at);
        assert_eq!(b.raw(&b.post_text(&path, &ours, &form)).await.status, 403);
    }
    let json = b
        .post_text(&path, &ours, &form)
        .replace("application/x-www-form-urlencoded", "text/plain");
    assert_eq!(b.raw(&json).await.status, 403);
    assert!(!e.calls().contains("evil"));
    // The same with everything right goes through.
    assert_eq!(b.raw(&b.post_text(&path, &ours, &form)).await.status, 303);
    e.settled(s.id).await;
    assert!(e.calls().contains("evil"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pages_have_no_scripts_and_agent_text_stays_text() {
    let e = env().await;
    let b = e.paired().await;
    let s = e.chat("<img src=x onerror=alert(1)> & \"me\"");
    e.settled(s.id).await;
    for path in ["/", "/new", "/nothing", &format!("/chat/{}", s.id), "/pair"] {
        let got = b.get(path).await;
        let policy = got.header("Content-Security-Policy");
        assert!(policy.starts_with("default-src 'none'"), "{path} {policy}");
        assert!(policy.contains("frame-ancestors 'none'"), "{path}");
        assert!(!policy.contains("script") && !policy.contains("unsafe"));
        assert_eq!(got.header("X-Content-Type-Options"), "nosniff");
        assert_eq!(got.header("Cache-Control"), "no-store");
        assert_eq!(got.header("Referrer-Policy"), "same-origin");
        let low = got.body.to_lowercase();
        assert!(
            !low.contains("<script") && !low.contains("<img src=x"),
            "{path}"
        );
        if got.status == 200 {
            assert!(policy.contains("form-action 'self'"), "{path}");
            let nonce = between(policy, "'nonce-", "'");
            assert_eq!(nonce.len(), 32);
            assert_eq!(
                low.matches("<style").count(),
                low.matches(&format!("<style nonce=\"{nonce}\"")).count()
            );
        }
    }
    let chat = b.get(&format!("/chat/{}", s.id)).await.body;
    assert!(chat.contains("&lt;script&gt;alert(1)&lt;/script&gt; <b>done</b>"));
    assert!(chat.contains("&lt;img src=x onerror=alert(1)&gt; &amp; &quot;me&quot;"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_is_read_while_it_is_written() {
    let e = env().await;
    let b = e.paired().await;
    let got = b
        .post(
            "/new",
            &format!("project={}&agent=claude&text=SLOW+one", e.project),
        )
        .await;
    assert_eq!(got.status, 303);
    let path = got.header("Location").to_string();
    let s = e.sessions().pop().unwrap();
    assert_eq!(path, format!("/chat/{}", s.id));
    assert_eq!(
        (s.state, s.kind),
        (SessionState::Working, SessionKind::Claude)
    );

    let mut open = TcpStream::connect(&b.host).await.unwrap();
    open.write_all(b.get_text(&path, &b.host, "").as_bytes())
        .await
        .unwrap();
    let mut all = String::new();
    let mut early = false;
    let mut buf = [0u8; 4096];
    loop {
        let n = open.read(&mut buf).await.unwrap();
        if n == 0 {
            break;
        }
        all.push_str(&String::from_utf8_lossy(&buf[..n]));
        let working = e.d.db(|x| x.session(s.id)).unwrap().state == SessionState::Working;
        early |= working && all.contains("&lt;script&gt;alert(1)") && !all.contains("<b>done</b>");
    }
    assert!(early, "the first piece came while the agent was writing");
    assert!(all.contains("Working") && all.contains("aria-label=\"Stop\""));
    assert!(all.contains(".v2{display:none}"), "the pieces give way");
    assert!(all.contains("<b>done</b>") && all.ends_with("0\r\n\r\n"));
    // It was looked at.
    assert!(e.d.db(|x| x.unread()).unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_sends_stops_and_gets_its_words_back() {
    let e = env().await;
    let b = e.paired().await;
    // Long enough that it still answers when the stop comes, also on a busy
    // computer: once it is done, what waited is sent.
    let s = e.chat("LONG hello");
    let (send, stop) = (
        format!("/chat/{}/send", s.id),
        format!("/chat/{}/stop", s.id),
    );
    let at = format!("at={}", s.created_at);
    assert_eq!(
        b.post(&send, &format!("{at}&text=and+%3Cthis%3E"))
            .await
            .status,
        303
    );
    assert_eq!(chats::feed(&e.d, s.id, 0, 9).unwrap().waiting.len(), 1);
    assert_eq!(b.post(&stop, &at).await.status, 303);
    e.settled(s.id).await;
    let page = b.get(&format!("/chat/{}", s.id)).await.body;
    assert!(
        page.contains(">and &lt;this&gt;</textarea>"),
        "what waited is back"
    );
    let page = b.get(&format!("/chat/{}", s.id)).await.body;
    assert!(!page.contains("this&gt;</textarea>"), "once");
    assert!(!e.calls().contains("this"));

    // A form of a chat that was deleted doesn't reach the one with its id now.
    assert_eq!(b.post(&send, "at=1&text=old").await.status, 404);
    assert_eq!(b.post(&send, "text=old").await.status, 404);
    assert!(!e.calls().contains("old"));
    // Too long: refused, and nothing is lost.
    let long = "x".repeat(50_001);
    assert_eq!(
        b.post(&send, &format!("{at}&text={long}")).await.status,
        303
    );
    let page = b.get(&format!("/chat/{}", s.id)).await.body;
    assert!(page.contains("too long") && page.contains(&long));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_cannot_change_how_agents_run_or_reach_anything_else() {
    let e = env().await;
    let b = e.paired().await;
    // A chat that only plans goes on only planning.
    let plan = ChatOptions {
        mode: ChatMode::Plan,
        ..Default::default()
    };
    let s = chats::create(
        &e.d,
        e.project,
        SessionKind::Claude,
        plan.clone(),
        "plan".into(),
    )
    .unwrap();
    e.settled(s.id).await;
    let more =
        "mode=edit&model=x&permission_mode=bypassPermissions&attachments=C%3A%5Csecret&now=true";
    let form = format!("at={}&text=go&{more}", s.created_at);
    b.post(&format!("/chat/{}/send", s.id), &form).await;
    assert_eq!(e.settled(s.id).await.options, plan);
    let calls = e.calls();
    assert_eq!(
        calls.matches("--permission-mode plan").count(),
        2,
        "{calls}"
    );
    assert!(!calls.contains("secret") && !calls.contains("bypass"));

    // A new one is like every new chat, and never a terminal.
    let form = format!("project={}&agent=terminal&text=hi&{more}", e.project);
    b.post("/new", &form).await;
    let new = e.sessions().pop().unwrap();
    assert_eq!(
        (new.kind, new.options),
        (SessionKind::Claude, ChatOptions::default())
    );
    e.settled(new.id).await;

    // "Asks first" for new chats counts here too, and is said.
    let set = e.d.config().home.join("app-settings.json");
    std::fs::write(&set, r#"{"new_chat_mode": "ask"}"#).unwrap();
    assert!(b.get("/new").await.body.contains("Asks you before it"));
    b.post("/new", &form).await;
    let new = e.sessions().pop().unwrap();
    assert_eq!(new.options.mode, ChatMode::Ask);
    let page = b.get(&format!("/chat/{}", new.id)).await.body;
    assert!(page.contains("· Asks first</small>"));
    e.settled(new.id).await;
    // Where codex can't, that is said, and it isn't let loose.
    e.d.codex_waits(false);
    assert!(!b.get("/new").await.body.contains("Plan only"));
    e.d.codex_waits(true);
    assert!(b.get("/new").await.body.contains("ask first on Windows"));
    b.post("/new", &form.replace("terminal", "codex")).await;
    let new = e.sessions().pop().unwrap();
    assert_eq!(new.kind, SessionKind::Codex);
    let page = b.get(&format!("/chat/{}", new.id)).await.body;
    assert!(page.contains("· Plan only</small>"));
    std::fs::remove_file(set).unwrap();
    let term = chats::create(
        &e.d,
        e.project,
        SessionKind::Terminal,
        ChatOptions::default(),
        ChatMessage::default(),
    )
    .unwrap();
    assert_eq!(b.get(&format!("/chat/{}", term.id)).await.status, 404);

    let before = e.sessions().len();
    let id = s.id;
    let at = format!("at={}", s.created_at);
    for path in [
        "/chat/1/update",
        "/chat/1/move",
        "/chat/1/remove",
        "/chat/1/run",
        "/settings",
        "/boxes",
        "/phone",
        "/rpc",
        "/commands",
        "/schedules",
        "/chat/1/send/",
        "/project/add",
    ] {
        let got = b.post(&path.replace('1', &id.to_string()), &at).await;
        assert_eq!(got.status, 404, "{path}");
    }
    for path in [
        "/../../Cargo.toml",
        "/inter-400.ttf/..",
        "/%2e%2e/home/mellifer.db",
        "/home/mellifer.db",
        "//etc/passwd",
        "/C:/Windows/win.ini",
        "/app-settings.json",
    ] {
        assert_eq!(b.get(path).await.status, 404, "{path}");
    }
    for m in ["PUT", "DELETE", "HEAD", "OPTIONS", "CONNECT"] {
        let ask = b.get_text("/", &b.host, "").replacen("GET", m, 1);
        assert_eq!(b.raw(&ask).await.status, 405, "{m}");
    }
    assert_eq!(e.sessions().len(), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sizes_and_connections_have_limits() {
    let e = env().await;
    let b = e.paired().await;
    let big = format!("X: {}\r\n", "x".repeat(17 * 1024));
    // Refused, or cut off while it was still sending.
    let got = b.raw(&b.get_text("/", &b.host, &big)).await.status;
    assert!(matches!(got, 431 | 0), "{got}");
    let head = |length: &str| format!("POST /new HTTP/1.1\r\nHost: {}\r\n{length}\r\n\r\n", b.host);
    assert_eq!(b.raw(&head("Content-Length: 300000")).await.status, 413);
    assert_eq!(
        b.raw(&head("Content-Length: 99999999999999999999"))
            .await
            .status,
        400
    );
    assert_eq!(b.raw(&head("Transfer-Encoding: chunked")).await.status, 400);
    assert_eq!(
        b.raw(&head("Content-Length: 0\r\nContent-Length: 5"))
            .await
            .status,
        400
    );
    // A second request in the same breath.
    let two = b.get_text("/", &b.host, "") + &b.get_text("/new", &b.host, "");
    assert_eq!(b.raw(&two).await.status, 400);

    // The last one counts until it is closed, which takes up to half a second.
    tokio::time::sleep(Duration::from_millis(700)).await;
    // Sixteen from one address that say nothing; the next is turned away.
    let mut held = Vec::new();
    for _ in 0..16 {
        held.push(TcpStream::connect(&b.host).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(b.get("/").await.status, 0);
    held.clear();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(b.get("/").await.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_list_shows_what_waits_and_the_users_colour() {
    let e = env().await;
    let b = e.paired().await;
    let set = e.d.config().home.join("app-settings.json");
    std::fs::write(&set, r##"{"accent": "#4C9AFF"}"##).unwrap();
    let s = e.chat("hello there");
    e.settled(s.id).await;
    let home = b.get("/").await.body;
    assert!(home.contains("--accent:#4c9aff"));
    assert!(home.contains("hello there") && home.contains("shop"));
    assert!(
        home.contains("dot unread"),
        "answered, and not looked at yet"
    );
    // A settings file can't put anything else in the page.
    std::fs::write(&set, r##"{"accent": "#}</sty"}"##).unwrap();
    assert!(b.get("/").await.body.contains("--accent:#f5a524"));
    for (path, kind) in [
        ("/manifest.webmanifest", "application/manifest+json"),
        ("/icon-180.png", "image/png"),
        ("/inter-400.ttf", "font/ttf"),
    ] {
        let got = b.get(path).await;
        assert_eq!((got.status, got.header("Content-Type")), (200, kind));
    }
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
