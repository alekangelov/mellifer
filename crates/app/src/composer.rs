//! The message box: what goes with a message (images, files, long pastes),
//! `@` files and `/` commands, the agent, model, effort and mode, drafts, and
//! the messages waiting for an answer to end. `composer_ui.rs` draws it.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{ClipboardEntry, ClipboardItem, Context, Window};
use mellifer_core::session::{ChatMode, ChatOptions};
use mellifer_core::{Id, SessionKind, SessionState};
use mellifer_protocol::{AgentOptions, ChatMessage, CommandInfo, Waiting, method};
use serde_json::json;

use crate::model::FeedItem;
use crate::model::FilesSrc;
use crate::projects::agent_label;
use crate::view::MainView;

/// A paste longer than this becomes an attachment instead of filling the box.
const LONG_PASTE_CHARS: usize = 3000;
const LONG_PASTE_LINES: usize = 40;
/// The daemon's limits (attach.rs), checked here while picking.
const MAX_IMAGE: usize = 3_900_000;
const MAX_TEXT: u64 = 400_000;
/// Agents scale larger images down themselves.
const MAX_EDGE: u32 = 2000;
/// How long file lists and commands are used before asking again.
const FRESH: Duration = Duration::from_secs(30);
/// Rows in the `@` and `/` list.
const SHOWN: usize = 50;

/// Key of a question whose failure isn't worth a message.
pub(crate) const QUIET: &str = "quiet";

/// The id of the model menu in `pages.menu`.
pub const PICKER: &str = "model-picker";

/// Something that goes with the message.
#[derive(Debug, Clone, PartialEq)]
pub struct Attached {
    pub path: PathBuf,
    pub name: String,
    pub image: bool,
}

/// A row of the `@` and `/` list.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    /// What picking it types.
    pub insert: String,
    /// Picking it uses this saved prompt instead.
    pub prompt: Option<Id>,
    pub label: String,
    pub about: String,
}

/// What the cursor is in the middle of typing.
#[derive(Debug, Clone, PartialEq)]
pub struct Trigger {
    pub sign: char,
    /// From the sign to the cursor.
    pub range: Range<usize>,
    pub query: String,
}

#[derive(Default)]
struct Fetched<T> {
    at: Option<Instant>,
    data: T,
}

impl<T> Fetched<T> {
    fn stale(&self) -> bool {
        self.at.is_none_or(|t| t.elapsed() > FRESH)
    }
}

#[derive(Default)]
pub struct State {
    pub files: Vec<Attached>,
    /// Images still being read or shrunk.
    pub reading: usize,
    /// Whose draft is in the box, as a selection key.
    key: Option<String>,
    drafts: HashMap<String, (String, Vec<Attached>)>,
    pub focused: bool,
    pub sel: usize,
    /// The list was closed with Esc while typing the word that starts here.
    dismissed: Option<usize>,
    /// How far back ↑ went.
    back: Option<usize>,
    /// What the next new chat runs with, by agent.
    fresh: HashMap<&'static str, ChatOptions>,
    /// Ask both agents in a new chat.
    pub both: bool,
    /// What was picked for a new chat in a project that has its own default
    /// (library.rs).
    pub picked: Option<(String, SessionKind, ChatOptions)>,
    /// The agent whose models the menu shows.
    pub shown: Option<SessionKind>,
    offers: HashMap<(Id, &'static str), Fetched<AgentOptions>>,
    paths: HashMap<Id, Fetched<Vec<String>>>,
    made: u64,
    /// Where the chat works (copies.rs).
    pub copies: crate::copies::State,
}

impl State {
    /// For one more pane. What is typed there is nobody's yet.
    pub fn beside() -> State {
        State {
            key: Some(String::new()),
            ..State::default()
        }
    }

    /// Drafts and what the agents offer stay with the window when two panes
    /// trade places.
    pub fn trade_shared(&mut self, other: &mut State) {
        std::mem::swap(&mut self.drafts, &mut other.drafts);
        std::mem::swap(&mut self.offers, &mut other.offers);
        std::mem::swap(&mut self.paths, &mut other.paths);
        std::mem::swap(&mut self.fresh, &mut other.fresh);
        std::mem::swap(&mut self.made, &mut other.made);
    }

    /// New chats start as the settings say again.
    pub fn forget_fresh(&mut self) {
        self.fresh.clear();
    }

    /// `other`'s pane goes away with `text` in its box.
    pub fn keep_draft(&mut self, other: &mut State, text: String) {
        let files = std::mem::take(&mut other.files);
        if let Some(k) = other.key.replace(String::new()).filter(|k| !k.is_empty())
            && !(text.trim().is_empty() && files.is_empty())
        {
            self.drafts.insert(k, (text, files));
        }
    }
}

/// The chat the box writes to.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub project: Id,
    /// `None` for a chat that starts with this message.
    pub chat: Option<Id>,
    pub kind: SessionKind,
    pub options: ChatOptions,
    pub working: bool,
}

/// The `@file`, `/command` or `$skill` being typed at `cursor`.
pub fn trigger(text: &str, cursor: usize) -> Option<Trigger> {
    let before = text.get(..cursor)?;
    let start = before
        .rfind(char::is_whitespace)
        .map(|i| i + before[i..].chars().next().map_or(1, char::len_utf8))
        .unwrap_or(0);
    let word = &before[start..];
    let sign = word.chars().next()?;
    let ok = match sign {
        '@' | '$' => true,
        // A command starts the message; anywhere else it is a path.
        '/' => before[..start].trim().is_empty() && !word[1..].contains('/'),
        _ => false,
    };
    ok.then(|| Trigger {
        sign,
        range: start..cursor,
        query: word[1..].to_string(),
    })
}

