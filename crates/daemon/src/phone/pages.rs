//! The pages a phone gets, as text. No scripts, and every word that isn't
//! ours goes through `esc` or `markdown`.

use std::fmt::Write as _;

use mellifer_core::asks::Question;
use mellifer_core::ends::How;
use mellifer_core::phone::{accent, cut_off, esc, line, markdown};
use mellifer_core::said::{self, Said as Part};
use mellifer_core::session::ChatMode;
use mellifer_core::{Id, Project, Session, SessionKind, SessionState, stop};
use mellifer_protocol::{EventView, SessionFeed};

use super::Said;
use crate::{Daemon, Result, api, chats};

const CSS: &str = include_str!("phone.css");
const HONEY: u32 = 0xF5A524;

macro_rules! icon {
    ($view:literal, $body:literal) => {
        concat!(
            "<svg viewBox=\"0 0 ",
            $view,
            "\" aria-hidden=\"true\">",
            $body,
            "</svg>"
        )
    };
}
const BACK: &str = icon!("16 16", "<path d=\"M10 3 5 8l5 5\"/>");
const RELOAD: &str = icon!(
    "16 16",
    "<path d=\"M13 8a5 5 0 1 1-1.5-3.6M13 2.5v2.5h-2.5\"/>"
);
const UP: &str = icon!("16 16", "<path d=\"M8 13V3M4 7l4-4 4 4\"/>");
const PLUS: &str = icon!("16 16", "<path d=\"M8 3v10M3 8h10\"/>");
const STOP: &str = icon!(
    "16 16",
    "<rect x=\"4\" y=\"4\" width=\"8\" height=\"8\" rx=\"1.5\"/>"
);

pub(super) struct Page {
    pub html: String,
    pub nonce: String,
}

impl Page {
    /// Nothing but our own style sheet, fonts and icons is loaded or run, and
    /// a form can't go anywhere else.
    pub fn policy(&self) -> String {
        format!(
            "default-src 'none'; style-src 'nonce-{}'; font-src 'self'; img-src 'self'; \
             manifest-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
            self.nonce
        )
    }
}

/// Files anyone may have who gets this far: they say nothing about the user.
pub(super) fn asset(path: &str) -> Option<(&'static str, Vec<u8>)> {
    let (kind, bytes): (_, &[u8]) = match path {
        "/inter-400.ttf" => (
            "font/ttf",
            include_bytes!("../../../app/assets/fonts/Inter-Regular.ttf"),
        ),
        "/inter-600.ttf" => (
            "font/ttf",
            include_bytes!("../../../app/assets/fonts/Inter-SemiBold.ttf"),
        ),
        "/icon-180.png" | "/apple-touch-icon.png" | "/favicon.ico" => {
            ("image/png", include_bytes!("../../assets/phone-180.png"))
        }
        "/icon-512.png" => ("image/png", include_bytes!("../../assets/phone-512.png")),
        "/manifest.webmanifest" => ("application/manifest+json", MANIFEST.as_bytes()),
        _ => return None,
    };
    Some((kind, bytes.to_vec()))
}

const MANIFEST: &str = r##"{"name":"Mellifer","short_name":"Mellifer","start_url":"/","scope":"/","display":"standalone","background_color":"#000000","theme_color":"#000000","icons":[{"src":"/icon-180.png","sizes":"180x180","type":"image/png"},{"src":"/icon-512.png","sizes":"512x512","type":"image/png","purpose":"any maskable"}]}"##;

/// What the user set in the app under `key`.
fn set(d: &Daemon, key: &str) -> Option<String> {
    let saved = std::fs::read_to_string(d.config().home.join("app-settings.json")).ok()?;
    let saved = serde_json::from_str::<serde_json::Value>(&saved).ok()?;
    saved[key].as_str().map(str::to_string)
}

/// What a new chat may do, as set in the app.
pub(super) fn new_mode(d: &Daemon) -> ChatMode {
    let set = set(d, "new_chat_mode");
    set.and_then(|m| ChatMode::parse(&m)).unwrap_or_default()
}

