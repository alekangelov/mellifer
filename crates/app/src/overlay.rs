//! Window-wide overlays: the keyboard shortcuts sheet (`?`) and the command
//! palette (`⌘K`). Geometry from docs/prototype.html (`.help`, `.pal`).

use std::cmp::Reverse;
use std::ops::Range;

use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, HighlightStyle, InteractiveElement, IntoElement,
    ParentElement, Pixels, Size, StatefulInteractiveElement, Styled, StyledText, Window, canvas,
    div, fill, linear_color_stop, linear_gradient, prelude::FluentBuilder,
};
use gpui_component::input::Input;
use mellifer_core::{Agent, Id, SessionKind};
use mellifer_ui::{c, ca, color::*, hsla, icon, kbd, motion, px, rd, sans, text, ts};

use crate::context::Mark;
use crate::keys::{self, State};
use crate::model::Model;
use crate::pages::Page;
use crate::projects::{agent_label, project_key, session_id};
use crate::view::MainView;

/// Which overlay is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Overlay {
    #[default]
    None,
    Help,
    Palette,
    /// inbox.rs
    Inbox,
    /// A sheet from `forms.rs` (New goal, New crew, …).
    Form,
}

/// What a palette item does.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Go(Page),
    /// Open a session or crew (a sidebar key).
    Select(String),
    /// Select a crew and put text in the composer.
    Compose {
        crew: String,
        text: String,
    },
    NextNeed,
    /// Open a sheet: Start an agent, New goal, Draft a pull request.
    NewAgent,
    /// A chat or terminal in a project; no crew needed. `text` goes in the
    /// message box, unsent.
    Start {
        project: Id,
        kind: SessionKind,
        text: String,
    },
    /// What to do to get an agent that isn't here.
    Agent(Agent),
    /// Delete a chat or close a terminal, with Undo.
    Remove {
        key: String,
        project: Id,
    },
    OpenFolder,
    /// Connect a host from the user's ssh config.
    ConnectBox(String),
    NewGoal,
    DraftPr,
    NewCrew,
    /// The keyboard shortcuts sheet.
    Help,
    /// A command of `keys.rs`, by its id.
    Cmd(&'static str),
    /// A saved prompt, a project's command and so on (library.rs).
    Library(crate::library::Do),
    /// Show a setting: what to search the settings for.
    Setting(String),
    /// Send a line to a crew's chat (by crew name).
    Say {
        crew: String,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// The heading it is under; none in search results.
    pub group: &'static str,
    pub label: String,
    pub mark: Mark,
    /// After the label: the project of a chat.
    pub detail: String,
    /// More words it is found by.
    pub words: String,
    pub keys: String,
    /// When it was last used, for the order.
    pub at: i64,
    /// Listed only when it is searched for.
    pub quiet: bool,
    pub action: Action,
}

impl Item {
    fn new(group: &'static str, icon: &'static str, label: &str, action: Action) -> Self {
        Item {
            group,
            label: label.into(),
            mark: Mark::Icon(icon),
            detail: String::new(),
            words: String::new(),
            keys: String::new(),
            at: 0,
            quiet: false,
            action,
        }
    }

    fn keys(mut self, keys: impl Into<String>) -> Self {
        self.keys = keys.into();
        self
    }

    fn words(mut self, words: impl Into<String>) -> Self {
        self.words = words.into();
        self
    }

    fn quiet(mut self, quiet: bool) -> Self {
        self.quiet = quiet;
        self
    }
}

/// How many chats and terminals are listed before anything is typed.
const RECENT: usize = 6;
/// The most search results.
const MOST: usize = 50;

/// What the palette lists for `q`.
pub fn found(v: &MainView, q: &str) -> Vec<Item> {
    let hides = |k: &str| v.toasts.removals.hides(k);
    let agent = v.chat_agent;
    let mut all = items(&v.model, agent, &v.keys, &hides);
    all.extend(
        crate::library::palette(v)
            .into_iter()
            .map(|(g, i, l, d, a)| Item {
                detail: d,
                ..Item::new(g, i, &l, Action::Library(a)).quiet(true)
            }),
    );
    if !q.trim().is_empty() {
        let now = keys::ALL.iter().filter(|c| c.palette && c.can_run(v));
        all.extend(now.map(|c| command(c, &v.keys)));
        if !v.model.demo {
            all.extend(settings());
        }
    }
    let out = filter(all, q);
    if !out.is_empty() {
        return out;
    }
    let ask = here(&v.model, &hides).map(|(project, name)| {
        let q = q.trim();
        let label = format!("Ask {} in {name}: “{q}”", agent_label(agent));
        let action = Action::Start {
            project,
            kind: agent,
            text: q.into(),
        };
        Item {
            mark: Mark::of(agent),
            ..Item::new("", "", &label, action)
        }
    });
    ask.into_iter().collect()
}

fn command(cmd: &keys::Cmd, keys: &State) -> Item {
    Item::new("Actions", cmd.icon, cmd.label, Action::Cmd(cmd.id))
        .words(format!("{} {}", cmd.words, cmd.group))
        .keys(keys.show(cmd.id))
        .quiet(true)
}

/// Every setting, and the settings page's parts.
fn settings() -> Vec<Item> {
    let item = |name: &str, words: String| {
        let open = Action::Setting(name.into());
        Item {
            detail: "Settings".into(),
            ..Item::new("Settings", "settings", name, open)
        }
        .words(words)
        .quiet(true)
    };
    let all = crate::prefs::ALL.iter().filter(|d| d.here());
    let mut out: Vec<Item> = all
        .map(|d| item(d.title, format!("{} {}", d.words, d.about)))
        .collect();
    let parts = crate::pages::settings::parts();
    out.extend(parts.into_iter().map(|p| item(p, String::new())));
    out
}

/// The project new chats start in: the one on screen, else the first.
fn here(m: &Model, hides: &dyn Fn(&str) -> bool) -> Option<(Id, String)> {
    let all = m.fleet.as_ref().map(|f| f.projects.iter());
    m.cur_project()
        .map(|(p, _)| p)
        .into_iter()
        .chain(all.into_iter().flatten())
        .find(|p| !hides(&project_key(p.project.id)))
        .map(|p| (p.project.id, p.project.name.clone()))
}

/// This many agents are listed before anything is typed.
const AGENTS: usize = 4;

/// Every palette item for the current model. `agent` is who the next chat is
/// with; what `hides` says is being deleted is left out.
fn items(m: &Model, agent: SessionKind, keys: &State, hides: &dyn Fn(&str) -> bool) -> Vec<Item> {
    // As in the sidebar: without a crew, what only crews use is hidden.
    let crew = m.demo || m.live.as_ref().is_some_and(|s| !s.crews.is_empty());
    let mut v = Vec::new();
    if m.need_count > 0 {
        let next = Item::new(
            "Needs you",
            "bell",
            "Next session that needs you",
            Action::NextNeed,
        );
        v.push(next.keys(keys.show("chat.need")));
    }
    v.extend(recent(m, hides));
    v.extend(projects(m, hides));

    let here = here(m, hides).filter(|_| !m.demo);
    if let Some((project, name)) = &here {
        let projects = m.fleet.as_deref().map_or(&[][..], |f| &f.projects);
        let place = projects.iter().find(|p| p.project.id == *project);
        let place = place.map_or("", crate::agents::place_of);
        let (on, off) = crate::agents::sorted(place, projects);
        let all = on.iter().map(|a| {
            let what = if a.agent.can.chat { " chat" } else { "" };
            let what = format!("{}{what}", a.agent.name);
            (SessionKind::from(a.agent.id), what)
        });
        let terminal = (SessionKind::Terminal, "terminal".to_string());
        for (ix, (kind, what)) in all.chain([terminal]).enumerate() {
            let start = Action::Start {
                project: *project,
                kind,
                text: String::new(),
            };
            v.push(Item {
                mark: Mark::of(kind),
                words: if kind.is_chat() { "" } else { "shell console" }.into(),
                keys: keys::for_new(keys, kind, agent),
                // With many, the others are found by typing.
                quiet: ix >= AGENTS && kind.is_chat(),
                ..Item::new("Start", "", &format!("New {what} in {name}"), start)
            });
        }
        for a in &off {
            let what = format!("{}: how to get it", a.agent.name);
            v.push(Item {
                mark: Mark::Agent(a.agent.id),
                words: format!("install agent {}", a.agent.maker),
                quiet: true,
                ..Item::new("Start", "", &what, Action::Agent(a.agent.id))
            });
        }
    }
    if !m.demo {
        let open = Item::new("Start", "folder", "Open a folder", Action::OpenFolder);
        v.push(
            open.words("project directory")
                .keys(keys.show("folder.open")),
        );
    }
    if crew {
        let new = Item::new("Start", "bot", "New agent", Action::NewAgent);
        v.push(new.keys(if m.demo {
            keys.show("chat.new")
        } else {
            String::new()
        }));
    }
    v.extend(pages(m.demo, crew, keys));

    if crew {
        v.push(Item::new(
            "Actions",
            "checklist",
            "New goal",
            Action::NewGoal,
        ));
        v.push(Item::new(
            "Actions",
            "ship",
            "Draft a pull request",
            Action::DraftPr,
        ));
    }
    let help = Item::new("Actions", "keyboard", "Keyboard shortcuts", Action::Help);
    v.push(help.words("keys help").keys(keys.show("help")));
    if !m.demo {
        v.push(
            Item::new("Actions", "team", "Set up a crew", Action::NewCrew)
                .words("connect")
                .quiet(!crew),
        );
    }
    if let Some((p, Some(s))) = m.cur_project()
        && let Some(key) = m.selected.clone().filter(|k| !hides(k))
    {
        let label = if s.kind.is_chat() {
            "Delete this chat"
        } else {
            "Close this terminal"
        };
        let project = p.project.id;
        let item = Item::new("Actions", "trash", label, Action::Remove { key, project });
        v.push(Item {
            detail: s.title.clone(),
            ..item.words("delete remove close").quiet(true)
        });
    }
    v.extend(crews(m));
    for b in &m.boxes {
        if let Some(key) = &b.key {
            let open = Action::Select(key.clone());
            v.push(Item::new("Boxes", "server", &b.name, open).quiet(true));
        }
    }
    let hosts = crate::pages::connect::hosts(m).unwrap_or_default();
    for h in hosts.iter().filter(|h| h.connected.is_none()) {
        let connect = Action::ConnectBox(h.name.clone());
        let label = format!("Connect {}", h.name);
        v.push(Item {
            detail: h.at(),
            ..Item::new("Boxes", "server", &label, connect)
                .words("box ssh host server")
                .quiet(true)
        });
    }
    v
}

/// Projects without a crew; [`crews`] has the others.
fn projects(m: &Model, hides: &dyn Fn(&str) -> bool) -> Vec<Item> {
    let mut out = Vec::new();
    for b in &m.boxes {
        for p in &b.projects {
            let Some(key) = p.key.as_ref().filter(|k| p.id.is_some() && !hides(k)) else {
                continue;
            };
            let open = Item::new("Projects", "folder", &p.name, Action::Select(key.clone()));
            let item = Item {
                detail: b.name.clone(),
                ..open
            };
            out.push(item.words("project folder").quiet(true));
        }
    }
    out
}

/// Chats, terminals and crew runs, the last used first.
fn recent(m: &Model, hides: &dyn Fn(&str) -> bool) -> Vec<Item> {
    let sessions = || {
        let fleet = m.fleet.as_ref();
        fleet.into_iter().flat_map(|f| &f.projects).flat_map(|p| {
            let all = p.sessions.iter();
            all.map(|s| (s.id, s.kind, s.updated_at))
        })
    };
    let runs = || {
        let crews = m.live.as_ref().into_iter().flat_map(|l| &l.crews);
        crews.flat_map(|c| &c.goals).flat_map(|g| &g.runs)
    };
    let mut out: Vec<Item> = Vec::new();
    for p in m.boxes.iter().flat_map(|b| &b.projects) {
        if p.key.as_deref().is_some_and(hides) {
            continue;
        }
        for s in p.sessions.iter().filter(|s| !hides(&s.key)) {
            let (mark, at) = if let Some(id) = session_id(&s.key) {
                let found = sessions().find(|(i, _, _)| *i == id);
                found.map_or((Mark::Icon("sessions"), 0), |(_, kind, at)| {
                    (Mark::of(kind), at)
                })
            } else {
                let run = s.key.strip_prefix("run:").and_then(|i| i.parse().ok());
                let run = run.and_then(|id: Id| runs().find(|r| r.id == id));
                (run.map_or(Mark::Icon("bot"), |r| Mark::Agent(r.agent)), 0)
            };
            let open = Action::Select(s.key.clone());
            let item = Item {
                mark,
                at,
                detail: p.name.clone(),
                ..Item::new("Recent", "", &s.name, open)
            };
            out.push(item.words(match mark {
                Mark::Agent(a) => format!("{} chat", crate::agents::label(a)),
                Mark::Icon("terminal") => "terminal shell console".into(),
                Mark::Icon(_) => "agent".into(),
            }));
        }
    }
    out.sort_by_key(|i| Reverse(i.at));
    let mut listed = 0;
    for i in &mut out {
        // Enter goes back to the last one, not to the one on screen.
        let on = matches!(&i.action, Action::Select(k) if Some(k) == m.selected.as_ref());
        i.quiet = on || listed == RECENT;
        listed += usize::from(!i.quiet);
    }
    out
}

/// The pages the rail shows; the other agent views are found by typing.
fn pages(demo: bool, crew: bool, keys: &State) -> Vec<Item> {
    // Live, name only what is there.
    let label = |demo_label: &'static str, live: &'static str| if demo { demo_label } else { live };
    let mut v = Vec::new();
    for (icon, page) in Page::RAIL {
        let (label, id) = match page {
            Page::Session => ("Sessions", "go.session"),
            Page::Boxes => ("Boxes", "go.boxes"),
            Page::Usage if crew => ("Usage and budgets", "go.usage"),
            Page::Usage => ("Usage", "go.usage"),
            Page::Team if !crew => ("Crews", "go.team"),
            _ if !crew => continue,
            Page::Tasks => (
                label("Tasks: GitHub, Linear and Slack", "Tasks"),
                "go.tasks",
            ),
            Page::Review => ("Review", "go.review"),
            Page::Ship => (
                label("Ship: pull requests and merge train", "Ship: pull requests"),
                "go.ship",
            ),
            Page::Team => (label("Team and bots", "Team and crews"), "go.team"),
            Page::Access => (label("Access and secrets", "Access"), "go.access"),
            Page::Audit => ("Audit log", "go.audit"),
            _ => continue,
        };
        v.push(Item::new("Go to", icon, label, Action::Go(page)).keys(keys.show(id)));
    }
    let settings = Item::new("Go to", "settings", "Settings", Action::Go(Page::Settings));
    v.push(settings.keys(keys.show("settings")));
    if crew {
        for (icon, label, id, page) in [
            ("layers", "Project view", "go.project", Page::Project),
            ("checklist", "Goals", "go.goals", Page::Goal),
            ("swarm", "Swarm", "go.swarm", Page::Swarm),
        ] {
            let view = Item::new("Go to", icon, label, Action::Go(page));
            v.push(view.keys(keys.show(id)).quiet(true));
        }
    }
    v
}

fn crews(m: &Model) -> Vec<Item> {
    let mut v = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for p in m.boxes.iter().flat_map(|b| &b.projects) {
        // A crew with runs on a box is listed under it as well.
        let Some(key) = p.key.as_ref().filter(|k| k.starts_with("crew:")) else {
            continue;
        };
        if !seen.insert(key) {
            continue;
        }
        let mut add = |label: &str, action| {
            let label = label.replace("{}", &p.name);
            v.push(Item::new("Crews", "team", &label, action));
        };
        for (label, text) in [
            ("Message the {} crew", ""),
            ("Give the {} crew a goal", "/goal "),
        ] {
            let crew = key.clone();
            let text = text.into();
            add(label, Action::Compose { crew, text });
        }
        for (label, line) in [
            ("Ask the {} crew how it is going", "/status"),
            ("Pause the {} crew", "/pause"),
            ("Resume the {} crew", "/resume"),
        ] {
            let crew = p.name.clone();
            let text = line.into();
            add(label, Action::Say { crew, text });
        }
    }
    v
}

/// How many bytes of `s` its start takes to spell `word` (lower case).
fn spells(s: &str, word: &str) -> Option<usize> {
    let mut want = word.chars().peekable();
    for (i, ch) in s.char_indices() {
        if want.peek().is_none() {
            return Some(i);
        }
        for l in ch.to_lowercase() {
            if want.next() != Some(l) {
                return None;
            }
        }
    }
    want.peek().is_none().then_some(s.len())
}

/// The best place of `word` in `s`: 0 at its start, 1 at the start of a word,
/// 2 inside one.
fn place(s: &str, word: &str) -> Option<(u32, Range<usize>)> {
    let mut best: Option<(u32, Range<usize>)> = None;
    let mut before = None;
    for (i, ch) in s.char_indices() {
        let rank = match before {
            None => 0,
            Some(b) if !char::is_alphanumeric(b) => 1,
            Some(_) => 2,
        };
        before = Some(ch);
        if best.as_ref().is_none_or(|(b, _)| rank < *b)
            && let Some(n) = spells(&s[i..], word)
        {
            best = Some((rank, i..i + n));
        }
    }
    best
}

/// How well `i` fits all of `words`: its best word first, then all of them.
/// `None` if one is nowhere.
fn rank(i: &Item, words: &[&str]) -> Option<(u32, u32)> {
    let rest = format!("{} {}", i.detail, i.words);
    let (mut best, mut sum) = (u32::MAX, 0);
    for w in words {
        let r = match place(&i.label, w) {
            Some((r, _)) => r,
            None => 3 + place(&rest, w)?.0.min(2).saturating_sub(1),
        };
        best = best.min(r);
        sum += r;
    }
    Some((best, sum))
}

/// Does `word` start a word of `s` but for a slip of the fingers: a letter
/// too many, too few, wrong or swapped? Long words may have two.
fn nearly(s: &str, word: &[char]) -> bool {
    let most = match word.len() {
        0..=3 => return false,
        4..=7 => 1,
        _ => 2,
    };
    let lower = s.to_lowercase();
    let mut all = lower.split(|c: char| !c.is_alphanumeric());
    all.any(|w| {
        // Each row: how far the start of `word` is from each start of `w`.
        let w: Vec<char> = w.chars().take(word.len() + most).collect();
        let mut before = vec![usize::MAX / 2; w.len() + 1];
        let mut last: Vec<usize> = (0..=w.len()).collect();
        for (i, a) in word.iter().enumerate() {
            let mut row = vec![i + 1];
            for (j, b) in w.iter().enumerate() {
                let mut n = (last[j] + usize::from(a != b)).min(last[j + 1] + 1);
                n = n.min(row[j] + 1);
                if i > 0 && j > 0 && *a == w[j - 1] && word[i - 1] == *b {
                    n = n.min(before[j - 1] + 1);
                }
                row.push(n);
            }
            before = std::mem::replace(&mut last, row);
        }
        // Typing goes on, so the end of `w` may be missing.
        last.into_iter().min().unwrap_or(usize::MAX) <= most
    })
}

/// [`rank`] for words with typos. Only asked when nothing fits as typed.
fn rank_nearly(i: &Item, words: &[&str]) -> Option<(u32, u32)> {
    let rest = format!("{} {}", i.detail, i.words);
    let mut sum = 0;
    for w in words {
        let chars: Vec<char> = w.chars().collect();
        sum += match () {
            _ if place(&i.label, w).is_some() => 0,
            _ if nearly(&i.label, &chars) => 1,
            _ if place(&rest, w).is_some() => 2,
            _ if nearly(&rest, &chars) => 3,
            _ => return None,
        };
    }
    Some((sum, sum))
}

/// Items that have every word of `q`, the best first. As they are, without
/// the quiet ones, when nothing is typed.
fn filter(mut items: Vec<Item>, q: &str) -> Vec<Item> {
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        items.retain(|i| !i.quiet);
        return items;
    }
    let words: Vec<&str> = q.split_whitespace().collect();
    let whole = |i: &Item| spells(&i.label, &q).map(|_| (0, 0));
    let exact = |i: &Item| whole(i).or_else(|| rank(i, &words));
    let typos = !items.iter().any(|i| exact(i).is_some());
    let fits = |i: &Item| {
        if typos {
            rank_nearly(i, &words)
        } else {
            exact(i)
        }
    };
    let hits = items.into_iter().filter_map(|i| Some((fits(&i)?, i)));
    let mut hits: Vec<_> = hits.collect();
    hits.sort_by_key(|(r, i)| (*r, Reverse(i.at)));
    hits.truncate(MOST);
    hits.into_iter()
        .map(|(_, i)| Item { group: "", ..i })
        .collect()
}

