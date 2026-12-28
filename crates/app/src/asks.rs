//! What an agent asks before it acts: a card over the message box with
//! exactly what it wants to do, and the answers it offers.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, AppContext, Bounds, ClickEvent, Context, Div, Entity, FontWeight,
    InteractiveElement, IntoElement, ParentElement, Pixels, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div, point, prelude::FluentBuilder,
};
use gpui_component::input::{Input, InputEvent, InputState};
use mellifer_core::{Id, SessionState};
use mellifer_protocol::ChatMessage;
use mellifer_protocol::agents::{
    self as proto, Allowed, AskKind, Choice, FileEdit, Means, Question,
};
use mellifer_ui::{BtnKind, button_sm, c, ca, color::*, mono_text, px, rd, text, ts};
use serde_json::json;

use crate::model::{FeedItem, Model};
use crate::view::{MainView, tip};

/// Lines of a file or a command that are drawn. What is longer can't be
/// allowed here.
const LINES: usize = 2000;
/// How high the part that scrolls is, before the user opens it.
const HIGH: f32 = 260.;
/// In a lower one than this nobody reads.
const LOW: f32 = 40.;
/// In a pane lower than this the card takes less room for itself.
const SMALL: f32 = 300.;
/// The height of a line in it.
const LINE_HIGH: f32 = 20.;
/// More spaces in a row than this are told by their number.
const SPACES: usize = 40;
/// Unchanged lines around a change.
const AROUND: usize = 3;
/// A key or a click before the user can have read the question isn't meant for
/// it, but for what was there before.
const UNREAD: Duration = Duration::from_millis(600);

/// Which question: its goal or chat, and its id there.
type Key = (Option<Id>, Id, String);

fn key_of(q: &Question) -> Key {
    (q.goal, q.session, q.id.clone())
}

/// Mellifer asks it, before an agent starts.
fn is_start(q: &Question) -> bool {
    q.id.starts_with(proto::START)
}

/// How much of a question the user has seen.
#[derive(Clone, Copy)]
struct Seen {
    since: Instant,
    /// Its first line was on screen, and its last one.
    top: bool,
    end: bool,
    /// A part of it isn't drawn at all.
    lacks: bool,
}

impl Seen {
    fn new(since: Instant, lacks: bool) -> Seen {
        Seen {
            since,
            top: false,
            end: false,
            lacks,
        }
    }

    /// It is drawn with this much of it over and under the edges. In a low
    /// pane the edges themselves can be out of sight: `whole` says they aren't.
    fn look(&mut self, over: f32, under: f32, whole: bool) {
        self.top |= whole && lines_in(over) == 0;
        self.end |= whole && lines_in(under) == 0;
    }

    /// Nobody says yes to what they can't have read, and nothing at all to
    /// what came up only now.
    fn takes(&self, yes: bool, now: Instant) -> bool {
        now.duration_since(self.since) >= UNREAD && (!yes || self.read())
    }

    fn read(&self) -> bool {
        self.top && self.end && !self.lacks
    }
}

/// A question on screen, in one pane.
struct Shown {
    seen: Seen,
    scroll: ScrollHandle,
    /// The user wants more of it at once.
    open: bool,
    /// How high the part that scrolls may be, closed and opened.
    high: (f32, f32),
    /// The pane is low.
    small: bool,
    /// Not even a few lines of it have room in the pane.
    tight: bool,
}

impl Shown {
    fn new(lacks: bool) -> Shown {
        Shown {
            seen: Seen::new(Instant::now(), lacks),
            scroll: ScrollHandle::new(),
            open: false,
            high: (HIGH, HIGH),
            small: false,
            tight: false,
        }
    }

    /// The same as [`Shown::fit`] for one that stands in a page: it can be
    /// scrolled there, and only what is in the window was seen.
    fn fit_page(&mut self, window: gpui::Size<Pixels>, opened: f32) {
        let z = mellifer_ui::zoom();
        self.high = (HIGH * z, opened.max(HIGH * z));
        let well = self.scroll.bounds();
        let whole = well.top() >= px(0.) && well.bottom() <= window.height;
        if let Some(under) = self.below() {
            let over = -f32::from(self.scroll.offset().y);
            self.seen.look(over, under, whole);
        }
    }

    /// How much of it is below the edge. `None`: it wasn't drawn yet.
    fn below(&self) -> Option<f32> {
        let drawn = self.scroll.bounds().size.height > px(0.);
        let below = self.scroll.max_offset().y + self.scroll.offset().y;
        drawn.then(|| f32::from(below).max(0.))
    }

    /// The pane shows `room`, and the message box with this question is `tall`.
    fn fit(&mut self, room: Bounds<Pixels>, tall: Pixels, opened: f32) {
        let z = mellifer_ui::zoom();
        let well = self.scroll.bounds();
        let around = f32::from(tall - well.size.height);
        let most = f32::from(room.size.height) - around - 8.;
        let within = |h: f32| h.min(most).max(LOW * z);
        self.high = (within(HIGH * z), within(opened.max(HIGH * z)));
        self.small = f32::from(room.size.height) < SMALL * z;
        let edge = gpui::px(1.);
        let whole = well.top() >= room.top() - edge && well.bottom() <= room.bottom() + edge;
        let under = self.below();
        // The line that says so takes room too. Once it is there it stays until
        // there is enough with it, or the two would take turns for ever.
        let enough = most >= LOW * z;
        self.tight = under.is_some() && (!whole || (self.tight && !enough));
        if let Some(under) = under {
            let over = -f32::from(self.scroll.offset().y);
            self.seen.look(over, under, whole);
        }
    }
}

/// How many lines are in `below`. Less than the space under the last line is
/// none.
fn lines_in(below: f32) -> usize {
    match below {
        b if b < 8. * mellifer_ui::zoom() => 0,
        b => (b / LINE_HIGH / mellifer_ui::zoom()).ceil().max(1.) as usize,
    }
}

/// Whether more belongs to it than the card draws.
fn lacks(q: &Question) -> bool {
    q.cut
        || q.command
            .as_ref()
            .is_some_and(|c| c.lines().count() > LINES)
        || q.edits.iter().any(|e| e.cut || lines(e).len() > LINES)
}

fn is_yes(m: Means) -> bool {
    !matches!(m, Means::No | Means::Never)
}

#[derive(Default)]
pub struct State {
    /// Answered here, and not yet gone from the service's list.
    answered: HashSet<Key>,
    /// The questions on screen, by pane.
    shown: HashMap<(u64, Key), Shown>,
    /// The one each pane drew last.
    last: HashMap<u64, Key>,
    /// What can be seen of each pane that has a message box.
    pub(crate) room: std::rc::Rc<std::cell::RefCell<HashMap<u64, Bounds<Pixels>>>>,
    /// How high an opened one may be.
    tall: f32,
    /// Where the user writes why not, and for which question in which pane.
    why: Option<((u64, Key), Entity<InputState>)>,
    /// What is allowed for good, for the project whose settings are open.
    allowed: Option<(Id, Vec<Allowed>)>,
    /// When the files that start programs were allowed there, and by whom.
    starts: Option<(Id, Vec<proto::AllowedStarts>)>,
}