/// The accent the user chose in the app.
fn look(d: &Daemon) -> u32 {
    let hex = set(d, "accent");
    let hex = hex
        .as_deref()
        .and_then(|h| h.strip_prefix('#'))
        .filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    accent(
        hex.and_then(|h| u32::from_str_radix(h, 16).ok())
            .unwrap_or(HONEY),
    )
}

/// `extra` is for the head: `refresh`, if anything.
fn shell(d: &Daemon, title: &str, extra: &str, body: &str) -> Result<Page> {
    let nonce = super::hex(&super::random::<16>()?);
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1,viewport-fit=cover,\
         interactive-widget=resizes-content\"><title>{}</title>\
         <meta name=\"color-scheme\" content=\"dark\"><meta name=\"theme-color\" content=\"#000000\">\
         <meta name=\"mobile-web-app-capable\" content=\"yes\">\
         <meta name=\"apple-mobile-web-app-capable\" content=\"yes\">\
         <meta name=\"apple-mobile-web-app-status-bar-style\" content=\"black-translucent\">\
         <meta name=\"apple-mobile-web-app-title\" content=\"Mellifer\">\
         <meta name=\"format-detection\" content=\"telephone=no\">\
         <link rel=\"manifest\" href=\"/manifest.webmanifest\">\
         <link rel=\"icon\" href=\"/icon-180.png\">\
         <link rel=\"apple-touch-icon\" href=\"/icon-180.png\">{extra}\
         <style nonce=\"{nonce}\">:root{{--accent:#{:06x}}}{CSS}</style></head><body>{body}",
        esc(title),
        look(d),
    );
    Ok(Page { html, nonce })
}

