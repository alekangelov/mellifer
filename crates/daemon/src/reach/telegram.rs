//! The user's own Telegram bot. This computer asks Telegram for messages, so
//! no port is open. One account is listened to, in its private chat with the
//! bot; to everybody else the bot is silent.
//!
//! The key is part of every address, so no error of the HTTP library is ever
//! shown or logged.

use std::time::{Duration, Instant};

use mellifer_core::phone::read_code;
use mellifer_core::reach::{self as rules, News, Settings, Telegram, User, Way, What};
use mellifer_core::{Id, SessionState};
use serde_json::{Value, json};

use super::{
    Button, CODE_LIVES, CODE_TRIES, Carrier, Code, Does, Fail, Key, Letter, Names, Sealed, Sending,
    asked, bad, begin, gate, http, key, last_words, letter, now, post, save_key, settings, so_now,
    store, tell_changed,
};
use crate::{Daemon, Result, acp, chats};

const TELEGRAM: &str = "https://api.telegram.org";
/// Another one, for trying it out. Only on this computer: it gets the key.
const AT_ENV: &str = "MELLIFER_TELEGRAM_API";
/// How long Telegram holds a question for messages open, in seconds.
const POLL: u64 = 50;
/// Telegram takes 4096 UTF-16 units.
const MAX: usize = 4000;
const MAX_ANSWER: usize = 4 * 1024 * 1024;
/// Older messages came while the computer was off, and may be meant for
/// something that is long over.
const OLD: i64 = 3600;
const OLD_STOP: i64 = 120;
const OLD_BUTTON: i64 = 3 * 86_400;
/// Chats to choose from.
const CHOICE: usize = 6;
const LISTED: usize = 10;
/// Things that need the user, each as a message of its own.
const NEEDS: usize = 5;

pub(super) struct Bot {
    http: reqwest::Client,
    at: String,
    key: Key,
    to: i64,
}

fn address(d: &Daemon) -> String {
    if let Some(at) = &now(d).telegram_at {
        return at.clone();
    }
    let here = std::env::var(AT_ENV).ok();
    here.filter(|a| {
        let port = a.strip_prefix("http://127.0.0.1:");
        port.is_some_and(|p| p.parse::<u16>().is_ok())
    })
    .unwrap_or_else(|| TELEGRAM.into())
}

impl Bot {
    pub fn new(d: &Daemon) -> Result<Bot> {
        let key = key(d, Way::Telegram).filter(|k| rules::bot_key(&k.0).is_some());
        Bot::with(
            d,
            key.ok_or_else(|| bad("The bot's key is gone. Set it up again."))?,
        )
    }

    fn with(d: &Daemon, key: Key) -> Result<Bot> {
        Ok(Bot {
            http: http(Duration::from_secs(POLL + 15))?,
            at: address(d),
            key,
            to: 0,
        })
    }

    pub fn to(self, to: i64) -> Bot {
        Bot { to, ..self }
    }

    async fn call(&self, method: &str, p: Value) -> std::result::Result<Value, Fail> {
        let url = format!("{}/bot{}/{method}", self.at, self.key.0);
        let r = self
            .http
            .post(url)
            .header("content-type", "application/json")
            .body(p.to_string());
        let mut r = r.send().await.map_err(|e| match e.is_connect() {
            true => Fail::NotSent,
            false => Fail::Unsure,
        })?;
        let status = r.status().as_u16();
        let mut all = Vec::new();
        while let Some(c) = r.chunk().await.map_err(|_| Fail::Unsure)? {
            all.extend_from_slice(&c);
            if all.len() > MAX_ANSWER {
                return Err(Fail::Unsure);
            }
        }
        let mut v: Value = serde_json::from_slice(&all).unwrap_or_default();
        if status == 200 && v["ok"] == true {
            return Ok(v["result"].take());
        }
        let why = rules::line(v["description"].as_str().unwrap_or("no reason given"));
        Err(match status {
            429 => {
                let s = v["parameters"]["retry_after"].as_u64().unwrap_or(30);
                Fail::Slow(Duration::from_secs(s.clamp(1, 86_400)))
            }
            401 | 404 => Fail::Refused(
                "Telegram doesn't know this key (any more). Cut it off and set it up again.".into(),
            ),
            403 => Fail::Refused(
                "The bot may not write to you. Open it in Telegram and tap Start.".into(),
            ),
            409 => Fail::Refused(CONFLICT.into()),
            400 if why.contains("chat not found") => {
                Fail::Refused("The bot may not write to you. Open it and tap Start.".into())
            }
            400..=499 => Fail::Bad(format!("Telegram said no: {why}")),
            // A server on the way gave up; the message may have got through.
            _ => Fail::Unsure,
        })
    }