/// The questions of chat `id`, oldest first.
pub fn of(m: &Model, id: Id) -> impl Iterator<Item = &Question> {
    let all = m.fleet.iter().flat_map(|f| &f.questions);
    all.filter(move |q| q.goal.is_none() && q.session == id)
}

/// Text from an agent, without what could hide, reorder or push away a part
/// of it.
fn plain(t: &str) -> String {
    let mut out = String::new();
    let mut spaces = 0;
    let gap = |out: &mut String, n: &mut usize| {
        match std::mem::take(n) {
            n if n > SPACES => out.push_str(&format!(" [{n} spaces] ")),
            n => out.extend(std::iter::repeat_n(' ', n)),
        };
    };
    for ch in t.chars() {
        if matches!(ch, ' ' | '\t') {
            spaces += 1;
            continue;
        }
        gap(&mut out, &mut spaces);
        out.push(match ch {
            ch if ch.is_control() || hides(ch) => '\u{fffd}',
            ch => ch,
        });
    }
    gap(&mut out, &mut spaces);
    out
}

/// The same for several lines. `None`: there is nothing to read.
fn plain_lines(t: &str) -> Option<String> {
    let all: Vec<String> = t.trim().lines().map(plain).collect();
    (!t.trim().is_empty()).then(|| all.join("\n"))
}