fn ago(at: i64) -> String {
    match (mellifer_store::now() - at).max(0) {
        s if s < 60 => "now".into(),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

fn agent(k: SessionKind) -> &'static str {
    k.agent().map_or("Terminal", |a| a.label())
}

/// `shop on hz1 · Claude`
fn place(p: &Project, s: &Session) -> String {
    let on = p.box_name.as_ref().map(|b| format!(" on {b}"));
    format!("{}{} · {}", p.name, on.unwrap_or_default(), agent(s.kind))
}

fn hidden(name: &str, value: &str) -> String {
    format!(
        "<input type=\"hidden\" name=\"{name}\" value=\"{}\">",
        esc(value)
    )
}

/// What goes with every form of a chat that was made at `at`.
pub(super) fn keys(csrf: &str, at: i64) -> String {
    hidden("k", csrf) + &hidden("at", &at.to_string())
}

/// A question with its answers. All that a yes allows is on the page.
fn ask(q: &Question, keys: &str, may_allow: bool) -> String {
    let o = mellifer_core::reach::offer(q);
    let mut out = format!(
        "<div class=\"asks\"><b>{}</b>",
        esc(&line(&asks_for(q), 200))
    );
    // With all of it shown this is a part of that.
    let detail = mellifer_core::reach::lines(&q.detail, 600);
    if o.whole.is_none() && !detail.is_empty() {
        let _ = write!(out, "<p>{}</p>", esc(&detail));
    }
    let why = match &o.whole {
        Some(w) => {
            let _ = write!(out, "<pre>{}</pre>", esc(w));
            // Under the block and in other letters: no command can write here.
            for l in o.about.lines() {
                let _ = write!(out, "<p>{}</p>", esc(l));
            }
            if o.once.is_none() {
                "To allow this, go to your computer."
            } else if !may_allow {
                "To allow this, go to your computer: this connection isn't encrypted. Through \
                 Tailscale it can be allowed here."
            } else {
                ""
            }
        }
        None => mellifer_core::reach::why_not(q),
    };
    if !why.is_empty() {
        let _ = write!(out, "<p>{why}</p>");
    }
    let _ = write!(
        out,
        "<form method=\"post\" action=\"/chat/{}/answer\">{keys}{}",
        q.session,
        hidden("q", &q.id)
    );
    if o.no.is_some() {
        out += "<button class=\"big no\" name=\"say\" value=\"no\">No</button>";
    }
    if let (Some(w), true) = (o.seen(), o.once.is_some() && may_allow) {
        out += &hidden("saw", &super::mark(&w));
        out += "<button class=\"big\" name=\"say\" value=\"once\">Allow once</button>";
    }
    out + "</form></div>"
}

fn asks_for(q: &Question) -> String {
    use mellifer_core::asks::AskKind;
    match q.kind {
        AskKind::Command => "Asks to run a command".into(),
        AskKind::Edit => "Asks to change files".into(),
        AskKind::Read => "Asks to read a file".into(),
        AskKind::Other => q.words(),
    }
}

fn error(e: &str) -> String {
    format!("<p class=\"err\" role=\"alert\">{}</p>", esc(e))
}

pub(super) fn pair(d: &Daemon, code: &str, wrong: Option<&str>) -> Result<Page> {
    let code: String = code.chars().take(12).collect();
    let help = if code.is_empty() {
        "On your computer, open Settings, then Phone, and choose Pair a phone."
    } else {
        "This phone will be able to read your chats and send messages to your agents."
    };
    let body = format!(
        "<main class=\"pair\"><img src=\"/icon-180.png\" alt=\"\" width=\"72\" height=\"72\">\
         <h1>Pair this phone</h1><p class=\"help\">{help}</p>{}\
         <form method=\"post\" action=\"/pair\"><input name=\"c\" value=\"{}\" \
         aria-label=\"Code\" placeholder=\"Code\" autocomplete=\"off\" autocapitalize=\"characters\" \
         spellcheck=\"false\" maxlength=\"12\" required><button class=\"big\">Pair</button></form>\
         </main></body></html>",
        wrong.map(error).unwrap_or_default(),
        esc(&code)
    );
    shell(d, "Pair this phone", "", &body)
}

pub(super) fn missing(d: &Daemon) -> Result<Page> {
    let body = "<main class=\"pair\"><h1>Not here any more</h1>\
         <p class=\"help\">The chat was deleted, or the address is wrong.</p>\
         <a class=\"big\" href=\"/\">All chats</a></main></body></html>";
    shell(d, "Not here", "", body)
}

fn row(id: Id, dot: &str, title: &str, below: &str, at: i64) -> String {
    format!(
        "<a class=\"row\" href=\"/chat/{id}\"><i class=\"dot {dot}\"></i><span><b>{}</b>\
         <small>{}</small></span><time>{}</time></a>",
        esc(title),
        esc(below),
        ago(at)
    )
}

pub(super) fn home(d: &Daemon) -> Result<Page> {
    let st = api::status(d)?;
    let (projects, unread) = (chats::views(d)?, d.db(|s| s.unread())?);
    let asks = crate::acp::questions(d);
    let mut all: Vec<(&Project, &Session)> = projects
        .iter()
        .flat_map(|p| p.sessions.iter().map(move |s| (&p.project, s)))
        .filter(|(_, s)| s.kind.is_chat())
        .collect();
    all.sort_by_key(|(_, s)| std::cmp::Reverse((s.updated_at, s.id)));
    let (mut needs, mut working, mut rest) = (String::new(), String::new(), String::new());
    for (p, s) in all.iter().take(100) {
        let end = unread.iter().find(|e| e.session_id == s.id);
        let at = s.updated_at;
        let mut below = place(p, s);
        if let Some(q) = asks.iter().find(|q| q.session == s.id) {
            needs += &row(s.id, "ask", &s.title, &line(&q.words(), 200), q.at);
            continue;
        }
        match (s.state, end.map(|e| e.how)) {
            (SessionState::Working, _) => {
                working += &row(s.id, "work", &s.title, &below, at);
            }
            (_, Some(how @ (How::Asks | How::Failed))) => {
                let said = end.map_or("", |e| e.text.as_str());
                if !said.is_empty() {
                    below = line(said, 200);
                }
                let dot = if how == How::Asks { "ask" } else { "bad" };
                needs += &row(s.id, dot, &s.title, &below, at);
            }
            (_, Some(_)) => rest += &row(s.id, "unread", &s.title, &below, at),
            _ => rest += &row(s.id, "", &s.title, &below, at),
        }
    }
    // Goals are for reading here: what to do about them is on the computer.
    for g in st.crews.iter().flat_map(|c| &c.goals) {
        if let Some(why) = stop::explain(&g.goal, &g.runs) {
            let _ = write!(
                needs,
                "<div class=\"row\"><i class=\"dot bad\"></i><span><b>{}</b><small>{}</small>\
                 </span><time>{}</time></div>",
                esc(&line(&g.goal.text, 120)),
                esc(&line(&why.why, 200)),
                ago(g.goal.updated_at)
            );
        }
    }
    let part = |name: &str, rows: &str| {
        if rows.is_empty() {
            return String::new();
        }
        format!("<h2>{name}</h2>{rows}")
    };
    let empty = needs.is_empty() && working.is_empty() && rest.is_empty();
    let none = "<p class=\"help mid\">No chats yet.</p>";
    let body = format!(
        "<header><h1>Mellifer<small>{}</small></h1></header><main class=\"list\">{}{}{}{}</main>\
         <footer><a class=\"big\" href=\"/new\">{PLUS}New chat</a></footer></body></html>",
        esc(&st.hostname),
        part("Needs you", &needs),
        part("Working", &working),
        part("Chats", &rest),
        if empty { none } else { "" }
    );
    let every = if working.is_empty() { 30 } else { 6 };
    let refresh = format!("<meta http-equiv=\"refresh\" content=\"{every}\">");
    shell(d, "Mellifer", &refresh, &body)
}

pub(super) fn new_chat(d: &Daemon, csrf: &str, said: &Said) -> Result<Page> {
    let mut projects = chats::views(d)?;
    // The one that was used last comes first, and is chosen.
    let used = |p: &mellifer_protocol::ProjectView| p.sessions.iter().map(|s| s.updated_at).max();
    projects.sort_by_key(|p| std::cmp::Reverse((used(p), p.project.id)));
    let mut list = String::new();
    for (i, p) in projects.iter().enumerate() {
        let on = match &p.project.box_name {
            Some(b) => format!("on {b}"),
            None => format!("on {}", mellifer_sys::THIS_MACHINE.replace("this", "the")),
        };
        let _ = write!(
            list,
            "<label class=\"pick\"><input type=\"radio\" name=\"project\" value=\"{}\"{}>\
             <span><b>{}</b><small>{}</small></span></label>",
            p.project.id,
            if i == 0 { " checked" } else { "" },
            esc(&p.project.name),
            esc(&on)
        );
    }
    let codex = projects.first().is_some_and(|p| {
        let last = p.sessions.iter().filter(|s| s.kind.is_chat());
        last.max_by_key(|s| s.updated_at)
            .is_some_and(|s| s.kind == SessionKind::Codex)
    });
    let on = |is: bool| if is { " checked" } else { "" };
    let form = if projects.is_empty() {
        "<p class=\"help mid\">Open a folder in Mellifer on your computer first.</p>".to_string()
    } else {
        format!(
            "<form class=\"new\" method=\"post\" action=\"/new\">{}{}\
             <textarea name=\"text\" rows=\"4\" placeholder=\"What should it do?\" \
             aria-label=\"Message\" required>{}</textarea>\
             <div class=\"seg\"><label><input type=\"radio\" name=\"agent\" value=\"claude\"{}>\
             <span>Claude</span></label><label><input type=\"radio\" name=\"agent\" \
             value=\"codex\"{}><span>Codex</span></label></div>\
             <button class=\"big\">Start</button><p class=\"help\">{}{}</p>\
             <fieldset><legend>In project</legend>{list}</fieldset></form>",
            hidden("k", csrf),
            said.error.as_deref().map(error).unwrap_or_default(),
            esc(&said.draft),
            on(!codex),
            on(codex),
            match new_mode(d) {
                // The agent is chosen on this page, so what is true for each.
                ChatMode::Edit =>
                    "Can edit: works in the folder and asks for some things. Change \
                                   it on your computer.",
                m => m.about(SessionKind::Claude),
            },
            match new_mode(d) {
                m if crate::agents::fit(d, SessionKind::Codex, false, m) != m => format!(
                    " {} It starts as \"Plan only\".",
                    esc(mellifer_core::agents::CANT_ASK)
                ),
                _ => String::new(),
            },
        )
    };
    let body = format!(
        "<header><a class=\"ib\" href=\"/\" aria-label=\"Back\">{BACK}</a><h1>New chat</h1>\
         </header><main class=\"list\">{form}</main></body></html>"
    );
    shell(d, "New chat", "", &body)
}

/// The page of a chat up to its conversation, which [`Feed`] writes. What is
/// at the bottom of the screen comes first, so it can be used meanwhile.
pub(super) fn chat(d: &Daemon, csrf: &str, s: &Session, said: &Said) -> Result<Page> {
    let p = d.db(|x| x.project(s.project_id))?;
    let working = chats::feed(d, s.id, i64::MAX, 1)?.working;
    let who = agent(s.kind);
    let keys = keys(csrf, s.created_at);
    let stop = format!(
        "<button class=\"halt\" form=\"halt\" formnovalidate aria-label=\"Stop\">{STOP}</button>"
    );
    let body = format!(
        "<header><a class=\"ib\" href=\"/\" aria-label=\"All chats\">{BACK}</a>\
         <h1>{}<small>{}</small></h1>\
         <a class=\"ib\" href=\"/chat/{id}\" aria-label=\"Load again\">{RELOAD}</a></header>\
         <footer>{}<form id=\"halt\" method=\"post\" action=\"/chat/{id}/stop\">{keys}</form>\
         <form class=\"box\" method=\"post\" action=\"/chat/{id}/send\">{keys}\
         <textarea name=\"text\" rows=\"1\" placeholder=\"Message {who}\" \
         aria-label=\"Message\" required>{}</textarea>{}\
         <button class=\"go\" aria-label=\"Send\">{UP}</button></form></footer>\
         <main class=\"talk\"><div class=\"feed\">",
        esc(&s.title),
        esc(&format!(
            "{} · {}",
            place(&p, s),
            crate::agents::fit(d, s.kind, p.box_name.is_some(), s.options.mode).name()
        )),
        said.error.as_deref().map(error).unwrap_or_default(),
        esc(&said.draft),
        if working { stop.as_str() } else { "" },
        id = s.id,
    );
    shell(d, &s.title, "", &body)
}

/// Writes a conversation piece by piece. What is sent can't be taken back,
/// so a piece that is out of date is hidden with a line of CSS.
pub(super) struct Feed {
    nonce: String,
    last: u32,
    /// The answer as it is written, plain: its number, how much of it is out,
    /// and whether its element is still open.
    live: Option<(u32, String, bool)>,
    /// What is below the conversation: its number and its text.
    below: Option<(u32, String)>,
    /// What goes with a form, and whether a yes may be said here.
    keys: String,
    may_allow: bool,
}

impl Feed {
    pub fn new(nonce: &str) -> Feed {
        Feed {
            nonce: nonce.into(),
            last: 0,
            live: None,
            below: None,
            keys: String::new(),
            may_allow: false,
        }
    }

    /// With forms to answer the agent's questions.
    pub fn asks(self, keys: String, may_allow: bool) -> Feed {
        Feed {
            keys,
            may_allow,
            ..self
        }
    }

    fn hide(&self, what: &str) -> String {
        format!(
            "<style nonce=\"{}\">{what}{{display:none}}</style>",
            self.nonce
        )
    }

    /// End the open element, if there is one.
    fn close(&mut self) -> &'static str {
        let open = self.live.as_mut().map(|l| &mut l.2);
        match open.map(std::mem::take) {
            Some(true) => "</div>",
            _ => "",
        }
    }

    pub fn note(&self, text: &str) -> String {
        format!("<p class=\"note\">{}</p>", esc(text))
    }

    /// What was stored. The whole answer takes the place of its pieces.
    pub fn events(&mut self, events: &[EventView]) -> String {
        let mut out = String::new();
        for e in events {
            let parts = said::parts(&e.event);
            let why = cut_off(&e.event);
            if parts.is_empty() && why.is_none() {
                continue;
            }
            out += self.close();
            for p in parts {
                match p {
                    Part::User(t) => {
                        let _ = write!(out, "<div class=\"me\">{}</div>", esc(&t));
                    }
                    Part::Files(f) => {
                        let names: Vec<_> = f
                            .iter()
                            .map(|f| f.rsplit(['/', '\\']).next().unwrap_or(f))
                            .collect();
                        out += &self.note(&names.join(", "));
                    }
                    Part::Agent(t) => {
                        if let Some((n, ..)) = self.live.take() {
                            out += &self.hide(&format!(".v{n}"));
                        }
                        let _ = write!(out, "<div class=\"a\">{}</div>", markdown(&t));
                    }
                    Part::Tool { name, target } => {
                        let _ = write!(
                            out,
                            "<p class=\"tool\"><b>{}</b><code>{}</code></p>",
                            esc(&line(&name, 40)),
                            esc(&line(&target, 160))
                        );
                    }
                    Part::Note(t) => out += &self.note(&t),
                }
            }
            if let Some(why) = why {
                out += &self.note(why);
            }
        }
        out
    }

    /// The answer so far.
    pub fn writing(&mut self, partial: &str) -> String {
        if partial.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        let goes_on = self
            .live
            .as_ref()
            .is_some_and(|(_, out, _)| partial.starts_with(out.as_str()));
        if !goes_on {
            out += self.close();
            self.last += 1;
            self.live = Some((self.last, String::new(), false));
        }
        let Some((n, sent, open)) = &mut self.live else {
            return out;
        };
        let new = &partial[sent.len()..];
        if !new.is_empty() {
            if !*open {
                let _ = write!(out, "<div class=\"a raw v{n}\">");
                *open = true;
            }
            out += &esc(new);
            sent.push_str(new);
        }
        out
    }

    /// What goes on right now, below the conversation.
    pub fn state(&mut self, f: &SessionFeed, asks: &[Question]) -> String {
        let mut text = String::new();
        for q in asks {
            text += &ask(q, &self.keys, self.may_allow);
        }
        for w in &f.waiting {
            let _ = write!(
                text,
                "<div class=\"me wait\">{}</div>",
                esc(&line(&w.message.text, 400))
            );
        }
        let doing = match &f.moving {
            _ if !f.working || !asks.is_empty() => String::new(),
            Some(to) => format!("Moving to {to}"),
            None if f.unsent => {
                "The box can’t be reached. Your message goes out when it can.".into()
            }
            None if f.away => "The connection to the box is gone. The agent works on there.".into(),
            None => "Working".into(),
        };
        if !doing.is_empty() {
            let _ = write!(
                text,
                "<p class=\"busy\"><i class=\"dot work\"></i>{}</p>",
                esc(&doing)
            );
        }
        if self.below.as_ref().map_or("", |b| b.1.as_str()) == text {
            return String::new();
        }
        let mut out = self.close().to_string();
        if let Some((n, _)) = self.below.take() {
            out += &self.hide(&format!(".s{n}"));
        }
        if !text.is_empty() {
            self.last += 1;
            let _ = write!(out, "<div class=\"below s{}\">{text}</div>", self.last);
            self.below = Some((self.last, text));
        }
        out
    }

    /// The agent is done. `resumes` is when it goes on by itself.
    /// `left`: what it left running.
    pub fn end(&mut self, failed: Option<String>, resumes: Option<i64>, left: &[String]) -> String {
        let mut out = self.close().to_string();
        out += &self.hide(".halt,.below");
        if let Some(e) = failed {
            out += &error(&e);
        }
        let at = resumes.and_then(|t| chrono::DateTime::from_timestamp(t, 0));
        if let Some(at) = at {
            let at = at.with_timezone(&chrono::Local).format("%a %H:%M");
            out += &self.note(&format!(
                "The usage limit is reached. This chat goes on by itself at {at}."
            ));
        }
        if !left.is_empty() {
            out += &self.note(&format!("Still running: {}", left.join(", ")));
            out += "<button class=\"big no\" form=\"halt\" formnovalidate>Stop it</button>";
        }
        out + "</div></main></body></html>"
    }

    /// The page was open for so long that it has to be asked for again.
    pub fn go_on(&mut self, id: Id) -> String {
        let link = format!("<p class=\"note\"><a href=\"/chat/{id}\">Go on reading</a></p>");
        self.close().to_string() + &link + "</div></main></body></html>"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mellifer_protocol::Waiting;
    use serde_json::json;

    fn says(text: &str) -> EventView {
        EventView {
            seq: 1,
            at: 0,
            event: json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}}),
        }
    }

    #[test]
    fn a_yes_is_only_where_nobody_reads_along() {
        let q: Question = serde_json::from_value(json!({"id": "1:<x>", "agent": "claude",
            "kind": "command", "command": "rm -rf <dist>", "shell": "Bash", "choices": [
                {"id": "a", "name": "Always", "means": "always"},
                {"id": "o", "name": "Yes", "means": "once"},
                {"id": "n", "name": "No", "means": "no"}]}))
        .unwrap();
        let whole = mellifer_core::reach::offer(&q).seen().unwrap();
        let saw = super::super::mark(&whole);
        let on = ask(&q, "", true);
        assert!(on.contains("rm -rf &lt;dist&gt;</pre><p>Shell: Bash</p>") && !on.contains("<x>"));
        assert!(on.contains("Allow once") && on.contains(&saw));
        let lan = ask(&q, "", false);
        assert!(lan.contains("rm -rf") && lan.contains(">No<"));
        assert!(lan.contains("isn't encrypted") && !lan.contains("Allow once"));
        assert!(!lan.contains(&saw));
        let say = |s, saw: &str, may| super::super::choice(&q, s, saw, may);
        assert_eq!(say("once", &saw, true).as_deref(), Some("o"));
        assert_eq!(say("once", &saw, false), None);
        assert_eq!(say("once", "", true), None);
        assert_eq!(say("always", &saw, true), None);
        assert_eq!(say("a", &saw, true), None);
        assert_eq!(say("no", "", false).as_deref(), Some("n"));
    }

    #[test]
    fn an_answer_grows_and_is_then_replaced_by_the_whole_one() {
        let mut f = Feed::new("N");
        assert_eq!(f.writing(""), "");
        assert_eq!(f.writing("a <"), "<div class=\"a raw v1\">a &lt;");
        assert_eq!(f.writing("a <"), "");
        assert_eq!(f.writing("a <b> **c**"), "b&gt; **c**");
        let whole = f.events(&[says("a <b> **c**")]);
        assert_eq!(
            whole,
            "</div><style nonce=\"N\">.v1{display:none}</style>\
             <div class=\"a\"><p>a &lt;b&gt; <b>c</b></p></div>"
        );
        assert_eq!(f.writing("next"), "<div class=\"a raw v2\">next");
        assert!(f.end(None, None, &[]).starts_with("</div>"));
    }

    #[test]
    fn what_changes_below_does_not_end_up_in_the_answer() {
        let mut f = Feed::new("N");
        let mut now = SessionFeed {
            working: true,
            ..Default::default()
        };
        assert!(f.state(&now, &[]).contains("Working"));
        assert_eq!(f.state(&now, &[]), "");
        f.writing("one ");
        now.waiting.push(Waiting {
            n: 1,
            message: "<i>later</i>".into(),
        });
        let s = f.state(&now, &[]);
        assert!(s.starts_with("</div><style nonce=\"N\">.s1{"), "{s}");
        assert!(s.contains("&lt;i&gt;later"), "{s}");
        // It goes on in a new element that is hidden with the first.
        assert_eq!(f.writing("one two"), "<div class=\"a raw v2\">two");
    }

    #[test]
    fn names_of_files_are_shown_without_where_they_are() {
        let mut f = Feed::new("N");
        let e = EventView {
            seq: 1,
            at: 0,
            event: json!({"type": "mellifer_user", "text": "look", "attachments": ["C:\\me\\a.png", "/b/c.txt"]}),
        };
        let out = f.events(&[e]);
        assert!(
            out.contains(">a.png, c.txt<") && !out.contains("me\\a"),
            "{out}"
        );
    }
}