    async fn write(&self, l: &Sealed) -> std::result::Result<i64, Fail> {
        let units = |s: &str| s.encode_utf16().count();
        let (title, code) = (&l.letter.title, l.letter.code.as_deref().unwrap_or(""));
        let mut text = l.letter.text.clone();
        let mut max = text.chars().count();
        while units(title) + units(&text) + units(code) + 4 > MAX && max > 0 {
            max = max * 9 / 10;
            text = rules::lines(&text, max);
        }
        let mut all = title.clone();
        let mut marks = vec![json!({"type": "bold", "offset": 0, "length": units(title)})];
        if !text.is_empty() {
            all += &format!("\n{text}");
        }
        if !code.is_empty() {
            all += "\n\n";
            marks.push(json!({"type": "pre", "offset": units(&all), "length": units(code)}));
            all += code;
        }
        let mut p = json!({
            "chat_id": self.to,
            "text": all,
            "entities": marks,
            // Telegram would open every address in it.
            "link_preview_options": {"is_disabled": true},
            "disable_notification": !l.letter.loud,
        });
        let rows: Vec<Vec<Value>> = l
            .buttons
            .iter()
            .filter(|r| !r.is_empty())
            .map(|r| {
                r.iter()
                    .map(|(t, token)| json!({"text": t, "callback_data": token}))
                    .collect()
            })
            .collect();
        if !rows.is_empty() {
            p["reply_markup"] = json!({"inline_keyboard": rows});
        }
        if let Some(m) = l.letter.answers {
            p["reply_parameters"] = json!({"message_id": m, "allow_sending_without_reply": true});
        }
        let r = self.call("sendMessage", p).await?;
        r["message_id"].as_i64().ok_or(Fail::Unsure)
    }
}

const CONFLICT: &str = "Another program reads this bot's messages. If that isn't yours, somebody \
                        has the bot's key: cut it off here and send /revoke to BotFather.";

impl Carrier for Bot {
    fn send<'a>(&'a self, l: &'a Sealed) -> Sending<'a> {
        Box::pin(self.write(l))
    }

    /// Telegram wants no more than one a second in a chat.
    fn pause(&self) -> Duration {
        Duration::from_millis(1100)
    }
}

// ---- setting it up ----