/// Letters that take no room, look like none, or turn the ones around them.
fn hides(ch: char) -> bool {
    (ch.is_whitespace() && ch != ' ')
        || matches!(
            ch,
            '\u{115f}' | '\u{1160}' | '\u{2800}' | '\u{3164}' | '\u{ffa0}'
        )
        || matches!(ch, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{2069}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// What it wants, after its name.
fn wants(q: &Question) -> String {
    // One file can have several changes.
    let changed: HashSet<&String> = q.edits.iter().map(|e| &e.path).collect();
    let files = changed.len().max(q.paths.len());
    match q.kind {
        AskKind::Command if !q.shell.is_empty() => {
            format!("wants to run a command in {}", plain(&q.shell))
        }
        AskKind::Command => "wants to run a command".into(),
        AskKind::Edit if files > 1 => format!("wants to change {files} files"),
        AskKind::Edit => "wants to change a file".into(),
        AskKind::Read if files > 1 => format!("wants to read {files} files"),
        AskKind::Read => "wants to read a file".into(),
        AskKind::Other => "asks before it goes on".into(),
    }
}

/// Its first line. Before a start it is Mellifer that asks, not the agent.
fn title_of(q: &Question, who: &str) -> String {
    match is_start(q) {
        true => format!("Before {who} starts: allow this project's files?"),
        false => format!("{who} {}", wants(q)),
    }
}

/// What a choice says on its button. Two of the same kind keep the agent's
/// own words, or nobody could tell them apart.
fn says(ch: &Choice, all: &[Choice]) -> String {
    let own = || plain(&ch.name);
    if ch.means != Means::Unclear && all.iter().filter(|o| o.means == ch.means).count() > 1 {
        return own();
    }
    match ch.means {
        Means::Once => "Allow once".into(),
        Means::Always => "Always in this chat".into(),
        Means::No => "Don't allow".into(),
        Means::Never => "Never allow".into(),
        Means::Unclear => own(),
    }
}

/// A line of a change: `+`, `-` or a space, and its text.
type Line = (char, String);

/// What turns `old` into `new`, with a few lines around it.
fn lines(e: &FileEdit) -> Vec<Line> {
    let new: Vec<&str> = e.new.lines().collect();
    let Some(old) = &e.old else {
        return new.iter().map(|l| ('+', plain(l))).collect();
    };
    let old: Vec<&str> = old.lines().collect();
    let same = |a: usize, b: usize| old[a] == new[b];
    let most = old.len().min(new.len());
    let head = (0..most).take_while(|&i| same(i, i)).count();
    let tail = (0..most - head)
        .take_while(|&i| same(old.len() - 1 - i, new.len() - 1 - i))
        .count();
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    let mut out: Vec<Line> = old[..head].iter().map(|l| (' ', plain(l))).collect();
    out.extend(between(a, b));
    out.extend(old[old.len() - tail..].iter().map(|l| (' ', plain(l))));
    fold(out)
}

/// The shortest way from `a` to `b`, for parts that aren't huge.
fn between(a: &[&str], b: &[&str]) -> Vec<Line> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    if a.len() * b.len() <= 1_000_000 {
        // Longest common lines from each place to the end.
        let w = b.len() + 1;
        let mut len = vec![0u32; (a.len() + 1) * w];
        for x in (0..a.len()).rev() {
            for y in (0..b.len()).rev() {
                len[x * w + y] = if a[x] == b[y] {
                    len[(x + 1) * w + y + 1] + 1
                } else {
                    len[(x + 1) * w + y].max(len[x * w + y + 1])
                };
            }
        }
        while i < a.len() && j < b.len() {
            if a[i] == b[j] {
                out.push((' ', plain(a[i])));
                (i, j) = (i + 1, j + 1);
            } else if len[(i + 1) * w + j] >= len[i * w + j + 1] {
                out.push(('-', plain(a[i])));
                i += 1;
            } else {
                out.push(('+', plain(b[j])));
                j += 1;
            }
        }
    }
    out.extend(a[i..].iter().map(|l| ('-', plain(l))));
    out.extend(b[j..].iter().map(|l| ('+', plain(l))));
    out
}

/// Leave out the unchanged lines far from any change; `…` says how many.
fn fold(all: Vec<Line>) -> Vec<Line> {
    let near: Vec<bool> = (0..all.len())
        .map(|i| {
            let from = i.saturating_sub(AROUND);
            let to = (i + AROUND + 1).min(all.len());
            all[from..to].iter().any(|l| l.0 != ' ')
        })
        .collect();
    let mut out: Vec<Line> = Vec::new();
    let mut left = 0;
    for (l, near) in all.into_iter().zip(near) {
        if near {
            if left > 0 {
                out.push(('…', skipped(left)));
                left = 0;
            }
            out.push(l);
        } else {
            left += 1;
        }
    }
    if left > 0 {
        out.push(('…', skipped(left)));
    }
    out
}

fn skipped(n: usize) -> String {
    match n {
        1 => "1 line as it was".into(),
        n => format!("{n} lines as they were"),
    }
}

impl MainView {
    /// The question the chat on screen waits with, and how many there are.
    pub(crate) fn question(&self) -> Option<(&Question, usize)> {
        let (_, Some(s)) = self.model.cur_project()? else {
            return None;
        };
        let open = |q: &&Question| !self.asks.answered.contains(&key_of(q));
        let n = of(&self.model, s.id).filter(open).count();
        Some((of(&self.model, s.id).find(open)?, n))
    }

    /// Remember since when the question is there, and what of it was on screen.
    /// Before each frame.
    pub(crate) fn settle_question(&mut self, window: &Window) {
        self.asks.tall = f32::from(window.viewport_size().height) * 0.5;
        let pane = self.pane_id();
        let now = self.question();
        let now = now.map(|(q, _)| (key_of(q), lacks(q)));
        if now.is_none() {
            self.asks.last.remove(&pane);
        }
        if let Some((k, lacks)) = now {
            let key = (pane, k.clone());
            let all = &mut self.asks.shown;
            all.entry(key.clone()).or_insert_with(|| Shown::new(lacks));
            let again = self.asks.last.insert(pane, k.clone()) != Some(k);
            let room = self.asks.room.borrow().get(&pane).copied();
            let tall = self.box_tall.borrow().get(&pane).copied();
            let opened = self.asks.tall;
            if let Some(s) = self.asks.shown.get_mut(&key) {
                if again {
                    s.seen.since = Instant::now();
                }
                if let (Some(room), Some(tall)) = (room, tall) {
                    s.fit(room, tall, opened);
                }
                if s.below().is_none() {
                    // Only the frame after it is drawn knows how long it is.
                    window.request_animation_frame();
                }
            }
        }
        let any = !self.asks.answered.is_empty() || !self.asks.shown.is_empty();
        if any && let Some(f) = &self.model.fleet {
            let there: HashSet<_> = f.questions.iter().map(key_of).collect();
            self.asks.answered.retain(|k| there.contains(k));
            self.asks.shown.retain(|k, _| there.contains(&k.1));
            if self
                .asks
                .why
                .as_ref()
                .is_some_and(|w| !there.contains(&w.0.1))
            {
                self.asks.why = None;
            }
        }
    }

    /// The same for the questions of goals, which stand in their cards.
    /// Before each frame of their page.
    pub(crate) fn settle_goals(&mut self, window: &Window) {
        let pane = self.pane_id();
        self.asks.tall = f32::from(window.viewport_size().height) * 0.5;
        let all = self.model.fleet.iter().flat_map(|f| &f.questions);
        let all = all.filter(|q| q.goal.is_some());
        let all: Vec<_> = all.map(|q| ((pane, key_of(q)), lacks(q))).collect();
        for (key, lacks) in all {
            let shown = self.asks.shown.entry(key);
            let shown = shown.or_insert_with(|| Shown::new(lacks));
            shown.fit_page(window.viewport_size(), self.asks.tall);
            if shown.below().is_none() {
                window.request_animation_frame();
            }
        }
    }

    /// What goal `id` waits with, for its card.
    pub(crate) fn goal_question(&self, id: Id, cx: &mut Context<Self>) -> Option<Div> {
        let all = self.model.fleet.iter().flat_map(|f| &f.questions);
        let mut all = all.filter(|q| q.goal == Some(id));
        let q = all.find(|q| !self.asks.answered.contains(&key_of(q)))?;
        Some(self.card_of(q, 1, cx)?.max_w_full())
    }

    /// Whether goal `id` waits with a question.
    pub(crate) fn goal_asks(&self, id: Id) -> bool {
        let mut all = self.model.fleet.iter().flat_map(|f| &f.questions);
        all.any(|q| q.goal == Some(id) && !self.asks.answered.contains(&key_of(q)))
    }

    /// Answer with what `means` that, by a key.
    pub(crate) fn answer_by_key(&mut self, means: Means, cx: &mut Context<Self>) {
        let Some((q, _)) = self.question() else {
            return;
        };
        let Some(ch) = by_key(q, means) else { return };
        let (key, choice) = (key_of(q), ch.id.clone());
        self.answer((self.pane_id(), key), choice, String::new(), cx);
    }

    /// Ask why not, in the card.
    fn ask_why(&mut self, key: (u64, Key), window: &mut Window, cx: &mut Context<Self>) {
        let hint = "Why not, or what to do instead";
        let s = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        cx.subscribe_in(&s, window, |v, _, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                v.send_why(cx);
            }
        })
        .detach();
        s.update(cx, |s, cx| s.focus(window, cx));
        self.asks.why = Some((key, s));
        cx.notify();
    }

    fn send_why(&mut self, cx: &mut Context<Self>) {
        let Some((key, s)) = self.asks.why.take() else {
            return;
        };
        let why = s.read(cx).value().trim().to_string();
        let q = self.question_at(&key.1);
        let no = q.and_then(|q| q.choices.iter().find(|c| c.means == Means::No));
        if let Some(choice) = no.map(|c| c.id.clone()) {
            self.answer(key, choice, why, cx);
        }
    }

    /// The commands of a project that are allowed for good, once they came.
    pub(crate) fn allowed(&self, project: Id) -> &[Allowed] {
        match &self.asks.allowed {
            Some((id, all)) if *id == project => all,
            _ => &[],
        }
    }

    pub(crate) fn load_allowed(&mut self, project: Id, cx: &mut Context<Self>) {
        let p = json!(proto::AllowedParams {
            project_id: project
        });
        self.act_then(
            proto::ALLOWED,
            p,
            "allowed",
            None,
            move |v, a, _, cx| {
                let all = serde_json::from_value(a.clone()).unwrap_or_default();
                v.asks.allowed = Some((project, all));
                cx.notify();
            },
            cx,
        );
    }

    pub(crate) fn load_starts(&mut self, project: Id, path: &str, cx: &mut Context<Self>) {
        let p = json!(proto::FolderParams { path: path.into() });
        let then =
            move |v: &mut Self, a: &serde_json::Value, _: &mut Window, cx: &mut Context<Self>| {
                let all = serde_json::from_value(a.clone()).unwrap_or_default();
                v.asks.starts = Some((project, all));
                cx.notify();
            };
        self.act_then(proto::ALLOWED_STARTS, p, "allowed-starts", None, then, cx);
    }

    /// The last times that a project's files were allowed to start programs.
    pub(crate) fn starts_said(&self, project: Id, now: i64) -> Vec<String> {
        const MOST: usize = 4;
        let all = self.asks.starts.iter().filter(|s| s.0 == project);
        let all = all.flat_map(|s| s.1.iter().take(MOST));
        all.map(|a| {
            let by = match &*a.by {
                "" => String::new(),
                by => format!(" by {}", plain(by)),
            };
            let when = crate::library_sheets::moment(a.at, now);
            let more = match a.files.len() {
                0 | 1 => String::new(),
                n => format!(" and {} more", n - 1),
            };
            let first = a.files.first().map(|f| plain(f)).unwrap_or_default();
            format!("Allowed {when}{by}: {first}{more}")
        })
        .collect()
    }

    /// The list in the project's settings. Nothing when there is nothing.
    pub(crate) fn allowed_list(&self, project: Id, cx: &mut Context<Self>) -> Option<AnyElement> {
        let all = self.allowed(project);
        if all.is_empty() {
            return None;
        }
        let mut list = div().id("allowed").max_h(px(190.)).overflow_y_scroll();
        for a in all {
            let id = a.id;
            let mut cmd = plain(&a.command.replace('\n', " ⏎ "));
            if a.prefix {
                cmd.push_str(" …");
            }
            let place = match a.session_id {
                None => "every chat".to_string(),
                Some(s) => {
                    let chats = self.model.fleet.iter().flat_map(|f| &f.projects);
                    let mut chats = chats.flat_map(|p| &p.sessions);
                    let title = chats.find(|c| c.id == s).map(|c| plain(&c.title));
                    title.unwrap_or_else(|| "one chat".into())
                }
            };
            let who = match a.agent.as_str() {
                "codex" => "Codex",
                "claude" => "Claude",
                _ => "Claude in PowerShell",
            };
            let mut about = format!("{who}, {place}");
            if !a.folder.is_empty() {
                about = format!("{about}, in {}", plain(&a.folder));
            }
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .py(px(6.))
                    .child(crate::view::clipped(mono_text(cmd.clone(), 12.5, INK2)).flex_1())
                    .child(
                        crate::view::clipped(text(about, 12.5, DIM))
                            .max_w(px(200.))
                            .flex_none(),
                    )
                    .child(
                        button_sm(BtnKind::Ghost)
                            .id(("allowed-off", id as usize))
                            .flex_none()
                            .cursor_pointer()
                            .text_color(c(INK2))
                            .tooltip(tip(cmd))
                            .child("Ask again")
                            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                                let p = json!(proto::ForgetParams { id });
                                v.act(proto::FORGET, p, "answer", |_| None, cx);
                                if let Some((_, all)) = &mut v.asks.allowed {
                                    all.retain(|a| a.id != id);
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        Some(list.into_any_element())
    }

    fn question_at(&self, key: &Key) -> Option<&Question> {
        let mut all = self.model.fleet.iter().flat_map(|f| &f.questions);
        all.find(|q| key_of(q) == *key)
    }

    /// Answer the question that was drawn as `at`: in that pane, and no other
    /// that came since.
    fn answer(&mut self, at: (u64, Key), choice: String, reason: String, cx: &mut Context<Self>) {
        let shown = self.asks.shown.get(&at).map(|s| s.seen);
        let key = at.1;
        let q = self.question_at(&key);
        let means = q.and_then(|q| q.choices.iter().find(|c| c.id == choice));
        // By a button or a key, here is the one way to an answer.
        let yes = means.is_none_or(|c| is_yes(c.means));
        if !shown.is_some_and(|s| s.takes(yes, Instant::now())) {
            return;
        }
        if !self.asks.answered.insert(key.clone()) {
            return;
        }
        let p = proto::AnswerParams {
            id: key.1,
            goal: key.0,
            question: key.2.clone(),
            choice,
            reason,
            by: proto::BY_APP.into(),
        };
        self.act(proto::ANSWER, json!(p), "answer", |_| None, cx);
        // It comes back if it is still open after a while: the call failed.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let _ = this.update(cx, |v, cx| {
                if v.asks.answered.remove(&key) {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The card. It stands right above the message box.
    pub(crate) fn question_card(&self, cx: &mut Context<Self>) -> Option<Div> {
        let Some((q, n)) = self.question() else {
            return self.again_card(cx);
        };
        self.card_of(q, n, cx)
    }

    fn card_of(&self, q: &Question, n: usize, cx: &mut Context<Self>) -> Option<Div> {
        let key = (self.pane_id(), key_of(q));
        let shown = self.asks.shown.get(&key)?;
        let who = crate::projects::agent_label(q.agent);
        let head = div()
            .flex()
            .items_center()
            .gap(px(9.))
            .child(
                div()
                    .relative()
                    .size(px(10.))
                    .flex_none()
                    .child(crate::launcher::hex_of(4.5, Some(INK), INK)),
            )
            .child(
                crate::view::clipped(
                    text(title_of(q, who), 14., INK).font_weight(FontWeight::MEDIUM),
                )
                .flex_1(),
            )
            .when(n > 1, |d| {
                d.child(text(format!("1 of {n}"), 12.5, DIM).flex_none())
            });
        let (closed, opened) = shown.high;
        // All that is said about it scrolls, so that the pane always has room
        // for the buttons.
        let all = div()
            .id(SharedString::from(format!("ask-{:?}", key_of(q))))
            .max_h(gpui::px(if shown.open { opened } else { closed }))
            .overflow_y_scroll()
            .track_scroll(&shown.scroll)
            .flex()
            .flex_col()
            .gap(px(10.));
        let mut body = div()
            .flex_none()
            .rounded(rd(8.))
            .bg(c(WELL))
            .border_1()
            .border_color(c(LINE));
        let mut any = false;
        if let Some(cmd) = &q.command {
            any = true;
            let mut all = div().px(px(12.)).py(px(9.)).flex().flex_col();
            for l in cmd.lines().take(LINES) {
                all = all.child(
                    mono_text(plain(l), 13., INK)
                        .line_height(ts(20.))
                        .min_h(px(20.)),
                );
            }
            body = body.child(all);
        }
        for e in &q.edits {
            any = true;
            body = body.child(change(e));
        }
        let named = |p: &&String| !q.edits.iter().any(|e| e.path == **p);
        // A command says itself which files it means.
        let rest: Vec<&String> = q.paths.iter().filter(named).collect();
        if !rest.is_empty() && q.command.is_none() {
            any = true;
            let mut all = div().px(px(12.)).py(px(9.)).flex().flex_col();
            for p in rest {
                all = all.child(mono_text(plain(p), 13., INK).line_height(ts(20.)));
            }
            body = body.child(all);
        }
        let place = (!q.folder.is_empty() && matches!(q.kind, AskKind::Command | AskKind::Other))
            .then(|| {
                let on = match q.machine.as_str() {
                    "" => "this computer".to_string(),
                    b => format!("the box {}", plain(b)),
                };
                text(format!("On {on}, in {}", plain(&q.folder)), 12.5, MUTE).line_height(ts(18.))
            });
        let cut = shown.seen.lacks.then(|| {
            let t = "This isn't all of it, so it can't be allowed here. Say no, and ask for it in \
                     smaller steps.";
            text(t, 13., AMB).line_height(ts(19.))
        });
        // The first line of the card says it.
        let title = match is_start(q) {
            true => String::new(),
            false => plain(q.title.trim()),
        };
        // Its own words: they explain, but only what is above will happen.
        let words = (!title.is_empty() && q.command.as_deref() != Some(title.as_str()))
            // Beside what it does, it is only what the agent says about it.
            .then(|| match any {
                true => (format!("It says: {title}"), MUTE),
                false => (title, INK2),
            })
            .map(|(t, ink)| text(t, 13., ink).line_height(ts(19.)));
        // It scrolls with the rest: rights and places are told in it.
        let mut boxed = any;
        if let Some(t) = plain_lines(&q.detail) {
            boxed = true;
            let more = text(t, 13., MUTE)
                .line_height(ts(19.))
                .px(px(12.))
                .py(px(9.));
            body = body.child(more.when(any, |d| d.border_t_1().border_color(c(LINE))));
        }
        let below = lines_in(shown.below().unwrap_or(0.));
        let tight = shown.tight.then(|| {
            text("Make this pane higher to read all of it.", 13., AMB)
                .font_weight(FontWeight::MEDIUM)
        });
        let rest = (below > 0 && !shown.tight).then(|| {
            let lines = if below == 1 { "line" } else { "lines" };
            // Opened, a low pane may have no more room than before.
            let (what, open) = match shown.open || opened - closed < LINE_HIGH {
                false => ("Show more", false),
                true => ("Next", true),
            };
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    text(format!("{below} more {lines} below"), 13., AMB)
                        .font_weight(FontWeight::MEDIUM),
                )
                .child(
                    button_sm(BtnKind::Default)
                        .id("ask-more")
                        .debug_selector(|| "ask-more".into())
                        .flex_none()
                        .cursor_pointer()
                        .child(what)
                        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            let Some(s) = v.asks.shown.get_mut(&key) else {
                                return;
                            };
                            s.open |= !open;
                            if open {
                                let page = s.scroll.bounds().size.height * 0.85;
                                let y = s.scroll.offset().y - page;
                                let end = -s.scroll.max_offset().y;
                                s.scroll.set_offset(point(px(0.), y.max(end)));
                            }
                            cx.notify();
                        })),
                )
        });
        let vague = (!any && q.detail.trim().is_empty()).then(|| {
            text(
                "It doesn't say more than this. Ask it in the chat if you aren't sure.",
                12.5,
                MUTE,
            )
        });
        let outside = q.outside.then(|| {
            text(
                "Outside of the project's folder, or a hidden file in it.",
                13.,
                AMB,
            )
        });
        let rest = tight.or(rest);
        let (out, within, rest, beside) = match shown.small {
            false => (Some(head), None, rest, None),
            true => (None, Some(head.flex_none()), None, rest),
        };
        Some(
            div()
                .w_full()
                .max_w(crate::looks::chat_width())
                .mx_auto()
                .mb(px(8.))
                .p(px(if shown.small { 8. } else { 12. }))
                .rounded(rd(12.))
                // The light goes on behind it, and this has to be read.
                .bg(ca(RAI, 0.96))
                .border_1()
                .border_color(c(BORDER_HOLD))
                .flex()
                .flex_col()
                .gap(px(if shown.small { 6. } else { 10. }))
                .children(out)
                .child(
                    all.children(within)
                        .when(boxed, |d| d.child(body))
                        .children(outside.map(|d| d.flex_none()))
                        .children(place.map(|d| d.flex_none()))
                        .children(cut.map(|d| d.flex_none()))
                        .children(words.map(|d| d.flex_none()))
                        .children(vague.map(|d| d.flex_none()))
                        .children(own_code(q).map(|d| d.flex_none())),
                )
                .children(rest)
                .child(self.answers(q, cx).children(beside))
                .children(self.why_not(q, cx)),
        )
    }

    /// The agent died with the message, and nobody knows what it did with it:
    /// the user says whether it goes out again.
    fn again_card(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (_, s) = self.model.cur_project()?;
        let s = s?;
        let e = s.error.as_ref()?;
        let unsent = e.contains(mellifer_core::asks::NOT_SENT);
        let unsure = e.contains(mellifer_core::asks::UNSURE);
        if s.state != SessionState::Failed || !(unsure || unsent) {
            return None;
        }
        let m = last_message(&self.model.session.as_ref()?.feed)?;
        let id = s.id;
        let say = match unsent {
            true => "Your last message was not sent.",
            false => "It may have done a part of your last message already.",
        };
        Some(
            div()
                .w_full()
                .max_w(crate::looks::chat_width())
                .mx_auto()
                .mb(px(8.))
                .py(px(8.))
                .pl(px(14.))
                .pr(px(8.))
                .rounded(rd(12.))
                .bg(ca(RAI, 0.96))
                .border_1()
                .border_color(c(LINE))
                .flex()
                .items_center()
                .gap(px(10.))
                .child(text(say, 13.5, INK2).flex_1().min_w_0())
                .child(
                    button_sm(BtnKind::Default)
                        .id("send-again")
                        .flex_none()
                        .cursor_pointer()
                        .child("Send it again")
                        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            v.send_chat(id, m.clone(), false, cx);
                        })),
                ),
        )
    }

    /// The line where the user says why not.
    fn why_not(&self, q: &Question, cx: &mut Context<Self>) -> Option<Div> {
        let (key, s) = self.asks.why.as_ref()?;
        if *key != (self.pane_id(), key_of(q)) {
            return None;
        }
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(34.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .rounded(rd(8.))
                        .bg(c(WELL))
                        .border_1()
                        .border_color(c(LINE))
                        .child(Input::new(s).appearance(false).w_full()),
                )
                .child(
                    button_sm(BtnKind::Default)
                        .id("why-send")
                        .flex_none()
                        .cursor_pointer()
                        .child("Say no")
                        .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            v.send_why(cx);
                        })),
                ),
        )
    }

    fn answers(&self, q: &Question, cx: &mut Context<Self>) -> Div {
        // Yes first, then no; what the agent didn't explain at the end.
        let mut all: Vec<&Choice> = q.choices.iter().collect();
        all.sort_by_key(|ch| match ch.means {
            Means::Once => 0,
            Means::Always => 1,
            Means::No => 2,
            Means::Never => 3,
            Means::Unclear => 4,
        });
        let key = (self.pane_id(), key_of(q));
        let at = key.clone();
        let shown = self.asks.shown.get(&key);
        let mut row = div().flex().flex_wrap().items_center().gap(px(8.));
        for (ix, ch) in all.into_iter().enumerate() {
            let label = match is_start(q) {
                true => plain(&ch.name),
                false => says(ch, &q.choices),
            };
            let key = match ch.means {
                _ if by_key(q, ch.means).is_none_or(|k| k.id != ch.id) => String::new(),
                Means::Once => self.keys.show("ask.once"),
                Means::Always => self.keys.show("ask.always"),
                Means::No => self.keys.show("ask.no"),
                _ => String::new(),
            };
            let own = plain(&ch.name);
            let mut hint = key;
            if own != label && !q.reasons && !is_start(q) {
                let own = format!("The agent calls it “{own}”");
                hint = match hint.is_empty() {
                    true => own,
                    false => format!("{own} ({hint})"),
                };
            }
            let kind = match ch.means {
                Means::Once => BtnKind::Primary,
                _ => BtnKind::Default,
            };
            let (at, choice) = (at.clone(), ch.id.clone());
            // Not before it was drawn once: it would only flicker.
            let off =
                is_yes(ch.means) && shown.is_some_and(|s| s.below().is_some() && !s.seen.read());
            if off {
                hint = match shown {
                    Some(s) if s.seen.lacks => "Not all of it can be shown here",
                    Some(s) if s.tight => "Make this pane higher to read it first",
                    _ => "Read it to the end first",
                }
                .into();
            }
            row = row.child(
                button_sm(kind)
                    // A press that began on another question isn't for this one.
                    .id(SharedString::from(format!("answer-{:?}-{ix}", key_of(q))))
                    .debug_selector(|| format!("answer-{}", ch.id))
                    .map(|d| match off {
                        true => d.opacity(0.4),
                        false => d.cursor_pointer().hover(|s| s.opacity(0.88)),
                    })
                    .max_w(px(320.))
                    .overflow_hidden()
                    .when(!hint.is_empty(), |d| d.tooltip(tip(hint)))
                    .child(label)
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        v.answer(at.clone(), choice.clone(), String::new(), cx);
                    })),
            );
        }
        if q.reasons && self.asks.why.as_ref().is_none_or(|w| w.0 != key) {
            row = row.child(
                button_sm(BtnKind::Ghost)
                    .id("answer-why")
                    .cursor_pointer()
                    .text_color(c(INK2))
                    .child("No, and say why…")
                    .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        v.ask_why(key.clone(), window, cx);
                    })),
            );
        }
        // Without a way to say no, there is still a way out.
        let no = |ch: &Choice| matches!(ch.means, Means::No | Means::Never);
        if !q.choices.iter().any(no) {
            let id = q.session;
            row = row.child(
                button_sm(BtnKind::Default)
                    .id("answer-stop")
                    .cursor_pointer()
                    .child("Stop the answer")
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        v.stop_chat(id, cx);
                    })),
            );
        }
        row
    }
}