/// The parts of `label` that `q` matched, in order and apart.
fn matched(label: &str, q: &str) -> Vec<Range<usize>> {
    let q = q.trim().to_lowercase();
    if let Some(n) = spells(label, &q).filter(|n| *n > 0) {
        return std::iter::once(0..n).collect();
    }
    let mut all: Vec<_> = q
        .split_whitespace()
        .filter_map(|w| Some(place(label, w)?.1))
        .collect();
    all.sort_by_key(|r| r.start);
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in all {
        match out.last_mut() {
            Some(l) if r.start <= l.end => l.end = l.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

/// Where item `sel` sits among the list's children: each group adds a
/// heading before its first item.
fn child_index(items: &[Item], sel: usize) -> usize {
    let mut last = "";
    let mut heads = 0;
    for i in items.iter().take(sel + 1) {
        if i.group != last {
            last = i.group;
            heads += 1;
        }
    }
    sel + heads
}

/// Where a key moves the selection `sel` of `n` items.
fn moved(key: &str, sel: usize, n: usize) -> Option<usize> {
    let last = n.saturating_sub(1);
    let sel = sel.min(last);
    Some(match key {
        "down" if sel == last => 0,
        "down" => sel + 1,
        "up" if sel == 0 => last,
        "up" => sel - 1,
        "pagedown" => (sel + PAGE).min(last),
        "pageup" => sel.saturating_sub(PAGE),
        "home" => 0,
        "end" => last,
        _ => return None,
    })
}

/// A key while the palette is open. Returns whether it was used.
pub fn key(v: &mut MainView, key: &str, cx: &mut Context<MainView>) -> bool {
    if v.overlay != Overlay::Palette {
        return false;
    }
    let items = v.palette_items(cx);
    let Some(to) = moved(key, v.palette_sel, items.len()) else {
        return false;
    };
    // One row further than needed, so the row isn't under the fade and a
    // group's heading comes along.
    let row = child_index(&items, to);
    let row = if to > v.palette_sel {
        (row + 1).min(child_index(&items, items.len().saturating_sub(1)))
    } else {
        row.saturating_sub(1)
    };
    v.palette_sel = to;
    v.palette_scroll.scroll_to_item(row);
    cx.notify();
    true
}

/// Do a palette action of this file's own ([`Action::Start`], `Remove`).
pub fn run(v: &mut MainView, a: Action, window: &mut Window, cx: &mut Context<MainView>) {
    match a {
        Action::Start {
            project,
            kind: SessionKind::Terminal,
            ..
        } => v.new_terminal(project, cx),
        Action::Start {
            project,
            kind,
            text,
        } => {
            if let Some(a) = kind.agent() {
                v.start_with(project, a, window, cx);
            }
            if !text.is_empty() {
                // Before what was typed there earlier.
                v.settle_draft(window, cx);
                v.restore(text.as_str().into(), window, cx);
            }
        }
        Action::Agent(a) => crate::pages::settings::agents::show(v, a, cx),
        Action::Remove { key, project } => v.remove_session(key, project, cx),
        Action::ConnectBox(host) => crate::pages::connect::go(v, &host, cx),
        _ => {}
    }
}

/// Full-window dimmer. (Relative sizes on an absolute child of the root
/// resolve to zero here, so it takes the viewport size.)
pub(crate) fn scrim(vp: Size<Pixels>, cx: &mut Context<MainView>) -> gpui::Stateful<gpui::Div> {
    div()
        .id("scrim")
        .absolute()
        .top_0()
        .left_0()
        .w(vp.width)
        .h(vp.height)
        .bg(ca(BG, 0.7))
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.close_overlay(window, cx);
        }))
}