pub(super) async fn set_key(d: &Daemon, typed: &str) -> Result<()> {
    let key = rules::bot_key(typed).ok_or_else(|| {
        bad("That is not a bot's key. It looks like 123456789:AAF… and is in BotFather's answer.")
    })?;
    let paired = |s: &Settings| s.telegram.as_ref().is_some_and(|t| t.user.is_some());
    if paired(&settings(d)?) {
        return Err(bad("Cut the bot off first that is there now."));
    }
    let bot = Bot::with(d, Key(key.into()))?;
    let failed = |f: Fail| match f {
        Fail::Refused(_) => bad("Telegram doesn't know this key. Copy the whole of it."),
        f => bad(f.words(Way::Telegram)),
    };
    let me = bot.call("getMe", json!({})).await.map_err(failed)?;
    let name = me["username"].as_str().unwrap_or("").to_string();
    // It becomes part of an address.
    if name.len() < 3 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(bad("Telegram said nothing about this bot."));
    }
    let hook = bot
        .call("getWebhookInfo", json!({}))
        .await
        .map_err(failed)?;
    if hook["url"].as_str().is_some_and(|u| !u.is_empty()) {
        return Err(bad(
            "Another program uses this bot already. Make a new one with /newbot.",
        ));
    }
    {
        let _gate = gate(d);
        let mut s = settings(d)?;
        if paired(&s) {
            return Err(bad("Cut the bot off first that is there now."));
        }
        // Nothing that was meant for another bot counts.
        d.db(|x| x.cut_off(Way::Telegram, &s))?;
        save_key(d, Way::Telegram, key)?;
        s.telegram = Some(Telegram {
            bot: name,
            user: None,
            content: false,
            commands: true,
        });
        now(d).trouble.remove(&Way::Telegram);
        store(d, s)?;
    }
    new_code(d)
}

pub(super) fn new_code(d: &Daemon) -> Result<()> {
    let s = settings(d)?;
    match s.telegram {
        None => return Err(bad("Paste the bot's key first.")),
        Some(t) if t.user.is_some() => return Err(bad("It is paired already.")),
        _ => {}
    }
    now(d).code = Some(Code {
        code: super::new_code()?,
        until: Instant::now() + CODE_LIVES,
        tries: 0,
    });
    tell_changed(d);
    Ok(())
}

// ---- what comes in ----

/// What is to be done after a message was acted on.
#[derive(Default)]
struct Out {
    /// The button that was pressed, and what to say to it.
    toast: Option<(String, String)>,
    /// A message whose buttons are used up.
    strip: Option<i64>,
    letters: Vec<Letter>,
    paired: bool,
}

impl Out {
    fn say(title: &str, text: &str) -> Out {
        Out {
            letters: vec![quiet(title, text)],
            ..Out::default()
        }
    }
}

/// An answer to somebody who is looking at the chat right now.
fn quiet(title: &str, text: &str) -> Letter {
    Letter {
        title: title.into(),
        text: text.into(),
        ..Letter::default()
    }
}

pub(super) async fn listen(d: Daemon) {
    let mut changed = d.inner.reach.changed.subscribe();
    // A message was being acted on when the last service ended.
    let broken = d.db(|s| s.end_update()).unwrap_or(false);
    if broken && settings(&d).is_ok_and(|s| s.ways().contains(&Way::Telegram)) {
        let l = quiet(
            "Mellifer was started again while it worked on your last message.",
            "Look at the chat before you send it once more.",
        );
        say(&d, l).await;
    }
    let (mut failed, mut conflicts) = (0u32, 0u32);
    loop {
        changed.mark_unchanged();
        let Some(wait) = listening(&d) else {
            let _ = changed.changed().await;
            continue;
        };
        let got = tokio::select! {
            g = poll(&d, wait) => g,
            // Switched off: whatever is on its way counts for nothing.
            _ = changed.changed() => continue,
        };
        let f = match got {
            Ok(all) => {
                if failed > 0 {
                    d.inner.reach.back.send_modify(|n| *n += 1);
                }
                (failed, conflicts) = (0, 0);
                for u in &all {
                    act(&d, u).await;
                }
                continue;
            }
            Err(f) => f,
        };
        failed += 1;
        // One that we broke off ourselves is still open there for a moment.
        let conflict = f == Fail::Refused(CONFLICT.into());
        conflicts = if conflict { conflicts + 1 } else { 0 };
        if !conflict || conflicts > 2 {
            let mut n = now(&d);
            n.trouble.insert(Way::Telegram, f.words(Way::Telegram));
        }
        let wait = match f {
            Fail::Slow(t) => t,
            Fail::Refused(_) if !conflict => Duration::from_secs(60),
            _ => Duration::from_secs(1 << failed.min(5)),
        };
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = changed.changed() => {}
        }
    }
}