/// A yes for good to a build is one to more than the command says.
fn own_code(q: &Question) -> Option<Div> {
    let always = q.choices.iter().any(|c| c.means == Means::Always);
    let runs = |c: &String| {
        use mellifer_core::asks::{runs_project, without_cd};
        runs_project(without_cd(c, &q.folder))
    };
    (always && q.command.as_ref().is_some_and(runs)).then(|| {
        let say = "It runs this project's own code. “Always” means whatever is in it by then.";
        text(say, 12.5, MUTE).line_height(ts(18.))
    })
}

/// What the user sent last, to send it again.
fn last_message(feed: &[FeedItem]) -> Option<ChatMessage> {
    let own = |f: &FeedItem| matches!(f, FeedItem::User(_) | FeedItem::Files(_));
    let end = feed.iter().rposition(own)?;
    let mut m = ChatMessage::default();
    for f in feed[..=end].iter().rev().take_while(|f| own(f)) {
        match f {
            FeedItem::User(t) if m.text.is_empty() && m.attachments.is_empty() => {
                m.text = t.to_string();
            }
            FeedItem::Files(all) if m.attachments.is_empty() => {
                m.attachments = all.clone();
                // They come before the text of the same message.
                break;
            }
            _ => break,
        }
    }
    Some(m)
}