fn kbds(keys: &str) -> gpui::Div {
    let d = div().flex();
    if keys.is_empty() {
        d
    } else {
        d.child(kbd(keys.to_string()))
    }
}

/// The `?` sheet: every key there is, from `keys.rs`.
pub fn help(v: &MainView, vp: Size<Pixels>, cx: &mut Context<MainView>) -> AnyElement {
    let n = if vp.width > px(1000.) { 3 } else { 2 };
    let w = px(340. * n as f32).min(vp.width - px(48.));
    let head = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(12.))
        .child(text("Keyboard shortcuts", 18., INK).font_weight(FontWeight::SEMIBOLD))
        .child(div().flex_1())
        .child(
            text("Change them", 13., SAGE)
                .id("help-change")
                .cursor_pointer()
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    let to = Action::Setting("Keyboard shortcuts".into());
                    this.run_action(to, window, cx);
                })),
        );
    let sheet = div()
        .id("help")
        .absolute()
        .left((vp.width - w) / 2.)
        .top(vp.height * 0.07)
        .w(w)
        .max_h(vp.height * 0.86)
        .bg(c(POP))
        .border_1()
        .border_color(c(LINE2))
        .rounded(rd(16.))
        .py(px(20.))
        .px(px(28.))
        .flex()
        .flex_col()
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(head)
        .child(
            div()
                .id("help-keys")
                .min_h_0()
                .overflow_y_scroll()
                .child(crate::pages::shortcuts::columns(v, n)),
        );
    let sheet = motion::pop(sheet, "help-in", 16.);
    motion::fade(scrim(vp, cx).child(sheet), "scrim-in").into_any_element()
}