/// For how many seconds to ask, if there is somebody to listen to.
fn listening(d: &Daemon) -> Option<u64> {
    let t = settings(d).ok()?.telegram?;
    if t.user.is_some() {
        return Some(POLL);
    }
    let left = now(d)
        .code
        .as_ref()?
        .until
        .checked_duration_since(Instant::now());
    match left {
        Some(l) => Some(l.as_secs().clamp(1, POLL)),
        None => {
            now(d).code = None;
            None
        }
    }
}

async fn poll(d: &Daemon, wait: u64) -> std::result::Result<Vec<Value>, Fail> {
    let refused = |e: crate::Error| Fail::Refused(e.to_string());
    let from = d.db(|s| s.reach_read_to()).map_err(refused)?;
    let bot = Bot::new(d).map_err(refused)?;
    let p = json!({
        "offset": from, "timeout": wait, "limit": 20,
        // No edits, no groups' news, nothing else.
        "allowed_updates": ["message", "callback_query"],
    });
    let mut got = bot.call("getUpdates", p).await?;
    let paired = settings(d).is_ok_and(|s| s.ways().contains(&Way::Telegram));
    if paired {
        now(d).trouble.remove(&Way::Telegram);
    }
    Ok(got.as_array_mut().map(std::mem::take).unwrap_or_default())
}

async fn act(d: &Daemon, u: &Value) {
    let out = take(d, u);
    let out = out.unwrap_or_else(|e| Out::say("That didn't work.", &rules::line(&e.to_string())));
    let Ok(bot) = Bot::new(d) else { return };
    if let Some((id, text)) = &out.toast {
        let p = json!({"callback_query_id": id, "text": text});
        let _ = bot.call("answerCallbackQuery", p).await;
    }
    let user = settings(d).ok().and_then(|s| s.telegram?.user);
    let Some(user) = user else { return };
    if let Some(m) = out.strip {
        let p = json!({"chat_id": user.id, "message_id": m,
            "reply_markup": {"inline_keyboard": []}});
        let _ = bot.call("editMessageReplyMarkup", p).await;
    }
    if out.paired {
        // Shown to this account only: others learn nothing about the bot.
        let c = |command: &str, description: &str| json!({"command": command, "description": description});
        let p = json!({"scope": {"type": "chat", "chat_id": user.id}, "commands": [
            c("needs", "What needs me"), c("chats", "My chats"), c("stop", "Stop an answer"),
            c("help", "What I can write here")]});
        let _ = bot.call("setMyCommands", p).await;
    }
    for l in out.letters {
        say(d, l).await;
    }
}

/// Tell the user now, whatever the hour: they just wrote.
async fn say(d: &Daemon, l: Letter) {
    for n in 0..4 {
        match post(d, Way::Telegram, l.clone()).await {
            Err(Fail::NotSent) => tokio::time::sleep(Duration::from_secs(1 << n)).await,
            Err(Fail::Slow(t)) if t.as_secs() < 60 => tokio::time::sleep(t).await,
            _ => return,
        }
    }
}

/// Check who sent it, and do it. Under one lock, so that nothing happens after
/// it was cut off.
fn take(d: &Daemon, u: &Value) -> Result<Out> {
    let _gate = gate(d);
    let set = settings(d)?;
    let (Some(t), Some(id)) = (set.telegram.clone(), u["update_id"].as_i64()) else {
        return Ok(Out::default());
    };
    // Never twice, also when the service ends in the middle of it.
    let new = d.db(|s| {
        let new = id >= s.reach_read_to()?;
        if new {
            s.begin_update(id)?;
        }
        Ok(new)
    })?;
    if !new {
        return Ok(Out::default());
    }
    let out = from_whom(d, set, &t, u);
    d.db(|s| s.end_update())?;
    out
}