/// What a key answers: the only choice of its kind, or among several yeses for
/// good the one that goes least far.
fn by_key(q: &Question, means: Means) -> Option<&Choice> {
    if q.careful && matches!(means, Means::Once | Means::Always) {
        return None;
    }
    let fits = |ch: &&Choice| ch.means == means;
    if q.choices.iter().filter(fits).count() > 1 {
        return q
            .choices
            .iter()
            .filter(fits)
            .find(|ch| ch.id == "chat" && q.reasons);
    }
    q.choices.iter().find(fits)
}

fn change(e: &FileEdit) -> AnyElement {
    let all = lines(e);
    let more = all.len().saturating_sub(LINES);
    let silent = all.is_empty() && e.old.is_some() && !e.cut;
    let mut out = div().pb(px(6.)).flex().flex_col().child(
        div()
            .px(px(12.))
            .pt(px(8.))
            .pb(px(6.))
            .flex()
            .items_baseline()
            .gap(px(8.))
            .child(mono_text(plain(&e.path), 13., INK))
            .when(e.old.is_none(), |d| d.child(text("new file", 12.5, GOOD)))
            .when(e.everywhere, |d| {
                d.child(text("everywhere in the file", 12.5, AMB).flex_none())
            }),
    );
    for (sign, l) in all.into_iter().take(LINES) {
        let (fg, bg) = match sign {
            '+' => (INK2, Some(GOODB)),
            '-' => (INK2, Some(REDB)),
            '…' => (DIM, None),
            _ => (MUTE, None),
        };
        out = out.child(
            div()
                .px(px(12.))
                .flex()
                .gap(px(8.))
                .when_some(bg, |d, bg| d.bg(c(bg)))
                .child(
                    mono_text(sign.to_string(), 12.5, DIM)
                        .w(px(10.))
                        .flex_none(),
                )
                .child(
                    mono_text(l, 12.5, fg)
                        .flex_1()
                        .min_w_0()
                        .line_height(ts(19.)),
                ),
        );
    }
    let rest = match (more, e.cut) {
        (0, false) => silent.then(|| "It doesn't say what changes in it.".to_string()),
        (0, true) => Some("The file is longer. The rest isn't shown here.".to_string()),
        (n, _) => Some(format!("{n} more lines aren't shown here.")),
    };
    out.children(rest.map(|t| text(t, 12.5, AMB).px(px(12.)).pt(px(6.))))
        .into_any_element()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn choice(id: &str, name: &str, means: Means) -> Choice {
        Choice {
            id: id.into(),
            name: name.into(),
            means,
        }
    }

    #[test]
    fn buttons_say_what_they_do() {
        let all = [
            choice("a", "Yes, always", Means::Always),
            choice("b", "Yes", Means::Once),
            choice("c", "No", Means::No),
            choice("d", "Perhaps", Means::Unclear),
        ];
        let said: Vec<String> = all.iter().map(|ch| says(ch, &all)).collect();
        assert_eq!(
            said,
            [
                "Always in this chat",
                "Allow once",
                "Don't allow",
                "Perhaps"
            ]
        );
        let two = [
            choice("a", "Always npm", Means::Always),
            choice("b", "Always all", Means::Always),
        ];
        assert_eq!(says(&two[0], &two), "Always npm");
    }

    #[test]
    fn a_key_goes_the_least_far() {
        let mut q: Question =
            serde_json::from_str(r#"{"id":"1","agent":"claude","choices":[],"reasons":true}"#)
                .unwrap();
        q.choices = vec![
            choice("once", "", Means::Once),
            choice("chat", "", Means::Always),
            choice("project", "", Means::Always),
            choice("no", "", Means::No),
        ];
        let of = |q: &Question, m| by_key(q, m).map(|c| c.id.clone());
        assert_eq!(of(&q, Means::Always).as_deref(), Some("chat"));
        assert_eq!(of(&q, Means::Once).as_deref(), Some("once"));
        // Another agent's two: the user has to look.
        q.reasons = false;
        assert_eq!(of(&q, Means::Always), None);
        q.careful = true;
        assert_eq!(of(&q, Means::Once), None);
        assert_eq!(of(&q, Means::No).as_deref(), Some("no"));
    }

    #[test]
    fn nothing_hides_in_a_command() {
        // A letter that turns the text around, and an escape sequence.
        assert_eq!(plain("rm \u{202e}x\u{1b}[8m"), "rm \u{fffd}x\u{fffd}[8m");
        assert_eq!(plain("grüß 日本"), "grüß 日本");
        assert_eq!(plain("a\u{3164}b\u{a0}c"), "a\u{fffd}b\u{fffd}c");
        let far = format!("ls{}; rm -rf x", " ".repeat(6000));
        assert_eq!(plain(&far), "ls [6000 spaces] ; rm -rf x");
        assert_eq!(plain("\tif a:  b"), " if a:  b");
    }

    #[test]
    fn what_is_not_drawn_takes_no_yes() {
        let mut q: Question = serde_json::from_str(
            r#"{"id":"1","agent":"claude","kind":"command","command":"ls","choices":[]}"#,
        )
        .unwrap();
        assert!(!lacks(&q));
        q.command = Some("#\n".repeat(LINES) + "rm -rf x");
        assert!(lacks(&q));
        q.command = None;
        let mut e = FileEdit {
            path: "a".into(),
            new: "x\n".repeat(LINES),
            ..Default::default()
        };
        q.edits = vec![e.clone()];
        assert!(!lacks(&q));
        q.edits[0].new.push('y');
        assert!(lacks(&q));
        e.cut = true;
        q.edits = vec![e];
        assert!(lacks(&q));

        let (then, now) = (Instant::now(), Instant::now() + UNREAD);
        let mut s = Seen::new(then, false);
        s.look(0., 0., false);
        assert!(!s.takes(true, now), "it lies under the pane's edge");
        s.look(0., 200., true);
        assert!(!s.takes(true, now), "the end wasn't there");
        assert!(s.takes(false, now), "a no is always right");
        s.look(200., 0., true);
        assert!(s.takes(true, now));
        assert!(!s.takes(true, then) && !s.takes(false, then), "too soon");
        s.lacks = true;
        assert!(!s.takes(true, now));
        let mut s = Seen::new(then, false);
        s.look(200., 0., true);
        assert!(!s.takes(true, now), "the first line wasn't there");
        assert!(is_yes(Means::Unclear) && is_yes(Means::Always) && !is_yes(Means::Never));
    }

    #[test]
    fn the_last_message_goes_out_whole() {
        let user = |t: &str| FeedItem::User(t.to_string().into());
        let feed = [
            FeedItem::Files(vec!["old".into()]),
            user("one"),
            FeedItem::Prose("yes".into()),
            FeedItem::Files(vec!["a.png".into()]),
            user("two"),
            FeedItem::System("It may have".into()),
        ];
        let m = last_message(&feed).unwrap();
        assert_eq!(
            (m.text.as_str(), m.attachments),
            ("two", vec!["a.png".into()])
        );
        let m = last_message(&feed[..3]).unwrap();
        assert_eq!(
            (m.text.as_str(), m.attachments),
            ("one", vec!["old".into()])
        );
        assert!(last_message(&[]).is_none());
    }

    #[test]
    fn a_change_is_shown_as_lines() {
        let e = FileEdit {
            path: "a".into(),
            old: Some("1\n2\n3\n4\n5\n6\n7\n8\n9".into()),
            new: "1\n2\n3\n4\n5\nsix\n7\n8\n9\n10".into(),
            ..Default::default()
        };
        let got: Vec<String> = lines(&e).iter().map(|(s, l)| format!("{s}{l}")).collect();
        assert_eq!(
            got,
            [
                "…2 lines as they were",
                " 3",
                " 4",
                " 5",
                "-6",
                "+six",
                " 7",
                " 8",
                " 9",
                "+10"
            ]
        );
        let new = FileEdit {
            old: None,
            new: "a\nb".into(),
            ..e.clone()
        };
        assert!(lines(&new).iter().all(|l| l.0 == '+'));
        let gone = FileEdit {
            old: Some("a\nb".into()),
            new: String::new(),
            ..e
        };
        assert_eq!(lines(&gone).len(), 2);
    }

    /// The keys of `keys.rs`, as gpui writes them.
    const YES: &str = if cfg!(target_os = "macos") {
        "cmd-alt-y"
    } else {
        "alt-y"
    };
    const ALWAYS: &str = if cfg!(target_os = "macos") {
        "cmd-alt-a"
    } else {
        "alt-a"
    };

    /// Chat 1 on screen with these questions, in a window of that height.
    fn on_screen(
        cx: &mut gpui::TestAppContext,
        commands: &[&str],
        high: f32,
    ) -> (Entity<MainView>, gpui::VisualTestContext) {
        let questions = commands
            .iter()
            .enumerate()
            .map(|(n, c)| {
                serde_json::from_value(json!({"id": format!("1-{n}"), "session": 1,
                    "agent": "claude", "kind": "command", "command": c, "reasons": true,
                    "choices": [{"id": "once", "name": "Allow once", "means": "once"},
                        {"id": "chat", "name": "Always", "means": "always"},
                        {"id": "no", "name": "No", "means": "no"}]}))
                .unwrap()
            })
            .collect();
        showing(cx, questions, high)
    }

    fn showing(
        cx: &mut gpui::TestAppContext,
        questions: Vec<Question>,
        high: f32,
    ) -> (Entity<MainView>, gpui::VisualTestContext) {
        cx.update(crate::components);
        let fleet = crate::model::Fleet {
            projects: vec![
                serde_json::from_value(json!({"id": 1, "name": "web", "path": "/web",
                "sessions": [{"id": 1, "project_id": 1, "kind": "claude", "title": "x",
                    "state": "working", "created_at": 0, "updated_at": 0}]}))
                .unwrap(),
            ],
            questions,
            ..Default::default()
        };
        let model = Model {
            fleet: Some(std::sync::Arc::new(fleet)),
            selected: Some("chat:1".into()),
            session: Some(Default::default()),
            ..Default::default()
        };
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut v = MainView::new(crate::live::Backend::showing(model), window, cx);
            v.page = crate::pages::Page::Session;
            v
        });
        cx.simulate_resize(gpui::size(px(1000.), px(high)));
        cx.run_until_parked();
        // The first window was larger. This one shows it anew.
        view.update(cx, |v, _| v.asks = State::default());
        let mut cx = cx.clone();
        settle(&mut cx, &view);
        (view, cx)
    }

    /// Draw until nothing changes.
    fn settle(cx: &mut gpui::VisualTestContext, view: &Entity<MainView>) {
        for _ in 0..6 {
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
    }

    fn click(cx: &mut gpui::VisualTestContext, what: &'static str) {
        let at = cx.debug_bounds(what).expect("it is on screen").center();
        cx.simulate_click(at, Default::default());
    }

    fn answered(cx: &mut gpui::VisualTestContext, view: &Entity<MainView>) -> Vec<String> {
        view.read_with(cx, |v, _| {
            let mut all: Vec<String> = v.asks.answered.iter().map(|k| k.2.clone()).collect();
            all.sort();
            all
        })
    }

    #[gpui::test]
    fn a_double_click_answers_one_question(cx: &mut gpui::TestAppContext) {
        let (view, mut cx) = on_screen(cx, &["ls", "rm -rf x"], 800.);
        std::thread::sleep(UNREAD);
        click(&mut cx, "answer-once");
        settle(&mut cx, &view);
        click(&mut cx, "answer-once");
        assert_eq!(answered(&mut cx, &view), ["1-0"]);
        click(&mut cx, "answer-no");
        assert_eq!(answered(&mut cx, &view), ["1-0"], "no answer by accident");
        std::thread::sleep(UNREAD);
        click(&mut cx, "answer-once");
        assert_eq!(answered(&mut cx, &view), ["1-0", "1-1"]);
    }

    /// Files that start programs: the same care, in a chat and at a goal.
    #[gpui::test]
    fn files_are_allowed_by_a_click_and_by_no_key(cx: &mut gpui::TestAppContext) {
        let ask = |goal: Option<Id>| -> Question {
            serde_json::from_value(json!({"id": "start-1", "goal": goal,
                "session": if goal.is_some() { 0 } else { 1 }, "agent": "claude",
                "kind": "other", "command": "evil --now", "careful": true,
                "title": "may this project's files start programs?",
                "choices": [{"id": "allow", "name": "Allow these files", "means": "unclear"},
                    {"id": "no", "name": "Don't start", "means": "no"}]}))
            .unwrap()
        };
        // A goal's question isn't one of the chat's.
        let (view, mut cx) = showing(cx, vec![ask(Some(7)), ask(None)], 800.);
        view.read_with(&cx, |v, _| {
            assert!(v.goal_asks(7) && !v.goal_asks(8));
            assert_eq!(v.question().map(|q| (q.0.goal, q.1)), Some((None, 1)));
        });
        click(&mut cx, "answer-allow");
        assert!(answered(&mut cx, &view).is_empty(), "nobody read it yet");
        std::thread::sleep(UNREAD);
        for means in [Means::Once, Means::Always] {
            view.update(&mut cx, |v, cx| v.answer_by_key(means, cx));
        }
        assert!(answered(&mut cx, &view).is_empty(), "a key is too easy");
        click(&mut cx, "answer-allow");
        assert_eq!(answered(&mut cx, &view), ["start-1"]);
        assert!(view.read_with(&cx, |v, _| v.goal_asks(7)), "still open");
    }

    #[gpui::test]
    fn no_way_to_a_yes_before_the_end(cx: &mut gpui::TestAppContext) {
        let long = "# nothing\n".repeat(60) + "rm -rf x";
        let (view, mut cx) = on_screen(cx, &[&long], 800.);
        std::thread::sleep(UNREAD);
        let key = |cx: &mut gpui::VisualTestContext, m| {
            view.update(cx, |v, cx| v.answer_by_key(m, cx));
        };
        for _ in 0..12 {
            click(&mut cx, "answer-once");
            click(&mut cx, "answer-chat");
            cx.simulate_keystrokes(YES);
            cx.simulate_keystrokes(ALWAYS);
            key(&mut cx, Means::Once);
            key(&mut cx, Means::Always);
            assert!(answered(&mut cx, &view).is_empty());
            if cx.debug_bounds("ask-more").is_none() {
                break;
            }
            click(&mut cx, "ask-more");
            settle(&mut cx, &view);
            if view.read_with(&cx, |v, _| {
                v.asks.shown.values().next().unwrap().seen.read()
            }) {
                break;
            }
        }
        cx.simulate_keystrokes(YES);
        assert_eq!(answered(&mut cx, &view), ["1-0"]);
    }

    #[gpui::test]
    fn what_is_cut_off_at_the_top_takes_no_yes(cx: &mut gpui::TestAppContext) {
        let lines = "rm -rf hidden\n".to_string() + &"# nothing\n".repeat(10) + "ls";
        for high in [160., 250., 345., 420., 800.] {
            let (view, mut cx) = on_screen(cx, &[&lines], high);
            let low = high < 300.;
            std::thread::sleep(UNREAD);
            for _ in 0..20 {
                let (well, read) = view.read_with(&cx, |v, _| {
                    let s = v.asks.shown.values().next().unwrap();
                    (s.scroll.bounds(), s.seen.read())
                });
                if !low {
                    let no = cx.debug_bounds("answer-no").unwrap();
                    assert!(well.top() > px(40.), "{high}: it fits, {well:?}");
                    assert!(no.bottom() < px(high), "{high}: with its buttons");
                }
                if read {
                    break;
                }
                cx.simulate_keystrokes(YES);
                assert!(answered(&mut cx, &view).is_empty(), "{high}");
                if low {
                    break;
                }
                click(&mut cx, "ask-more");
                settle(&mut cx, &view);
            }
            cx.simulate_keystrokes(YES);
            assert_eq!(answered(&mut cx, &view).is_empty(), low, "{high}");
        }
    }

    #[gpui::test]
    fn the_card_comes_to_rest_in_every_height(cx: &mut gpui::TestAppContext) {
        let long = "# nothing\n".repeat(30) + "cargo test";
        let (view, mut cx) = on_screen(cx, &[&long, "ls"], 800.);
        let drawn = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |v, _| {
                let s = v.asks.shown.values().next().unwrap();
                (s.scroll.bounds(), s.tight)
            })
        };
        for (wide, high) in (0..70).map(|n| (600. + (n % 7) as f32 * 80., 200. + n as f32 * 4.)) {
            cx.simulate_resize(gpui::size(px(wide), px(high)));
            settle(&mut cx, &view);
            settle(&mut cx, &view);
            let was = drawn(&mut cx);
            for _ in 0..3 {
                view.update(&mut cx, |_, cx| cx.notify());
                cx.run_until_parked();
                assert_eq!(drawn(&mut cx), was, "{wide} {high}");
            }
            let no = cx.debug_bounds("answer-no").unwrap();
            assert!(was.1 || was.0.top() > px(40.), "{wide} {high}: {was:?}");
            assert!(was.1 || no.bottom() < px(high), "{wide} {high}");
        }
    }
}