/// How well `text` answers `query` (both lowercase); lower is better.
fn rank(text: &str, query: &str) -> Option<usize> {
    let name = text.rsplit('/').next().unwrap_or(text);
    let class = if name == query {
        0
    } else if name.starts_with(query) {
        1
    } else if name.contains(query) {
        2
    } else if text.contains(query) {
        3
    } else {
        // The letters in order, as in "cmprs" for composer.rs.
        let mut rest = text.chars();
        if !query.chars().all(|q| rest.any(|t| t == q)) {
            return None;
        }
        4
    };
    Some(class * 10_000 + text.len().min(9_999))
}

fn best<'a, T>(all: &'a [T], query: &str, text: impl Fn(&T) -> &str) -> Vec<&'a T> {
    let query = query.to_lowercase();
    let mut hits: Vec<(usize, &T)> = all
        .iter()
        .filter_map(|x| Some((rank(&text(x).to_lowercase(), &query)?, x)))
        .collect();
    // Stable: equals keep their order.
    hits.sort_by_key(|(r, _)| *r);
    hits.into_iter().take(SHOWN).map(|(_, x)| x).collect()
}

/// Commands the message box itself answers in a chat.
const OWN: [(&str, &str); 7] = [
    ("/new", "Start a new chat in this project"),
    ("/plan", "Read and answer only, change nothing"),
    ("/edit", "Let the agent change files again"),
    ("/ask", "Be asked before each change and command"),
    ("/model", "Pick the model, or type its name"),
    ("/effort", "low, medium, high…"),
    ("/prompts", "Your saved prompts"),
];

const CREW: [(&str, &str); 5] = [
    ("/goal", "Give the crew a goal"),
    ("/status", "What the crew is doing"),
    ("/pause", "Pause the crew or one goal"),
    ("/resume", "Carry on"),
    ("/budget", "Change what a goal may cost"),
];

fn command_choice(c: &CommandInfo) -> Choice {
    Choice {
        insert: format!("{} ", c.name),
        prompt: None,
        label: c.name.clone(),
        about: c.about.clone(),
    }
}

/// A mention an agent understands: quoted when the path has spaces.
fn mention(path: &str) -> String {
    if path.contains(char::is_whitespace) {
        format!("@\"{path}\" ")
    } else {
        format!("@{path} ")
    }
}

fn is_long(text: &str) -> bool {
    text.len() > LONG_PASTE_CHARS || text.lines().count() > LONG_PASTE_LINES
}

/// An image as the agents take it: `None` when it is fine as it is, else
/// new bytes and their file extension.
fn fit_image(bytes: &[u8]) -> Result<Option<(Vec<u8>, &'static str)>, String> {
    use image::ImageFormat as F;
    let format = image::guess_format(bytes).map_err(|_| "not an image Mellifer can read")?;
    let known = matches!(format, F::Png | F::Jpeg | F::Gif | F::WebP);
    if known && bytes.len() <= MAX_IMAGE {
        return Ok(None);
    }
    let img = image::load_from_memory_with_format(bytes, format).map_err(|e| e.to_string())?;
    let img = if img.width().max(img.height()) > MAX_EDGE {
        img.resize(MAX_EDGE, MAX_EDGE, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let write = |img: &image::DynamicImage, f| {
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, f).map_err(|e| e.to_string())?;
        Ok::<_, String>(out.into_inner())
    };
    // Sharp text matters in screenshots, so PNG if it fits.
    let png = write(&img, F::Png)?;
    if png.len() <= MAX_IMAGE {
        return Ok(Some((png, "png")));
    }
    let jpg = write(&img.to_rgb8().into(), F::Jpeg)?;
    if jpg.len() > MAX_IMAGE {
        return Err("too big to send".into());
    }
    Ok(Some((jpg, "jpg")))
}

fn save(name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let dir = mellifer_protocol::home_dir().join("attachments");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let p = dir.join(name);
    std::fs::write(&p, bytes).map_err(|e| e.to_string())?;
    Ok(p)
}

fn attached(path: PathBuf, name: String) -> Attached {
    Attached {
        image: is_image(&path),
        path,
        name,
    }
}

pub fn is_image(p: &Path) -> bool {
    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase());
    ext.is_some_and(|e| {
        [
            "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "ico",
        ]
        .contains(&e.as_str())
    })
}

/// Read a picked file into something that can go with a message.
pub(crate) fn read_file(p: &Path, stamp: &str) -> Result<Attached, String> {
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let bad = |e: String| format!("{name}: {e}");
    let meta = std::fs::metadata(p).map_err(|e| bad(e.to_string()))?;
    if meta.is_dir() {
        return Err(bad("folders outside the project can't be attached".into()));
    }
    if is_image(p) {
        let bytes = std::fs::read(p).map_err(|e| bad(e.to_string()))?;
        let path = match fit_image(&bytes).map_err(bad)? {
            None => p.to_path_buf(),
            Some((b, ext)) => save(&format!("{stamp}.{ext}"), &b).map_err(bad)?,
        };
        return Ok(Attached {
            path,
            name,
            image: true,
        });
    }
    let pdf = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
    if !pdf && meta.len() > MAX_TEXT {
        return Err(bad("too long to send; copy it into the project".into()));
    }
    if !pdf {
        let bytes = std::fs::read(p).map_err(|e| bad(e.to_string()))?;
        if std::str::from_utf8(&bytes).is_err() || bytes.contains(&0) {
            return Err(bad("not an image, a PDF or a text file".into()));
        }
    }
    Ok(attached(p.to_path_buf(), name))
}