fn from_whom(d: &Daemon, set: Settings, t: &Telegram, u: &Value) -> Result<Out> {
    let press = &u["callback_query"];
    let message = if press.is_object() {
        &press["message"]
    } else {
        &u["message"]
    };
    let from = if press.is_object() {
        &press["from"]
    } else {
        &message["from"]
    };
    let (Some(who), Some(chat)) = (from["id"].as_i64(), message["chat"]["id"].as_i64()) else {
        return Ok(Out::default());
    };
    let private = message["chat"]["type"] == "private" && who == chat && from["is_bot"] != true;
    if !private || who <= 0 {
        return Ok(Out::default());
    }
    let own = message.get("sender_chat").is_none() && message.get("via_bot").is_none();
    // Somebody else's words, or other words than those that were sent.
    let theirs = message.as_object().is_some_and(|m| {
        m.keys()
            .any(|k| k.starts_with("forward_") || k == "edit_date")
    });
    match (&t.user, press.is_object()) {
        (Some(user), _) if user.id != who => Ok(Out::default()),
        (None, true) => Ok(Out::default()),
        (Some(_), true) => pressed(d, &set, press, message),
        (_, false) if !own || theirs || message.get("is_automatic_forward").is_some() => {
            Ok(Out::default())
        }
        (None, false) => pair(d, set, who, from, message),
        (Some(_), false) => written(d, &set, message),
    }
}

fn pair(d: &Daemon, mut set: Settings, who: i64, from: &Value, m: &Value) -> Result<Out> {
    let text = m["text"].as_str().unwrap_or("").trim();
    let typed = text.strip_prefix("/start").unwrap_or(text);
    let typed = read_code(typed).unwrap_or_default();
    {
        let mut n = now(d);
        let Some(c) = &mut n.code else {
            return Ok(Out::default());
        };
        use subtle::ConstantTimeEq;
        let right: bool = c.code.as_bytes().ct_eq(typed.as_bytes()).into();
        if c.until <= Instant::now() || !right {
            // "/start" alone is what everybody's first tap sends.
            c.tries += u32::from(text != "/start");
            if c.tries >= CODE_TRIES || c.until <= Instant::now() {
                n.code = None;
            }
            return Ok(Out::default());
        }
        n.code = None;
    }
    let name = |k: &str| from[k].as_str().unwrap_or("");
    let mut called = rules::line(&format!("{} {}", name("first_name"), name("last_name")));
    if !name("username").is_empty() {
        called = rules::line(&format!("{called} (@{})", name("username")));
    }
    begin(d, &set)?;
    if let Some(t) = &mut set.telegram {
        t.user = Some(User {
            id: who,
            name: called.clone(),
        });
    }
    store(d, set)?;
    d.db(|s| {
        s.add_audit(&format!(
            "Messages through Telegram switched on for {called}"
        ))
    })?;
    let mut out = Out::say("Paired with your computer.", HELP);
    out.paired = true;
    Ok(out)
}

const HELP: &str = "You hear from me when an agent is done, stops or needs you.\n\
    • Reply to a message to go on with that chat.\n\
    • Reply \"stop\" to stop it.\n\
    • Write \"what needs me\" or \"chats\" at any time.";