/// Every child of the palette's list is this high, the headings too, so the
/// list shows whole rows.
const ROW: f32 = 30.;
/// Rows on screen.
const ROWS: f32 = 14.;
/// Rows that Page Up and Page Down move.
const PAGE: usize = 10;

/// A row's name with the letters that were typed.
fn label(it: &Item, q: &str, on: bool) -> gpui::Div {
    let style = HighlightStyle {
        color: Some(hsla(INK)),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    // "Ask Claude in shop" is no match.
    let asks = matches!(&it.action, Action::Start { text, .. } if !text.is_empty());
    let hits = if asks {
        Vec::new()
    } else {
        matched(&it.label, q)
    };
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .font_family(sans())
        .text_size(ts(13.))
        .line_height(ts(20.))
        .text_color(c(if on { INK } else { INK2 }))
        .child(
            StyledText::new(it.label.clone()).with_highlights(hits.into_iter().map(|r| (r, style))),
        )
}

/// The `⌘K` palette.
pub fn palette(v: &MainView, vp: Size<Pixels>, cx: &mut Context<MainView>) -> AnyElement {
    let shown = v.palette_items(cx);
    let q = v.palette_input.read(cx).value().to_string();
    let sel = v.palette_sel.min(shown.len().saturating_sub(1));
    let mut list = div()
        .id("pal-list")
        .max_h(px(ROW * ROWS))
        .overflow_y_scroll()
        .track_scroll(&v.palette_scroll)
        .flex()
        .flex_col();
    let mut last_group = "";
    for (ix, it) in shown.iter().enumerate() {
        if it.group != last_group {
            last_group = it.group;
            list = list.child(
                div()
                    .flex_none()
                    .h(px(ROW))
                    .px(px(14.))
                    .pb(px(4.))
                    .flex()
                    .items_end()
                    .child(text(it.group, 12., DIM).font_weight(FontWeight::MEDIUM)),
            );
        }
        let on = ix == sel;
        let action = it.action.clone();
        list = list.child(
            div()
                .id(("pal", ix))
                .flex_none()
                .mx(px(6.))
                .h(px(ROW))
                .px(px(8.))
                .gap(px(8.))
                .rounded(rd(6.))
                .flex()
                .items_center()
                .cursor_pointer()
                .when(on, |d| d.bg(mellifer_ui::selected()))
                .active(|d| d.bg(mellifer_ui::pressed()))
                .child(
                    div()
                        .w(px(20.))
                        .flex()
                        .flex_none()
                        .justify_center()
                        .child(it.mark.draw(if on { INK } else { MUTE })),
                )
                .child(label(it, &q, on))
                .when(!it.detail.is_empty(), |d| {
                    let detail = text(it.detail.clone(), 12., if on { MUTE } else { DIM });
                    d.child(detail.flex_none().max_w(px(200.)).truncate())
                })
                .child(div().flex_1())
                .child(kbds(&it.keys).flex_none())
                // One highlight for the mouse and the keys. It follows the
                // mouse only when that moves, not when the list does.
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if this.palette_sel != ix {
                        this.palette_sel = ix;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.run_action(action.clone(), window, cx);
                })),
        );
    }
    if shown.is_empty() {
        list = list.child(text("Nothing matches", 13., MUTE).px(px(14.)).py(px(7.)));
    }
    // Asked while painting: the list has scrolled by then.
    let scroll = v.palette_scroll.clone();
    let fade = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            if scroll.max_offset().y + scroll.offset().y > gpui::px(1.) {
                let clear = linear_color_stop(ca(FLOAT, 0.), 0.);
                let solid = linear_color_stop(c(FLOAT), 1.);
                window.paint_quad(fill(bounds, linear_gradient(180., clear, solid)));
            }
        },
    )
    .absolute()
    .left_0()
    .bottom_0()
    .w_full()
    .h(px(24.));
    let w = px(640.).min(vp.width - px(32.));
    let boxed = mellifer_ui::float()
        .id("pal")
        .absolute()
        .left((vp.width - w) / 2.)
        .top(vp.height * 0.14)
        .w(w)
        .overflow_hidden()
        .flex()
        .flex_col()
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .h(px(48.))
                .pl(px(17.))
                .pr(px(8.))
                .flex()
                .flex_none()
                .items_center()
                .border_b_1()
                .border_color(c(FLOAT_LINE))
                .child(icon("search", 15., MUTE))
                .child(
                    Input::new(&v.palette_input)
                        .appearance(false)
                        .text_size(ts(15.))
                        .w_full(),
                ),
        )
        .child(
            div()
                .relative()
                .py(px(6.))
                .child(div().relative().flex().flex_col().child(list).child(fade)),
        );
    let boxed = motion::pop(boxed, "pal-in", 16.);
    motion::fade(scrim(vp, cx).child(boxed), "scrim-in").into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BoxRow, Fleet, ProjectRow, SessionRow};
    use crate::projects::session_key;
    use mellifer_core::Session;
    use mellifer_protocol::ProjectView;
    use std::sync::Arc;

    fn all(m: &Model) -> Vec<Item> {
        items(m, SessionKind::Claude, &State::default(), &|_| false)
    }

    fn labels(items: &[Item]) -> Vec<&str> {
        items.iter().map(|i| i.label.as_str()).collect()
    }

    /// Id, kind, title and when it was last used.
    type Row = (Id, SessionKind, &'static str, i64);

    /// No crews; projects with their sessions.
    fn live(projects: &[(&str, &[Row])]) -> Model {
        let mut fleet = Fleet::default();
        let mut rows = Vec::new();
        for (n, (name, sessions)) in projects.iter().enumerate() {
            let pid = n as Id + 1;
            fleet.projects.push(ProjectView {
                project: mellifer_core::Project {
                    id: pid,
                    name: name.to_string(),
                    path: format!("/{name}"),
                    box_name: None,
                },
                sessions: sessions
                    .iter()
                    .map(|(id, kind, title, at)| Session {
                        id: *id,
                        project_id: pid,
                        kind: *kind,
                        title: title.to_string(),
                        state: mellifer_core::SessionState::Idle,
                        agent_session: None,
                        options: Default::default(),
                        error: None,
                        cost_usd: 0.,
                        run: Vec::new(),
                        created_at: 0,
                        updated_at: *at,
                        copy: None,
                        port: None,
                    })
                    .collect(),
            });
            rows.push(ProjectRow {
                id: Some(pid),
                key: Some(project_key(pid)),
                name: name.to_string(),
                count: None,
                sessions: sessions
                    .iter()
                    .map(|(id, kind, title, _)| SessionRow {
                        key: session_key(*id, *kind),
                        name: title.to_string(),
                        dot: mellifer_ui::Dot::Done,
                        state: String::new(),
                        chip: false,
                    })
                    .collect(),
            });
        }
        Model {
            boxes: vec![BoxRow {
                key: Some(crate::model::HOST_KEY.into()),
                name: "mac".into(),
                meta: String::new(),
                down: false,
                projects: rows,
            }],
            fleet: Some(Arc::new(fleet)),
            ..Model::default()
        }
    }

    fn shops() -> Model {
        use SessionKind::*;
        live(&[
            (
                "shop",
                &[
                    (1, Claude, "Fix the cart", 30),
                    (2, Terminal, "terminal 1", 10),
                    (3, Codex, "Cart totals", 20),
                ],
            ),
            ("blog", &[(4, Terminal, "terminal 1", 40)]),
        ])
    }

    #[test]
    fn a_crew_on_two_machines_is_listed_once() {
        let row = |name: &str| BoxRow {
            key: Some(format!("box:{name}")),
            name: name.into(),
            meta: String::new(),
            down: false,
            projects: vec![ProjectRow {
                id: None,
                key: Some("crew:web".into()),
                name: "web".into(),
                count: None,
                sessions: vec![],
            }],
        };
        let m = Model {
            boxes: vec![row("mac"), row("gpu")],
            ..Model::default()
        };
        let all = all(&m);
        let n = |g: &str| all.iter().filter(|i| i.group == g).count();
        assert_eq!((n("Boxes"), n("Crews")), (2, 5));
        assert!(all.iter().any(|i| i.action == Action::NewCrew));
    }

    #[test]
    fn demo_palette_has_pages_sessions_and_crews() {
        let shown = filter(all(&Model::demo()), "");
        assert!(shown.iter().any(|i| i.action == Action::Go(Page::Review)));
        assert!(shown.iter().any(|i| i.group == "Recent"));
        // A heading and its first item: the item is the second child.
        assert_eq!(child_index(&shown, 0), 1);
        let group = shown[0].group;
        let next = shown.iter().position(|i| i.group != group).unwrap();
        assert_eq!(child_index(&shown, next), next + 2);
        assert!(!filter(all(&Model::demo()), "review").is_empty());
    }

    #[test]
    fn the_last_chat_comes_first_without_the_one_on_screen() {
        let mut m = shops();
        assert_eq!(
            labels(&filter(all(&m), ""))[..4],
            ["terminal 1", "Fix the cart", "Cart totals", "terminal 1"]
        );
        m.selected = Some("term:4".into());
        let shown = filter(all(&m), "");
        assert_eq!(shown[0].action, Action::Select("chat:1".into()));
        assert_eq!(shown[0].detail, "shop");
        // It is still found by its name.
        assert_eq!(filter(all(&m), "blog term")[0].label, "terminal 1");
        // Someone who needs you goes before it.
        m.need_count = 1;
        assert_eq!(filter(all(&m), "")[0].action, Action::NextNeed);
    }

    #[test]
    fn only_six_recent_ones_are_listed() {
        let many: Vec<_> = (1..=9)
            .map(|i| (i, SessionKind::Claude, "chat", i))
            .collect();
        let m = live(&[("shop", &many)]);
        let recent = |q| filter(all(&m), q).iter().filter(|i| i.at > 0).count();
        assert_eq!((recent(""), recent("chat")), (RECENT, 9));
    }

    #[test]
    fn without_a_crew_there_is_nothing_about_crews() {
        let shown = filter(all(&shops()), "");
        for a in [Action::NewAgent, Action::NewGoal, Action::DraftPr] {
            assert!(!shown.iter().any(|i| i.action == a), "{a:?}");
        }
        assert!(!shown.iter().any(|i| i.action == Action::Go(Page::Review)));
        assert!(shown.iter().any(|i| i.action == Action::Go(Page::Usage)));
        let new = shown.iter().find(|i| i.group == "Start").unwrap();
        assert_eq!(
            (new.label.as_str(), new.keys.clone()),
            ("New Claude chat in shop", State::default().show("chat.new"))
        );
    }

    #[test]
    fn hosts_that_arent_boxes_can_be_connected() {
        let mut m = shops();
        let hosts = serde_json::json!([
            {"name": "gpu-box", "user": "alek", "address": "10.0.0.5"},
            {"name": "nas", "address": "10.0.0.6", "connected": "nas"},
        ]);
        let ok = crate::model::Reply::Ok(hosts);
        m.replies.insert("box.hosts".into(), ok);
        let found = filter(all(&m), "connect gpu");
        assert_eq!(found[0].action, Action::ConnectBox("gpu-box".into()));
        assert_eq!(found[0].detail, "alek@10.0.0.5");
        assert!(!labels(&filter(all(&m), "connect")).contains(&"Connect nas"));
        // Only when searched for.
        assert!(!labels(&filter(all(&m), "")).contains(&"Connect gpu-box"));
    }

    #[test]
    fn words_find_a_terminal_by_its_project() {
        let found = filter(all(&shops()), "shop term");
        assert_eq!(found[0].action, Action::Select("term:2".into()));
        assert!(!found.iter().any(|i| i.detail == "blog"));
        assert_eq!(filter(all(&shops()), "shell blog")[0].detail, "blog");
        assert!(filter(all(&shops()), "shop xyz").is_empty());
    }

    /// Projects, every command and every setting, by their names.
    #[test]
    fn everything_is_found_by_its_name() {
        let m = shops();
        let shop = &filter(all(&m), "blog")[0];
        assert_eq!(shop.action, Action::Select("project:2".into()));
        let keys = State::default();
        let mut all = all(&m);
        all.extend(keys::ALL.iter().map(|c| command(c, &keys)));
        all.extend(settings());
        for c in keys::ALL {
            let found = filter(all.clone(), c.label);
            let i = found.iter().find(|i| i.action == Action::Cmd(c.id));
            let i = i.unwrap_or_else(|| panic!("{}", c.id));
            assert_eq!(i.keys, keys.show(c.id));
            // The others have a fuller name: "New terminal in shop".
            assert!(!c.palette || found[0].label == c.label, "{}", c.id);
        }
        for d in crate::prefs::ALL.iter().filter(|d| d.here()) {
            let to = Action::Setting(d.title.into());
            assert!(filter(all.clone(), d.title).iter().any(|i| i.action == to));
        }
        let split = filter(all, "split");
        assert_eq!(split[0].action, Action::Cmd("split.right"));
    }

    #[test]
    fn typos_are_forgiven() {
        let keys = State::default();
        let mut all = all(&shops());
        all.extend(keys::ALL.iter().map(|c| command(c, &keys)));
        let first = |q: &str| filter(all.clone(), q).first().map(|i| i.label.clone());
        for (q, label) in [
            ("setings", "Settings"),
            ("splti right", "Split right"),
            ("keybord", "Keyboard shortcuts"),
            ("cart totls", "Cart totals"),
            ("sidbar", "Show or hide the sidebar"),
        ] {
            assert_eq!(first(q).as_deref(), Some(label), "{q}");
        }
        // Not too much: this is a question for the agent.
        for q in ["why is the build so slow", "xyzzy", "abc"] {
            assert_eq!(first(q), None, "{q}");
        }
    }

    #[test]
    fn a_better_match_goes_first() {
        // The start of the title, the start of a word, then anywhere.
        assert_eq!(
            labels(&filter(all(&shops()), "cart"))[..2],
            ["Cart totals", "Fix the cart"]
        );
        let m = live(&[(
            "shop",
            &[
                (1, SessionKind::Claude, "Unfixable", 9),
                (2, SessionKind::Claude, "Please fix it", 5),
                (3, SessionKind::Claude, "Fix a", 1),
                (4, SessionKind::Claude, "Fix b", 2),
            ],
        )]);
        assert_eq!(
            labels(&filter(all(&m), "FIX")),
            ["Fix b", "Fix a", "Please fix it", "Unfixable"]
        );
    }

    #[test]
    fn what_is_being_deleted_is_not_listed() {
        let m = shops();
        let left = |gone: &'static str| {
            let v = items(&m, SessionKind::Claude, &State::default(), &|k| k == gone);
            v.iter().filter(|i| i.group == "Recent").count()
        };
        assert_eq!((left("chat:1"), left("project:1")), (3, 1));
        let v = items(&m, SessionKind::Claude, &State::default(), &|k| {
            k == "project:1"
        });
        assert!(!v.iter().any(|i| i.label == "shop"));
        assert!(v.iter().any(|i| i.label == "New terminal in blog"));
    }

    #[test]
    fn the_open_chat_can_be_deleted_by_typing() {
        let mut m = shops();
        m.selected = Some("chat:1".into());
        let remove = Action::Remove {
            key: "chat:1".into(),
            project: 1,
        };
        assert_eq!(filter(all(&m), "delete")[0].action, remove);
        assert!(!filter(all(&m), "").iter().any(|i| i.action == remove));
    }

    #[test]
    fn matched_letters() {
        let at = |label: &str, q: &str| -> Vec<(usize, usize)> {
            let all = matched(label, q).into_iter();
            all.map(|r| (r.start, r.end)).collect()
        };
        assert_eq!(at("Fix the cart", "cart fix"), [(0, 3), (8, 12)]);
        assert_eq!(at("Fix the cart", "fix th"), [(0, 6)]);
        assert_eq!(at("Über uns", "über"), [(0, 5)]);
        assert_eq!(at("Fix", ""), []);
        assert_eq!(at("aab", "aa ab"), [(0, 3)]);
    }

    #[test]
    fn keys_move_the_selection() {
        assert_eq!(moved("down", 2, 3), Some(0));
        assert_eq!(moved("up", 0, 3), Some(2));
        assert_eq!(moved("pagedown", 1, 30), Some(1 + PAGE));
        assert_eq!(moved("pageup", 3, 30), Some(0));
        assert_eq!(moved("end", 0, 30), Some(29));
        assert_eq!(moved("home", 9, 30), Some(0));
        assert_eq!(moved("down", 0, 0), Some(0));
        assert_eq!(moved("x", 0, 3), None);
    }
}