impl MainView {
    // ------------------------------------------------------------- target

    pub(crate) fn chat_target(&self) -> Option<Target> {
        let (p, s) = self.model.cur_project()?;
        Some(match s {
            Some(s) => Target {
                project: p.project.id,
                chat: Some(s.id),
                kind: s.kind,
                options: self.fitted(s.kind, s.options.clone()),
                working: s.state == SessionState::Working,
            },
            None => Target {
                project: p.project.id,
                chat: None,
                kind: self.next_agent(),
                options: self.fresh_options(self.next_agent()),
                working: false,
            },
        })
    }

    pub(crate) fn fresh_options(&self, kind: SessionKind) -> ChatOptions {
        self.fitted(kind, self.options_here(kind, self.usual_options(kind)))
    }

    /// As the service will do it: "asks first" becomes "plan only" where the
    /// agent can't ask, never "can edit".
    fn fitted(&self, kind: SessionKind, mut o: ChatOptions) -> ChatOptions {
        o.mode = self.can(kind).fit(o.mode);
        o
    }

    /// Why the mode the user set isn't the one that counts here.
    pub(crate) fn mode_reason(&self) -> Option<&'static str> {
        let (_, s) = self.model.cur_project()?;
        let (kind, mode) = match s {
            Some(s) => (s.kind, s.options.mode),
            None if self.comp.both => return None,
            None => {
                let kind = self.next_agent();
                let set = self.options_here(kind, self.usual_options(kind));
                (kind, set.mode)
            }
        };
        (self.can(kind).fit(mode) != mode).then_some(mellifer_core::agents::CANT_ASK)
    }

    /// Without what the project on screen says.
    pub(crate) fn usual_options(&self, kind: SessionKind) -> ChatOptions {
        let o = self.comp.fresh.get(kind.as_str());
        o.cloned()
            .unwrap_or_else(|| crate::looks::chat_options(kind))
    }

    /// What `kind` offers in the selected project, once it is known.
    pub(crate) fn offers(&self, kind: SessionKind) -> Option<&AgentOptions> {
        let t = self.chat_target()?;
        let f = self.comp.offers.get(&(t.project, kind.as_str()))?;
        (!f.data.models.is_empty()).then_some(&f.data)
    }

    pub(crate) fn fetch_offers(&mut self, kind: SessionKind, cx: &mut Context<Self>) {
        if let Some(t) = self.chat_target() {
            self.fetch_offers_in(t.project, kind, "offers", cx);
        }
    }

    /// What `kind` offers in any project we know of.
    pub(crate) fn any_offers(&self, kind: SessionKind) -> Option<&AgentOptions> {
        let mine = self
            .comp
            .offers
            .iter()
            .filter(|(k, _)| k.1 == kind.as_str());
        mine.map(|(_, f)| &f.data).find(|d| !d.models.is_empty())
    }

    /// Ask both agents for their models, for the settings page. One that isn't
    /// installed is no error there. Most have no
    /// project open there, so the first one will do.
    pub(crate) fn ask_offers(&self, cx: &mut Context<Self>) {
        let fleet = self.model.fleet.as_deref();
        let local = |p: &&mellifer_protocol::ProjectView| p.project.box_name.is_none();
        let Some(project) = fleet.and_then(|f| f.projects.iter().find(local)) else {
            return;
        };
        let project = project.project.id;
        let on = crate::agents::able("", |c| c.chat && c.models);
        // The settings page has these two.
        let two = [mellifer_core::Agent::Claude, mellifer_core::Agent::Codex];
        for kind in two.into_iter().filter(|a| on.contains(a)) {
            let kind = SessionKind::from(kind);
            let asked = self.comp.offers.get(&(project, kind.as_str()));
            if asked.is_none_or(Fetched::stale) && self.any_offers(kind).is_none() {
                // Called while drawing.
                cx.spawn(async move |this, cx| {
                    let _ = this.update(cx, |v, cx| v.fetch_offers_in(project, kind, QUIET, cx));
                })
                .detach();
            }
        }
    }

    fn fetch_offers_in(
        &mut self,
        project: Id,
        kind: SessionKind,
        act: &str,
        cx: &mut Context<Self>,
    ) {
        let key = (project, kind.as_str());
        let f = self.comp.offers.entry(key).or_default();
        if !f.stale() {
            return;
        }
        f.at = Some(Instant::now());
        self.act_then(
            method::AGENT_OPTIONS,
            json!({"project_id": project, "kind": kind}),
            act,
            None,
            move |this, v, _, cx| {
                if let Ok(o) = serde_json::from_value(v.clone()) {
                    this.comp.offers.entry(key).or_default().data = o;
                    cx.notify();
                }
            },
            cx,
        );
    }

    /// The files of a project on a box, when the inspector has them already.
    fn box_paths(&self, id: Id) -> Option<&[String]> {
        let t = self.model.tree.as_deref()?;
        let here = matches!(&t.src, FilesSrc::Box { project, .. } if *project == id);
        (here && !t.paths.is_empty()).then_some(&t.paths[..])
    }

    fn fetch_paths(&mut self, project: Id, cx: &mut Context<Self>) {
        if self.box_paths(project).is_some() {
            return;
        }
        let f = self.comp.paths.entry(project).or_default();
        if !f.stale() {
            return;
        }
        f.at = Some(Instant::now());
        self.act_then(
            method::PROJECT_FILES,
            json!({"id": project}),
            "paths",
            None,
            move |this, v, _, cx| {
                if let Ok(p) = serde_json::from_value(v.clone()) {
                    this.comp.paths.entry(project).or_default().data = p;
                    cx.notify();
                }
            },
            cx,
        );
    }

    /// Run the chat, or the next new one, with `kind` and `options`.
    pub(crate) fn set_options(
        &mut self,
        kind: SessionKind,
        options: ChatOptions,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let Some(t) = self.chat_target() else { return };
        if t.kind == kind && t.options == options {
            return;
        }
        let Some(id) = t.chat else {
            if self.pick_here(kind, &options) {
                return;
            }
            self.chat_agent = kind;
            self.comp.fresh.insert(kind.as_str(), options);
            return;
        };
        let takes_over = kind != t.kind;
        self.act(
            method::SESSION_UPDATE,
            json!({"id": id, "kind": kind, "options": options}),
            "options",
            move |_| {
                takes_over.then(|| {
                    format!(
                        "{} takes over with your next message, and gets the conversation so far",
                        agent_label(kind)
                    )
                })
            },
            cx,
        );
    }

    pub(crate) fn set_mode(&mut self, mode: ChatMode, cx: &mut Context<Self>) {
        if let Some(mut t) = self.chat_target() {
            if !self.modes(t.kind).contains(&mode) {
                let why = match mode {
                    ChatMode::Ask => mellifer_core::agents::CANT_ASK.to_string(),
                    _ => format!("{} has no plan mode", agent_label(t.kind)),
                };
                crate::toast::push(self, why);
                cx.notify();
                return;
            }
            t.options.mode = mode;
            self.set_options(t.kind, t.options, cx);
        }
    }

    /// The next one of the agent's modes.
    pub(crate) fn toggle_mode(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.chat_target() else { return };
        let all = self.modes(t.kind);
        let at = all.iter().position(|m| *m == t.options.mode).unwrap_or(0);
        self.set_mode(all[(at + 1) % all.len()], cx);
    }

    /// What `kind` can be told to do. "Asks first" only where it can ask.
    pub(crate) fn modes(&self, kind: SessionKind) -> Vec<ChatMode> {
        let can = self.can(kind);
        let mut out = vec![ChatMode::Edit];
        out.extend(can.asks_first().then_some(ChatMode::Ask));
        out.extend(self.plans(kind).then_some(ChatMode::Plan));
        out
    }

    /// `kind` can be told to only plan. One that was never asked may.
    pub(crate) fn plans(&self, kind: SessionKind) -> bool {
        let can = self.can(kind);
        can.plan || !can.known
    }

    // ------------------------------------------------------- @ and / list

    /// The word being completed and what fits it. Empty while the list is
    /// closed.
    pub(crate) fn choices(&self, cx: &gpui::App) -> Option<(Trigger, Vec<Choice>)> {
        if !self.comp.focused || self.model.demo {
            return None;
        }
        let s = self.input.read(cx);
        if !s.selected_range().is_empty() {
            return None;
        }
        let t = trigger(&s.value(), s.cursor())?;
        if self.comp.dismissed == Some(t.range.start) {
            return None;
        }
        let target = self.chat_target();
        let list: Vec<Choice> = match (t.sign, &target) {
            ('@', _) => {
                let paths: &[String] = match &target {
                    Some(g) => self
                        .box_paths(g.project)
                        .or_else(|| self.comp.paths.get(&g.project).map(|f| &f.data[..])),
                    None => self.model.tree.as_ref().map(|t| &t.paths[..]),
                }
                .unwrap_or_default();
                best(paths, &t.query, |p| p)
                    .into_iter()
                    .filter(|p| !p.contains(char::is_control))
                    .map(|p| {
                        let (dir, name) = p.rsplit_once('/').unwrap_or(("", p));
                        Choice {
                            insert: mention(p),
                            prompt: None,
                            label: name.into(),
                            about: dir.into(),
                        }
                    })
                    .collect()
            }
            (_, None) if t.sign == '/' && self.model.cur_crew().is_some() => {
                self.own_choices(&CREW, &t.query)
            }
            (sign, Some(g)) => {
                let mut v = if sign == '/' {
                    let mine = self.prompts_for(g.project);
                    let mine: Vec<Choice> = best(&mine, &t.query, |p| &p.name)
                        .into_iter()
                        .map(|p| Choice {
                            insert: format!("/{}", p.name),
                            prompt: Some(p.id),
                            label: format!("/{}", p.name),
                            about: p.text.lines().next().unwrap_or_default().to_string(),
                        })
                        .collect();
                    let own = self.own_choices(&OWN, &t.query);
                    mine.into_iter().chain(own).collect()
                } else {
                    Vec::new()
                };
                let theirs = self.offers(g.kind).map_or(&[][..], |o| &o.commands);
                let theirs: Vec<CommandInfo> = theirs
                    .iter()
                    .filter(|c| c.name.starts_with(sign))
                    .filter(|c| sign != '/' || OWN.iter().all(|(n, _)| *n != c.name))
                    .cloned()
                    .collect();
                let hits = best(&theirs, &t.query, |c| c.name.trim_start_matches(sign));
                v.extend(hits.into_iter().map(command_choice));
                v
            }
            _ => Vec::new(),
        };
        // Done typing it: Enter should send, not complete.
        let typed = format!("{}{}", t.sign, t.query);
        let done =
            list.len() == 1 && list[0].prompt.is_none() && list[0].insert.trim_end() == typed;
        (!list.is_empty() && !done).then_some((t, list))
    }

    fn own_choices(&self, all: &[(&str, &str)], query: &str) -> Vec<Choice> {
        best(all, query, |c| c.0.trim_start_matches('/'))
            .into_iter()
            .map(|(n, a)| Choice {
                insert: format!("{n} "),
                prompt: None,
                label: n.to_string(),
                about: a.to_string(),
            })
            .collect()
    }

    /// Something was typed.
    pub(crate) fn composer_changed(&mut self, cx: &mut Context<Self>) {
        self.comp.sel = 0;
        self.comp.back = None;
        let s = self.input.read(cx);
        let t = trigger(&s.value(), s.cursor());
        if self.comp.dismissed != t.as_ref().map(|t| t.range.start) {
            self.comp.dismissed = None;
        }
        if !self.model.demo
            && let (Some(t), Some(g)) = (t, self.chat_target())
        {
            match t.sign {
                '@' => self.fetch_paths(g.project, cx),
                _ => self.fetch_offers(g.kind, cx),
            }
        }
        cx.notify();
    }

    pub(crate) fn pick_choice(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((t, list)) = self.choices(cx) else {
            return;
        };
        let Some(ch) = list.get(ix).cloned() else {
            return;
        };
        self.input.update(cx, |s, cx| {
            s.set_selected_range(t.range, cx);
            let typed = if ch.prompt.is_some() {
                String::new()
            } else {
                ch.insert
            };
            s.replace(typed, window, cx);
        });
        self.comp.sel = 0;
        if let Some(id) = ch.prompt {
            self.use_prompt(id, window, cx);
        }
        cx.notify();
    }

    // --------------------------------------------------------------- keys

    /// Enter. True when the box should not see it.
    pub(crate) fn key_enter(
        &mut self,
        shift: bool,
        now: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if shift {
            return false;
        }
        // Sent with Ctrl+Enter, a plain Enter is a new line, unless it picks
        // from an open list.
        let by_enter = crate::prefs::SEND.index() == 0;
        if !by_enter && !now && self.choices(cx).is_none() {
            return false;
        }
        let interrupt = now && by_enter;
        if !now && self.choices(cx).is_some() {
            self.pick_choice(self.comp.sel, window, cx);
        } else {
            self.submit(interrupt, window, cx);
        }
        true
    }

    pub(crate) fn key_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.choices(cx).is_some() {
            self.pick_choice(self.comp.sel, window, cx);
        }
    }

    pub(crate) fn key_escape(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((t, _)) = self.choices(cx) else {
            return false;
        };
        self.comp.dismissed = Some(t.range.start);
        cx.notify();
        true
    }

    /// ↑ and ↓: through the open list, or back through what was sent.
    pub(crate) fn key_move(
        &mut self,
        up: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some((_, list)) = self.choices(cx) {
            let n = list.len();
            self.comp.sel = (self.comp.sel + if up { n - 1 } else { 1 }) % n;
            cx.notify();
            return true;
        }
        let empty = self.input.read(cx).value().is_empty();
        if self.comp.back.is_none() && (!empty || !up) {
            return false;
        }
        // A message still waiting comes back out of the line to be changed.
        if up
            && empty
            && let Some(w) = self.waiting().last()
        {
            let n = w.n;
            self.take_back(n, cx);
            return true;
        }
        let said: Vec<String> = self
            .model
            .session
            .iter()
            .flat_map(|s| s.feed.iter().rev())
            .filter_map(|f| match f {
                FeedItem::User(t) if !t.is_empty() => Some(t.to_string()),
                _ => None,
            })
            .collect();
        let next = match (self.comp.back, up) {
            (None, _) => Some(0),
            (Some(i), true) => Some((i + 1).min(said.len().saturating_sub(1))),
            (Some(i), false) => i.checked_sub(1),
        };
        let text = next.and_then(|i| said.get(i)).cloned();
        if text.is_none() && up {
            return false;
        }
        self.set_text(text.unwrap_or_default(), window, cx);
        self.comp.back = next;
        true
    }

    // --------------------------------------------------------- text, files

    /// Fill the box, with the cursor at the end.
    pub(crate) fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let end = text.len();
        self.input.update(cx, |s, cx| {
            s.set_value(text, window, cx);
            s.set_selected_range(end..end, cx);
        });
        self.comp.back = None;
        cx.notify();
    }

    fn insert_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |s, cx| {
            let v = s.value();
            let at = s.selected_range().start;
            let gap = v
                .get(..at)
                .is_some_and(|b| !b.is_empty() && !b.ends_with(char::is_whitespace));
            s.replace(format!("{}{text}", if gap { " " } else { "" }), window, cx);
            s.focus(window, cx);
        });
    }

    /// Put a message that wasn't sent back in the box, before what is there.
    pub(crate) fn restore(&mut self, m: ChatMessage, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.input.read(cx).value().to_string();
        let text = match (m.text.is_empty(), now.trim().is_empty()) {
            (true, _) => now,
            (_, true) => m.text,
            _ => format!("{}\n\n{now}", m.text),
        };
        self.set_text(text, window, cx);
        for (i, p) in m.attachments.into_iter().enumerate() {
            let path = PathBuf::from(p);
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            let a = attached(path, name.unwrap_or_default());
            self.comp.files.insert(i, a);
        }
    }

    /// Keep each session's unsent message with it.
    pub(crate) fn settle_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.selected == self.comp.key {
            return;
        }
        let old = std::mem::replace(&mut self.comp.key, self.model.selected.clone());
        self.comp.dismissed = None;
        self.comp.back = None;
        // The first selection after the start: what was typed belongs to it.
        let Some(old) = old else { return };
        let text = self.input.read(cx).value().to_string();
        let files = std::mem::take(&mut self.comp.files);
        if old.is_empty() || (text.trim().is_empty() && files.is_empty()) {
            self.comp.drafts.remove(&old);
        } else {
            self.comp.drafts.insert(old, (text, files));
        }
        let new = self.comp.key.as_ref();
        let (text, files) = new
            .and_then(|k| self.comp.drafts.remove(k))
            .unwrap_or_default();
        self.comp.files = files;
        self.set_text(text, window, cx);
    }

    pub(crate) fn stamp(&mut self, what: &str) -> String {
        self.comp.made += 1;
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        format!("{what}-{ms}-{}", self.comp.made)
    }

    /// Only chats take images and files; crews get text.
    fn takes_files(&mut self) -> bool {
        if let Some(t) = self.chat_target() {
            let can = self.can(t.kind);
            // One that was never asked is given the benefit of the doubt: the
            // service says so if it can't.
            if can.known && !can.images && !can.pdfs {
                let name = agent_label(t.kind);
                crate::toast::error(
                    self,
                    format!(
                        "{name} takes text only. Files in the project can be mentioned with @."
                    ),
                );
                return false;
            }
            return true;
        }
        if self.model.cur_crew().is_none() {
            return true;
        }
        crate::toast::error(
            self,
            "A crew's goal is text only. Open a chat in a project to show an agent an image.",
        );
        false
    }

    /// Ctrl+V. True when the paste was taken.
    pub(crate) fn paste(
        &mut self,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let text: String = item
            .entries()
            .iter()
            .filter_map(|e| match e {
                ClipboardEntry::String(s) => Some(s.text().as_str()),
                _ => None,
            })
            .collect();
        if !text.trim().is_empty() {
            // Copied cells or paragraphs come with a picture of themselves:
            // the text is what was meant.
            if !is_long(&text) || self.model.demo || self.chat_target().is_none() {
                return false;
            }
            let name = self.stamp("pasted-text");
            match save(&format!("{name}.txt"), text.as_bytes()) {
                Ok(p) => {
                    let lines = text.lines().count();
                    let label = format!("Pasted text · {lines} lines");
                    self.comp.files.push(attached(p, label));
                    cx.notify();
                    return true;
                }
                Err(_) => return false,
            }
        }
        let mut taken = false;
        for e in item.entries() {
            match e {
                ClipboardEntry::Image(i) => {
                    taken = true;
                    if self.takes_files() {
                        self.add_image(i.bytes.clone(), cx);
                    }
                }
                ClipboardEntry::ExternalPaths(p) => {
                    taken = true;
                    self.add_paths(p.paths().to_vec(), window, cx);
                }
                ClipboardEntry::String(_) => {}
            }
        }
        cx.notify();
        taken
    }

    fn add_image(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let stamp = self.stamp("pasted-image");
        self.read_later(cx, move || {
            let r = match fit_image(&bytes)? {
                Some((b, ext)) => save(&format!("{stamp}.{ext}"), &b),
                None => {
                    let ext = match image::guess_format(&bytes) {
                        Ok(image::ImageFormat::Jpeg) => "jpg",
                        Ok(image::ImageFormat::Gif) => "gif",
                        Ok(image::ImageFormat::WebP) => "webp",
                        _ => "png",
                    };
                    save(&format!("{stamp}.{ext}"), &bytes)
                }
            };
            r.map(|p| attached(p, "Pasted image".into()))
        });
    }

    /// Add `a` to the draft of the chat `key`.
    pub(crate) fn add_attached(&mut self, key: Option<String>, a: Attached) {
        if self.comp.key == key || self.comp.key.is_none() {
            self.comp.files.push(a);
        } else {
            let k = key.unwrap_or_default();
            self.comp.drafts.entry(k).or_default().1.push(a);
        }
    }

    /// Read an attachment off the window's thread and add it to the draft it
    /// was meant for.
    fn read_later(
        &mut self,
        cx: &mut Context<Self>,
        read: impl FnOnce() -> Result<Attached, String> + Send + 'static,
    ) {
        self.comp.reading += 1;
        let key = self.model.selected.clone();
        let job = cx.background_executor().spawn(async move { read() });
        cx.spawn(async move |this, cx| {
            let r = job.await;
            let _ = this.update(cx, |this, cx| {
                this.comp.reading -= 1;
                match r {
                    Err(e) => crate::toast::error(this, e),
                    Ok(a) => this.add_attached(key, a),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Files that were picked, dropped or pasted. Those in the project are
    /// mentioned; images, PDFs and files from elsewhere are attached.
    pub(crate) fn add_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = match self.model.cur_project() {
            Some((p, s)) => {
                let here = p.project.box_name.is_none();
                let copy = s.and_then(|s| s.copy.as_ref()).filter(|c| c.is_ready());
                here.then(|| PathBuf::from(copy.map_or(&p.project.path, |c| &c.path)))
            }
            None => self.model.cur_crew().map(|c| c.crew.repo.clone()),
        };
        let project = self.model.cur_project().map(|(p, _)| &p.project);
        let on_box = project.and_then(|p| p.box_name.clone());
        let mut refused = false;
        for p in paths {
            let shown = is_image(&p) || p.extension().is_some_and(|e| e == "pdf");
            let inside = root.as_ref().and_then(|r| crate::changes::relative(r, &p));
            match inside {
                Some(r) if !shown || self.chat_target().is_none() => {
                    self.insert_text(&mention(&r), window, cx)
                }
                _ => {
                    if refused || !self.takes_files() {
                        refused = true;
                        continue;
                    }
                    if let Some(on) = &on_box {
                        crate::transfers::attach(self, on.clone(), p, cx);
                        continue;
                    }
                    let stamp = self.stamp("image");
                    self.read_later(cx, move || read_file(&p, &stamp));
                }
            }
        }
        self.focus_input(window, cx);
        cx.notify();
    }

    // ------------------------------------------------------------- sending

    pub(crate) fn waiting(&self) -> &[Waiting] {
        self.model.session.as_ref().map_or(&[], |s| &s.waiting)
    }

    /// Take a waiting message back into the box.
    pub(crate) fn take_back(&mut self, n: u64, cx: &mut Context<Self>) {
        let Some(id) = self.chat_target().and_then(|t| t.chat) else {
            return;
        };
        self.act_then(
            method::SESSION_UNQUEUE,
            json!({"id": id, "n": n}),
            "unqueue",
            None,
            |this, v, window, cx| {
                if let Ok(w) = serde_json::from_value::<Waiting>(v.clone()) {
                    this.restore(w.message, window, cx);
                    this.focus_input(window, cx);
                }
            },
            cx,
        );
    }

    /// Stop the answer and send a waiting message right away.
    pub(crate) fn send_waiting_now(&mut self, n: u64, cx: &mut Context<Self>) {
        let Some(id) = self.chat_target().and_then(|t| t.chat) else {
            return;
        };
        self.act_then(
            method::SESSION_UNQUEUE,
            json!({"id": id, "n": n}),
            "unqueue",
            None,
            move |this, v, _, cx| {
                if let Ok(w) = serde_json::from_value::<Waiting>(v.clone()) {
                    this.send_chat(id, w.message, true, cx);
                }
            },
            cx,
        );
    }

    pub(crate) fn stop_chat(&mut self, id: Id, cx: &mut Context<Self>) {
        self.act_then(
            method::SESSION_STOP,
            json!({"id": id}),
            "session",
            None,
            |this, v, window, cx| {
                // What was waiting behind it isn't lost.
                let dropped: Vec<Waiting> = serde_json::from_value(v.clone()).unwrap_or_default();
                for w in dropped.into_iter().rev() {
                    this.restore(w.message, window, cx);
                }
            },
            cx,
        );
    }

    /// Another agent takes over in the middle, right now.
    pub(crate) fn go_on_with(&mut self, id: Id, kind: SessionKind, cx: &mut Context<Self>) {
        self.act_then(
            method::SESSION_UPDATE,
            json!({"id": id, "kind": kind, "options": ChatOptions::default()}),
            "options",
            None,
            move |this, _, _, cx| {
                this.send_chat(id, "Go on where you left off.".into(), false, cx);
            },
            cx,
        );
    }

    /// The commands of [`OWN`]. True when `text` was one.
    pub(crate) fn own_command(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(t) = self.chat_target() else {
            return false;
        };
        let (cmd, arg) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let arg = arg.trim();
        let named = |a: &str| match a {
            "" | "default" => None,
            a => Some(a.to_string()),
        };
        match (cmd, arg) {
            ("/new", "") => {
                self.set_text(String::new(), window, cx);
                self.blank_chat(t.project, window, cx);
                return true;
            }
            ("/prompts", "") => self.go(crate::pages::Page::Prompts, cx),
            ("/plan", "") => self.set_mode(ChatMode::Plan, cx),
            ("/edit", "") => self.set_mode(ChatMode::Edit, cx),
            ("/ask", "") => self.set_mode(ChatMode::Ask, cx),
            ("/model", "") => self.toggle_picker(window, cx),
            // More words than a name is a message.
            ("/model" | "/effort", a) if !a.contains(char::is_whitespace) => {
                let mut o = t.options;
                if cmd == "/model" {
                    o.model = named(a);
                } else {
                    o.effort = named(a);
                }
                if let Err(e) = o.check() {
                    crate::toast::error(self, e);
                    cx.notify();
                    return true;
                }
                self.set_options(t.kind, o, cx);
            }
            _ => return false,
        }
        self.set_text(String::new(), window, cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_end(t: &str) -> Option<(char, usize, String)> {
        trigger(t, t.len()).map(|t| (t.sign, t.range.start, t.query))
    }

    #[test]
    fn finds_what_is_being_typed() {
        assert_eq!(at_end("look at @src/ma"), Some(('@', 8, "src/ma".into())));
        assert_eq!(at_end("a\n@"), Some(('@', 2, "".into())));
        assert_eq!(at_end("mail me@x.dev"), None);
        assert_eq!(at_end("@a done"), None);
        assert_eq!(at_end("/rev"), Some(('/', 0, "rev".into())));
        assert_eq!(at_end("see /rev"), None);
        assert_eq!(at_end("/usr/bin"), None);
        assert_eq!(at_end("use $pd"), Some(('$', 4, "pd".into())));
        // Only up to the cursor, and after a wide space.
        assert_eq!(trigger("@abc", 2).unwrap().query, "a");
        assert_eq!(at_end("é\u{3000}@x"), Some(('@', 5, "x".into())));
        assert_eq!(trigger("é", 1), None);
    }

    /// The app goes by what the service says of the place the project is in.
    #[gpui::test]
    fn asking_first_where_it_cant_plans_and_says_why(cx: &mut gpui::TestAppContext) {
        use crate::model::{Fleet, Model};
        let codex = mellifer_core::agents::built_in()[1].clone();
        let here = |waits: bool| {
            let mut a: mellifer_core::AgentHere = serde_json::from_value(json!(codex)).unwrap();
            a.agent.can.on_this_computer(codex.id, waits);
            vec![a]
        };
        crate::agents::set("ask-cant", here(true));
        crate::agents::set("ask-can", here(false));
        cx.update(crate::components);
        for (place, does) in [("ask-cant", ChatMode::Plan), ("ask-can", ChatMode::Ask)] {
            let project = json!({"id": 1, "name": "web", "path": "/web", "box_name": place,
                "sessions": [{"id": 1, "project_id": 1, "kind": "codex", "title": "x",
                    "options": {"mode": "ask"}, "state": "idle",
                    "created_at": 0, "updated_at": 0}]});
            let fleet = Fleet {
                projects: vec![serde_json::from_value(project).unwrap()],
                ..Default::default()
            };
            let model = Model {
                fleet: Some(std::sync::Arc::new(fleet)),
                selected: Some("chat:1".into()),
                session: Some(Default::default()),
                ..Default::default()
            };
            let (view, cx) = cx.add_window_view(|window, cx| {
                MainView::new(crate::live::Backend::showing(model), window, cx)
            });
            view.update(cx, |v, _| {
                let kind = SessionKind::Codex;
                let can = does == ChatMode::Ask;
                assert_eq!(v.chat_target().unwrap().options.mode, does);
                assert_eq!(v.modes(kind).contains(&ChatMode::Ask), can);
                assert_eq!(v.mode_reason().is_none(), can);
                let set = ChatOptions {
                    mode: ChatMode::Ask,
                    ..Default::default()
                };
                assert_eq!(v.fitted(kind, set).mode, does);
                // Never more than was set.
                assert_eq!(v.fitted(kind, ChatOptions::default()).mode, ChatMode::Edit);
            });
        }
    }

    #[test]
    fn names_beat_folders() {
        let all = [
            "main/other.rs",
            "src/domain.rs",
            "src/main.rs",
            "m/a/i/n",
            "zzz",
        ]
        .map(String::from);
        let hits = best(&all, "Main", |p| p);
        assert_eq!(
            hits,
            ["src/main.rs", "src/domain.rs", "main/other.rs", "m/a/i/n"]
        );
        assert_eq!(best(&all, "", |p| p).len(), 5);
    }

    #[test]
    fn mentions_with_spaces_are_quoted() {
        assert_eq!(mention("a/b.rs"), "@a/b.rs ");
        assert_eq!(mention("a b.rs"), "@\"a b.rs\" ");
    }

    #[test]
    fn long_pastes_are_told_apart() {
        assert!(!is_long("one\ntwo"));
        assert!(is_long(&"x\n".repeat(41)));
        assert!(is_long(&"x".repeat(3001)));
    }

    #[test]
    fn images_are_made_to_fit() {
        let encode = |f, w, h| {
            // Noise, so that it doesn't compress away.
            let mut n = 1u32;
            let img = image::RgbImage::from_fn(w, h, |_, _| {
                n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                image::Rgb([(n >> 8) as u8, (n >> 16) as u8, (n >> 24) as u8])
            });
            let mut out = std::io::Cursor::new(Vec::new());
            img.write_to(&mut out, f).unwrap();
            out.into_inner()
        };
        let small = encode(image::ImageFormat::Png, 8, 8);
        assert_eq!(fit_image(&small).unwrap(), None);
        let (b, ext) = fit_image(&encode(image::ImageFormat::Bmp, 8, 8))
            .unwrap()
            .unwrap();
        assert_eq!(ext, "png");
        assert_eq!(image::guess_format(&b).unwrap(), image::ImageFormat::Png);
        let big = encode(image::ImageFormat::Bmp, 2400, 1200);
        let (b, ext) = fit_image(&big).unwrap().unwrap();
        assert_eq!(ext, "jpg");
        assert!(b.len() <= MAX_IMAGE);
        assert_eq!(image::load_from_memory(&b).unwrap().width(), MAX_EDGE);
        assert!(fit_image(b"hello").is_err());
    }
}