fn written(d: &Daemon, set: &Settings, m: &Value) -> Result<Out> {
    let (Some(text), Some(id)) = (m["text"].as_str(), m["message_id"].as_i64()) else {
        return Ok(Out::say("I can only read text.", ""));
    };
    let text = text.trim();
    let age = mellifer_store::now() - m["date"].as_i64().unwrap_or(0);
    let word = text.trim_end_matches(['?', '!', '.']).to_lowercase();
    let word = match word.strip_prefix('/') {
        Some(w) => w.split('@').next().unwrap_or(w),
        None => word.as_str(),
    };
    let late = |min: i64| {
        let mut l = quiet(
            "This came too late, so nothing was done.",
            "Your computer was off or not online. Send it again if you still want it.",
        );
        l.answers = Some(id);
        (age > min).then(|| Out {
            letters: vec![l],
            ..Out::default()
        })
    };
    let reply = m["reply_to_message"]["message_id"].as_i64();
    if let Some(chat) = reply
        .map(|r| d.db(|s| s.reply_to(r)))
        .transpose()?
        .flatten()
    {
        if word == "stop" {
            return late(OLD_STOP).map_or_else(|| stop(d, chat), Ok);
        }
        return late(OLD).map_or_else(|| send(d, chat, text), Ok);
    }
    match word {
        "start" | "help" => Ok(Out::say("What you can do here", HELP)),
        "needs" | "what needs me" => needs(d, set),
        "chats" | "list" => list(d, set),
        "stop" => late(OLD_STOP).map_or_else(|| stop_which(d, set), Ok),
        _ if text.starts_with('/') => Ok(Out::say("I don't know that word.", HELP)),
        _ => late(OLD).map_or_else(|| which(d, set, text), Ok),
    }
}

/// `shop, Claude`, and its name if that may be sent.
fn called(set: &Settings, n: &News) -> String {
    let name = if set.content(Way::Telegram) {
        format!(": {}", n.title)
    } else {
        String::new()
    };
    rules::line(&format!("{}, {}{name}", n.place, n.agent))
}

/// The user's chats, the last used first, and whether each works.
fn all_chats(d: &Daemon) -> Result<Vec<(News, bool, i64)>> {
    let names = Names::new(d)?;
    let mut all: Vec<_> = names
        .0
        .values()
        .filter_map(|(s, _)| {
            let n = names.news(s.id, What::Done, |_| String::new())?;
            Some((n, s.state == SessionState::Working, s.updated_at))
        })
        .collect();
    all.sort_by_key(|x| std::cmp::Reverse((x.2, x.0.chat)));
    Ok(all)
}

/// The chat, unless its number belongs to a newer one by now.
fn there(d: &Daemon, chat: (Id, i64)) -> Result<bool> {
    let all = d.db(|s| s.sessions())?;
    Ok(all
        .iter()
        .any(|s| s.id == chat.0 && s.created_at == chat.1 && s.kind.is_chat()))
}

const GONE: &str = "That chat isn't there any more.";

fn stop_button(d: &Daemon, chat: (Id, i64)) -> Result<Button> {
    let end = d.db(|s| s.last_end(chat.0))?;
    Ok(Button {
        label: "Stop".into(),
        does: Does::Stop { end },
        chat: Some(chat),
    })
}

fn send(d: &Daemon, chat: (Id, i64), text: &str) -> Result<Out> {
    if !there(d, chat)? {
        return Ok(Out::say(GONE, ""));
    }
    let busy = d.db(|s| s.session(chat.0))?.state == SessionState::Working;
    chats::send(d, chat.0, text, false)?;
    let mut l = quiet(
        "Sent.",
        if busy {
            "The agent gets it when it is done with what it does now."
        } else {
            ""
        },
    );
    l.chat = Some(chat);
    l.buttons = vec![vec![stop_button(d, chat)?]];
    Ok(Out {
        letters: vec![l],
        ..Out::default()
    })
}

fn stop(d: &Daemon, chat: (Id, i64)) -> Result<Out> {
    if !there(d, chat)? {
        return Ok(Out::say(GONE, ""));
    }
    if d.db(|s| s.session(chat.0))?.state != SessionState::Working {
        return Ok(Out::say("It isn't working.", ""));
    }
    let waiting = chats::stop(d, chat.0).len();
    let mut l = quiet("Stopped.", "");
    if waiting > 0 {
        l.text = "What you sent after that was dropped, too.".into();
    }
    l.chat = Some(chat);
    Ok(Out {
        letters: vec![l],
        ..Out::default()
    })
}

fn stop_which(d: &Daemon, set: &Settings) -> Result<Out> {
    let mut all = all_chats(d)?;
    all.retain(|x| x.1);
    let chat = |x: &(News, bool, i64)| x.0.chat.unwrap_or_default();
    match all.as_slice() {
        [] => Ok(Out::say("No agent is working.", "")),
        [one] => stop(d, chat(one)),
        many => {
            let mut l = quiet("Which one?", "");
            for x in many.iter().take(CHOICE) {
                let mut b = stop_button(d, chat(x))?;
                b.label = called(set, &x.0);
                l.buttons.push(vec![b]);
            }
            Ok(Out {
                letters: vec![l],
                ..Out::default()
            })
        }
    }
}

/// Words that belong to no message. Never a guess: an agent would act on it.
fn which(d: &Daemon, set: &Settings, text: &str) -> Result<Out> {
    let all = all_chats(d)?;
    if all.is_empty() {
        return Ok(Out::say(
            "There is no chat yet.",
            "Start one at your computer.",
        ));
    }
    let mut l = quiet("Which chat is that for?", "");
    for (n, ..) in all.iter().take(CHOICE) {
        l.buttons.push(vec![Button {
            label: called(set, n),
            does: Does::Send { text: text.into() },
            chat: n.chat,
        }]);
    }
    Ok(Out {
        letters: vec![l],
        ..Out::default()
    })
}

fn list(d: &Daemon, set: &Settings) -> Result<Out> {
    let all = all_chats(d)?;
    if all.is_empty() {
        return Ok(Out::say(
            "There is no chat yet.",
            "Start one at your computer.",
        ));
    }
    let mut l = quiet("Your chats", "Tap a number to go on with one.");
    let mut row = Vec::new();
    for (i, (n, working, at)) in all.iter().take(LISTED).enumerate() {
        let when = if *working {
            "working".to_string()
        } else {
            ago(*at)
        };
        l.text += &format!("\n{}. {}, {when}", i + 1, called(set, n));
        row.push(Button {
            label: (i + 1).to_string(),
            does: Does::Open,
            chat: n.chat,
        });
        if row.len() == 5 {
            l.buttons.push(std::mem::take(&mut row));
        }
    }
    l.buttons.push(row);
    Ok(Out {
        letters: vec![l],
        ..Out::default()
    })
}

fn ago(at: i64) -> String {
    match (mellifer_store::now() - at).max(0) {
        s if s < 90 => "just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 2 * 86_400 => format!("{} h ago", s / 3600),
        s => format!("{} days ago", s / 86_400),
    }
}

fn needs(d: &Daemon, set: &Settings) -> Result<Out> {
    let (mut all, _) = so_now(d, set, true)?;
    all.retain(|n| matches!(n.what, What::Question | What::GoalStuck));
    let names = Names::new(d)?;
    for e in d.db(|s| s.unread())? {
        let what = match e.how {
            mellifer_core::ends::How::Asks => What::Asks,
            mellifer_core::ends::How::Failed => What::Failed,
            _ => continue,
        };
        if let Some(mut n) = names.news(e.session_id, what, |_| String::new()) {
            (n.end, n.text) = (e.id, e.text);
            all.push(n);
        }
    }
    if all.is_empty() {
        let working = all_chats(d)?.iter().filter(|x| x.1).count();
        let text = match working {
            0 => "No agent is working.".to_string(),
            1 => "One agent is working.".into(),
            n => format!("{n} agents are working."),
        };
        return Ok(Out::say("Nothing needs you.", &text));
    }
    let mut out = Out::default();
    for n in all.iter().take(NEEDS) {
        let mut l = letter(d, set, Way::Telegram, n)?;
        l.loud = false;
        out.letters.push(l);
    }
    if all.len() > NEEDS {
        let more = format!("And {} more.", all.len() - NEEDS);
        out.letters.push(quiet(&more, "Answer these first."));
    }
    Ok(out)
}

fn pressed(d: &Daemon, set: &Settings, press: &Value, m: &Value) -> Result<Out> {
    let (Some(id), Some(message)) = (press["id"].as_str(), m["message_id"].as_i64()) else {
        return Ok(Out::default());
    };
    let toast = |t: &str| Some((id.to_string(), t.to_string()));
    let over = |t: &str| {
        Ok(Out {
            toast: toast(t),
            strip: Some(message),
            ..Out::default()
        })
    };
    let data = press["data"].as_str().unwrap_or("");
    let found = d.db(|s| s.button(data, message))?;
    let Some((link, _)) = found.filter(|f| mellifer_store::now() - f.1 < OLD_BUTTON) else {
        return over("This button is used up.");
    };
    let Ok(does) = serde_json::from_str::<Does>(&link.does) else {
        return over("This button is used up.");
    };
    let chat = match (link.chat, &does) {
        (_, Does::Needs) => (0, 0),
        (Some(c), _) if there(d, c)? => c,
        _ => return over(GONE),
    };
    let mut out = match does {
        Does::Needs => {
            let mut out = needs(d, set)?;
            out.toast = toast("");
            return Ok(out);
        }
        Does::Open => {
            let mut out = open(d, set, chat)?;
            out.toast = toast("");
            return Ok(out);
        }
        Does::Show { question } => {
            let all = so_now(d, set, false)?.0;
            let is = |n: &&News| n.chat == Some(chat) && n.question.as_ref() == Some(&question);
            let Some(n) = all.iter().find(is) else {
                return over("It was answered already.");
            };
            let mut l = asked(d, set, Way::Telegram, n, chat, &question, true)?;
            l.loud = false;
            Out {
                toast: toast(""),
                letters: vec![l],
                ..Out::default()
            }
        }
        Does::Say {
            question,
            choice,
            yes,
        } => {
            let Some(q) = super::question(d, chat.0, &question) else {
                return over("It was answered already.");
            };
            let offer = rules::offer(&q);
            // Asked again with another command, or no longer to be allowed
            // from here.
            let may = match &yes {
                Some(shown) => {
                    offer.once.as_ref() == Some(&choice)
                        && offer.seen().as_ref() == Some(shown)
                        && set.telegram.as_ref().is_some_and(|t| t.commands)
                }
                None => offer.no.as_ref() == Some(&choice),
            };
            if !may {
                return over("This can only be answered at your computer now.");
            }
            acp::answer(d, chat.0, &question, &choice)?;
            let said = if yes.is_some() {
                "Allowed once"
            } else {
                "Said no"
            };
            d.db(|s| s.add_audit(&format!("{said} from Telegram, in chat {}", chat.0)))?;
            let mut l = quiet(&format!("{said}."), "");
            l.chat = Some(chat);
            l.answers = Some(message);
            Out {
                toast: toast(said),
                letters: vec![l],
                ..Out::default()
            }
        }
        Does::Stop { end } => {
            if d.db(|s| s.last_end(chat.0))? != end {
                return over("That answer is over.");
            }
            Out {
                toast: toast(""),
                ..stop(d, chat)?
            }
        }
        Does::Send { text } => Out {
            toast: toast(""),
            ..send(d, chat, &text)?
        },
    };
    d.db(|s| s.use_buttons(message))?;
    out.strip = Some(message);
    Ok(out)
}

fn open(d: &Daemon, set: &Settings, chat: (Id, i64)) -> Result<Out> {
    let all = all_chats(d)?;
    let Some((n, working, _)) = all.iter().find(|x| x.0.chat == Some(chat)) else {
        return Ok(Out::say(GONE, ""));
    };
    let mut l = quiet(&called(set, n), "Reply to this message to go on with it.");
    if set.content(Way::Telegram) {
        let said = last_words(d, chat.0)?;
        l.text = format!("{said}\n\n{}", l.text).trim().into();
    }
    l.chat = Some(chat);
    if *working {
        l.buttons = vec![vec![stop_button(d, chat)?]];
    }
    Ok(Out {
        letters: vec![l],
        ..Out::default()
    })
}
