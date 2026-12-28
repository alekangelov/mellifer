//! Search hits to jump to, saved prompts, a project's settings and commands,
//! branches, one message to both agents, and export. The pages are in
//! `pages/{search,prompts,schedules}.rs`, the sheets in `library_sheets.rs`.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder,
};
use mellifer_core::library::{ProjectCommand, ProjectSettings, Prompt, blanks};
use mellifer_core::session::ChatOptions;
use mellifer_core::{Id, Session, SessionKind};
use mellifer_protocol::library::{Library, method};
use mellifer_protocol::{ChatMessage, ProjectView, method as main_method};
use mellifer_ui::{BtnKind, button_sm, c, ca, color::*, hsla, icon, px, rd, text};
use serde_json::json;

use crate::context::{Item as MenuItem, item};
use crate::layout::Zone;
use crate::library_sheets as sheets;
use crate::model::{FeedItem, SessionView};
use crate::pages::Page;
use crate::projects::{project_key, session_id, session_key};
use crate::view::{MainView, tip};

/// The app's side of what is kept in [`Library`].
#[derive(Default)]
pub struct State {
    pub search: crate::pages::search::State,
    /// Where in a chat to go, until it has been shown.
    jump: Option<Jump>,
    /// The prompt a command was typed at, by terminal. The same prompt again
    /// means that it ended.
    typed_at: HashMap<String, String>,
}

struct Jump {
    key: String,
    seq: i64,
    asked: Instant,
    /// Since when the place is on screen.
    seen: Rc<std::cell::Cell<Option<Instant>>>,
}

/// A chat that takes longer to open isn't scrolled any more.
const WAIT: Duration = Duration::from_secs(18);
/// How long the place stays marked.
const MARKED: Duration = Duration::from_millis(2600);

/// What the palette does with these.
#[derive(Debug, Clone, PartialEq)]
pub enum Do {
    Prompt(Id),
    Run {
        project: Id,
        command: ProjectCommand,
    },
    Settings(Id),
    Export(Id),
}

pub fn run(v: &mut MainView, what: Do, window: &mut Window, cx: &mut Context<MainView>) {
    match what {
        Do::Prompt(id) => v.use_prompt(id, window, cx),
        Do::Run { project, command } => v.run_command(project, command, false, cx),
        Do::Settings(id) => sheets::project(v, id, window, cx),
        Do::Export(id) => v.export_chat(id, cx),
    }
}

impl MainView {
    pub(crate) fn library(&self) -> Option<&Library> {
        self.model.fleet.as_ref().map(|f| &f.library)
    }

    pub(crate) fn project_view(&self, id: Id) -> Option<&ProjectView> {
        let f = self.model.fleet.as_ref()?;
        f.projects.iter().find(|p| p.project.id == id)
    }

    pub(crate) fn project_name(&self, id: Id) -> String {
        self.project_view(id)
            .map(|p| match &p.project.box_name {
                Some(b) => format!("{} on {b}", p.project.name),
                None => p.project.name.clone(),
            })
            .unwrap_or_default()
    }

    /// The project on screen, else the first there is.
    pub(crate) fn some_project(&self) -> Option<Id> {
        if let Some((p, _)) = self.model.cur_project() {
            return Some(p.project.id);
        }
        let all = &self.model.fleet.as_ref()?.projects;
        all.iter()
            .map(|p| p.project.id)
            .find(|id| !self.toasts.removals.hides(&project_key(*id)))
    }

    // --------------------------------------------------- jumping to a place

    /// Open the chat `key`, at event `seq` of it.
    pub(crate) fn jump_to(&mut self, key: String, seq: Option<i64>, cx: &mut Context<Self>) {
        self.go(Page::Session, cx);
        self.pages.lib.jump = seq.map(|seq| Jump {
            key: key.clone(),
            seq,
            asked: Instant::now(),
            seen: Default::default(),
        });
        self.select(key, cx);
        cx.notify();
    }

    /// The row to jump to, until it was on screen: only rows on screen are
    /// built, so the list has to go there first.
    pub(crate) fn jump_first(&self, s: &SessionView) -> Option<usize> {
        let j = self.pages.lib.jump.as_ref()?;
        let here = self.model.selected.as_ref() == Some(&j.key);
        (here && j.seen.get().is_none() && j.asked.elapsed() <= WAIT)
            .then(|| target(&s.seqs, &s.feed, j.seq))
            .flatten()
    }

    /// Row `ix` of the feed. The one that was jumped to is marked for a moment.
    pub(crate) fn jump_row(
        &self,
        key: &str,
        ix: usize,
        s: &SessionView,
        el: AnyElement,
    ) -> AnyElement {
        let Some(j) = self.pages.lib.jump.as_ref().filter(|j| j.key == key) else {
            return el;
        };
        if target(&s.seqs, &s.feed, j.seq) != Some(ix) {
            return el;
        }
        let age = j.seen.get().map_or(Duration::ZERO, |t| t.elapsed());
        if age > MARKED || (j.seen.get().is_none() && j.asked.elapsed() > WAIT) {
            return el;
        }
        let seen = j.seen.clone();
        let left = 1. - age.as_secs_f32() / MARKED.as_secs_f32();
        div()
            .relative()
            .rounded(rd(8.))
            .bg(ca(SAGE, 0.18 * (left / 0.6).min(1.)))
            .child(el)
            .child(
                gpui::canvas(
                    // The list is being drawn: it can't be scrolled from here.
                    move |_, window, _| {
                        if seen.get().is_none() {
                            seen.set(Some(Instant::now()));
                        }
                        window.request_animation_frame();
                    },
                    |_, _, _, _| (),
                )
                .absolute()
                .top_0()
                .size_0(),
            )
            .into_any_element()
    }

    // -------------------------------------------------------------- prompts

    pub(crate) fn use_prompt(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        let all = self.library().map_or(&[][..], |l| &l.prompts);
        let Some(p) = all.iter().find(|p| p.id == id).cloned() else {
            return;
        };
        let here = self.model.cur_project().map(|(p, _)| p.project.id);
        // One of another project is used there.
        if here.is_none() || (p.project_id.is_some() && p.project_id != here) {
            let Some(to) = p.project_id.or(self.some_project()) else {
                crate::toast::push(self, "Open a folder first");
                cx.notify();
                return;
            };
            self.blank_chat(to, window, cx);
            self.settle_draft(window, cx);
        } else {
            self.go(Page::Session, cx);
        }
        if blanks(&p.text).is_empty() {
            self.put_in_box(&p.text, window, cx);
        } else {
            sheets::fill_in(self, p, window, cx);
        }
    }

    /// Before what is in the message box already.
    pub(crate) fn put_in_box(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.restore(text.into(), window, cx);
        self.focus_input(window, cx);
    }

    /// The prompts offered in project `id`: its own first.
    pub(crate) fn prompts_for(&self, id: Id) -> Vec<&Prompt> {
        let all = self.library().map_or(&[][..], |l| &l.prompts);
        let mut out: Vec<&Prompt> = all
            .iter()
            .filter(|p| p.project_id.is_none_or(|p| p == id))
            .collect();
        out.sort_by_key(|p| p.project_id.is_none());
        out
    }

    // ------------------------------------------------- a project's defaults

    pub(crate) fn project_settings(&self, id: Id) -> Option<&ProjectSettings> {
        self.library()?.projects.get(&id)
    }

    /// Who the empty chat on screen starts with, if its project says so.
    fn project_default(&self) -> Option<(SessionKind, Option<&String>)> {
        let (p, None) = self.model.cur_project()? else {
            return None;
        };
        let set = self.project_settings(p.project.id)?;
        Some((set.agent?, set.model.as_ref()))
    }

    /// Picked for the empty chat on screen, against its project's default.
    fn picked(&self) -> Option<&(String, SessionKind, ChatOptions)> {
        let p = self.comp.picked.as_ref()?;
        (Some(&p.0) == self.model.selected.as_ref()).then_some(p)
    }

    /// Who the next new chat is with.
    pub(crate) fn next_agent(&self) -> SessionKind {
        match (self.project_default(), self.picked()) {
            (Some(_), Some(p)) => p.1,
            (Some((kind, _)), None) => kind,
            _ => self.chat_agent,
        }
    }

    /// What a new chat with `kind` runs with here, given what it runs with
    /// elsewhere.
    pub(crate) fn options_here(&self, kind: SessionKind, usual: ChatOptions) -> ChatOptions {
        match (self.project_default(), self.picked()) {
            (Some(_), Some(p)) if p.1 == kind => p.2.clone(),
            (Some((k, Some(m))), _) if k == kind => ChatOptions {
                model: Some(m.clone()),
                ..usual
            },
            _ => usual,
        }
    }

    /// Keep a pick made in a project with a default of its own out of the
    /// others. `false`: it has none.
    pub(crate) fn pick_here(&mut self, kind: SessionKind, options: &ChatOptions) -> bool {
        let own = self.project_default().is_some();
        if own && let Some(key) = self.model.selected.clone() {
            self.comp.picked = Some((key, kind, options.clone()));
        }
        own
    }

    /// A new chat with `kind`, whoever the project would start with.
    pub(crate) fn blank_with(
        &mut self,
        project: Id,
        kind: SessionKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.blank_chat(project, window, cx);
        let set = self.project_settings(project);
        if set.is_some_and(|s| s.agent.is_some_and(|a| a != kind)) {
            let usual = self.usual_options(kind);
            self.comp.picked = Some((project_key(project), kind, usual));
        } else {
            self.chat_agent = kind;
        }
    }

    // ------------------------------------------------------------- commands

    /// The terminal that command `name` of `project` has, if it is open.
    /// One in the copy of the chat in front is not the one in the folder.
    fn command_terminal(&self, project: Id, name: &str) -> Option<String> {
        let p = self.project_view(project)?;
        let copy = self.copy_in_front(project).map(|(_, c)| c);
        let name = &copy.map_or(name.to_string(), |c| c.named(name));
        let copy = copy.map(|c| &c.id);
        p.sessions
            .iter()
            .filter(|s| !s.kind.is_chat() && s.title == *name)
            .filter(|s| s.copy.as_ref().map(|c| &c.id) == copy)
            .map(|s| session_key(s.id, s.kind))
            .rfind(|k| !self.toasts.removals.hides(k))
    }

    fn project_of(&self, key: &str) -> Option<&ProjectView> {
        let all = &self.model.fleet.as_ref()?.projects;
        let has = |p: &&ProjectView| p.sessions.iter().any(|s| session_key(s.id, s.kind) == key);
        all.iter().find(has)
    }

    /// Whether the command in terminal `key` ended. `None`: nobody knows, like
    /// after a restart of the app.
    fn command_ended(&self, key: &str) -> Option<bool> {
        let Some(prompt) = self.pages.lib.typed_at.get(key) else {
            // One here that wasn't opened since the app started gets a new shell.
            let here = self
                .project_of(key)
                .is_some_and(|p| p.project.box_name.is_none());
            return (here && self.stabs.terms.get(key).is_none()).then_some(true);
        };
        let t = self.stabs.terms.get(key).filter(|t| t.is_live())?;
        Some(t.before_cursor() == *prompt)
    }

    fn command_runs(&self, project: Id, key: &str) -> bool {
        // On a box it went on while the app was closed.
        let on_box = self
            .project_view(project)
            .is_some_and(|p| p.project.box_name.is_some());
        !self.command_ended(key).unwrap_or(!on_box)
    }

    /// Run it in a terminal of its own. While it runs already it is shown,
    /// unless it is to start `again`.
    pub(crate) fn run_command(
        &mut self,
        project: Id,
        command: ProjectCommand,
        again: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(key) = self.command_terminal(project, &command.name) {
            let runs = self.command_runs(project, &key);
            if again {
                self.remove_session(key, project, cx);
            } else if runs {
                self.go(Page::Session, cx);
                self.select(key, cx);
                return;
            }
        }
        if command.from.is_none() {
            self.start_command(project, command, cx);
            return;
        }
        // It comes from a file that may say something else by now.
        self.act_then(
            method::PROJECT_COMMANDS,
            json!({"id": project}),
            "command",
            None,
            move |this, v, _, cx| {
                let found: Vec<ProjectCommand> =
                    serde_json::from_value(v.clone()).unwrap_or_default();
                if mellifer_core::found::changed(&command, &found) {
                    let now = found.into_iter().find(|f| f.command == command.command);
                    sheets::agree(this, project, command, now, cx);
                } else {
                    this.start_command(project, command, cx);
                }
            },
            cx,
        );
    }

    pub(crate) fn start_command(
        &mut self,
        project: Id,
        command: ProjectCommand,
        cx: &mut Context<Self>,
    ) {
        let open = self.command_terminal(project, &command.name);
        if let Some(key) = open.filter(|k| self.command_ended(k) == Some(true)) {
            self.go(Page::Session, cx);
            self.select(key.clone(), cx);
            self.type_when_ready(key, command.command, cx);
            return;
        }
        let copy = self.copy_in_front(project);
        let title = copy.map_or(command.name.clone(), |(_, c)| c.named(&command.name));
        let beside = copy.map(|(id, _)| id);
        self.act_then(
            main_method::SESSION_CREATE,
            json!({"project_id": project, "kind": SessionKind::Terminal, "beside": beside}),
            "terminal",
            None,
            move |this, v, _, cx| {
                let Some(id) = v["id"].as_i64() else { return };
                let key = session_key(id, SessionKind::Terminal);
                this.act(
                    main_method::SESSION_RENAME,
                    json!({"id": id, "text": title}),
                    "session",
                    |_| None,
                    cx,
                );
                this.go(Page::Session, cx);
                this.select(key.clone(), cx);
                this.type_when_ready(key, command.command, cx);
            },
            cx,
        );
    }

    /// Type `line` once the shell of terminal `key` shows its prompt. A box
    /// may take a while to answer.
    fn type_when_ready(&mut self, key: String, line: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (mut quiet, mut last) = (0, String::new());
            for _ in 0..300 {
                let wait = Duration::from_millis(100);
                cx.background_executor().timer(wait).await;
                let now = this.update(cx, |v, _| {
                    let t = v.stabs.terms.get(&key).filter(|t| t.is_live())?;
                    Some(t.before_cursor())
                });
                let Ok(now) = now else { return };
                let now = now.unwrap_or_default();
                // The same prompt for a moment: the shell has started up.
                let same = !now.trim().is_empty() && now == last;
                quiet = if same { quiet + 1 } else { 0 };
                last = now;
                if quiet >= 3 {
                    let _ = this.update(cx, |v, cx| {
                        if let Some(t) = v.stabs.terms.get(&key) {
                            t.write(format!("{line}\r").as_bytes());
                            v.pages.lib.typed_at.insert(key, last);
                        }
                        cx.notify();
                    });
                    return;
                }
            }
            let _ = this.update(cx, |v, cx| {
                let why = format!("The terminal didn't start, so this didn't run: {line}");
                crate::toast::error(v, why);
                cx.notify();
            });
        })
        .detach();
    }

    /// Under the message box of an empty chat: the project's commands.
    pub(crate) fn command_row(&self, project: Id, cx: &mut Context<Self>) -> Div {
        let set = self.project_settings(project);
        let all = set.map_or(&[][..], |s| &s.commands);
        let chip = |id: String| {
            div()
                .id(SharedString::from(id))
                .h(px(28.))
                .px(px(10.))
                .rounded(rd(7.))
                .border_1()
                .border_color(c(LINE2))
                .flex()
                .items_center()
                .gap(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(mellifer_ui::hover()))
        };
        let mut row = div().flex().flex_wrap().gap(px(8.)).px(px(6.)).pb(px(8.));
        for (ix, cmd) in all.iter().enumerate() {
            let open = self
                .command_terminal(project, &cmd.name)
                .is_some_and(|k| self.command_runs(project, &k));
            let (run, again) = (cmd.clone(), cmd.clone());
            let line = SharedString::from(cmd.command.clone());
            row = row.child(
                chip(format!("cmd-{ix}"))
                    .child(icon("terminal", 13., if open { SAGE } else { MUTE }))
                    .child(text(cmd.name.clone(), 13., INK2))
                    .tooltip(move |w, cx| {
                        gpui_component::tooltip::Tooltip::new(line.clone()).build(w, cx)
                    })
                    .when(open, |d| {
                        d.child(
                            div()
                                .id(("again", ix))
                                .child(icon("reload", 12., MUTE))
                                .tooltip(tip("Run it again"))
                                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    v.run_command(project, again.clone(), true, cx);
                                })),
                        )
                    })
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        v.run_command(project, run.clone(), false, cx);
                    })),
            );
        }
        let label = if set.is_none() {
            "Set up this project"
        } else {
            "Project settings"
        };
        row.child(
            chip("project-settings".into())
                .border_color(gpui::transparent_black())
                .child(icon("settings", 13., MUTE))
                .child(text(label, 13., MUTE))
                .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| {
                    sheets::project(v, project, window, cx);
                })),
        )
    }

    // -------------------------------------------- branches, both and export

    pub(crate) fn branch_chat(&mut self, id: Id, seq: i64, cx: &mut Context<Self>) {
        self.act_then(
            method::SESSION_BRANCH,
            json!({"id": id, "seq": seq}),
            "branch",
            None,
            |this, v, window, cx| {
                if let Ok(s) = serde_json::from_value::<Session>(v.clone()) {
                    this.select(session_key(s.id, s.kind), cx);
                    this.focus_input(window, cx);
                }
            },
            cx,
        );
    }

    /// The chat on screen and the event of row `ix`.
    fn place_of(&self, s: &SessionView, ix: usize) -> Option<(Id, i64)> {
        let (_, Some(chat)) = self.model.cur_project()? else {
            return None;
        };
        (chat.kind.is_chat()).then_some((chat.id, *s.seqs.get(ix)?))
    }

    /// Below a finished answer (row `ix`): copy it, or go on from there.
    pub(crate) fn answer_actions(
        &self,
        s: &SessionView,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (id, seq) = self.place_of(s, ix)?;
        let small = |id: &'static str, name: &'static str, t: &'static str| {
            div()
                .id((id, ix))
                .size(px(24.))
                .rounded(rd(6.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(mellifer_ui::hover()))
                .child(icon(name, 13., MUTE))
                .tooltip(tip(t))
        };
        let copy = cx.listener(move |v, _: &ClickEvent, _, cx| {
            // Put together only now: a long feed is drawn often.
            let feed = v.model.session.as_ref().map(|s| s.feed.clone());
            let said = answer(&feed.unwrap_or_default(), ix);
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(said));
            crate::toast::push(v, "Copied");
            cx.notify();
        });
        let branch = cx.listener(move |v, _: &ClickEvent, _, cx| v.branch_chat(id, seq, cx));
        // Only below the last one: earlier answers' changes may be gone.
        let changes = ix + 1 == s.feed.len() && crate::inspect::badge(&self.model, 2).is_some();
        let changes = changes.then(|| {
            let read = |v: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                crate::pages::changes::open_answer(v, cx)
            };
            small("read-changes", "diff", "Read what it changed").on_click(cx.listener(read))
        });
        let last = ix + 1 == s.feed.len();
        let ship = (last && crate::pages::changes::here(self)).then(|| {
            let open = |v: &mut Self, _: &ClickEvent, w: &mut Window, cx: &mut Context<Self>| {
                crate::pages::changes::open_ship(v, w, cx)
            };
            small(
                "ship-changes",
                "arrow-up",
                "Commit, push and open a pull request",
            )
            .on_click(cx.listener(open))
        });
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .child(small("copy-answer", "copy", "Copy this answer").on_click(copy))
                .child(
                    small("branch", "branch", "New chat from here. This one stays")
                        .on_click(branch),
                )
                .children(changes)
                .children(ship),
        )
    }

    /// More for the right-click menu of row `ix`.
    pub(crate) fn row_menu_items(&self, ix: usize) -> Vec<MenuItem> {
        let mut out = Vec::new();
        let Some(s) = self.model.session.as_ref().filter(|_| !self.model.demo) else {
            return out;
        };
        if let Some((id, seq)) = self.place_of(s, ix) {
            out.push(
                item("New chat from here", move |v, _, cx| {
                    v.branch_chat(id, seq, cx)
                })
                .icon("branch"),
            );
        }
        if let Some(FeedItem::User(t)) = s.feed.get(ix) {
            let t = t.to_string();
            out.push(
                item("Save as a prompt", move |v, window, cx| {
                    let p = Prompt {
                        text: t.clone(),
                        ..Default::default()
                    };
                    sheets::prompt(v, p, window, cx);
                })
                .icon("plus"),
            );
        }
        out
    }

    /// Send `m` to both agents and show the answers side by side.
    pub(crate) fn ask_both(&mut self, project: Id, m: ChatMessage, cx: &mut Context<Self>) {
        let params = json!({
            "project_id": project, "text": m.text, "attachments": m.attachments,
            "claude": self.fresh_options(SessionKind::Claude),
            "codex": self.fresh_options(SessionKind::Codex),
        });
        self.act_then(
            method::SESSION_BOTH,
            params,
            "chat",
            Some(m),
            |this, v, window, cx| {
                let two: Vec<Session> = serde_json::from_value(v.clone()).unwrap_or_default();
                if let [a, b] = &two[..] {
                    this.go(Page::Session, cx);
                    this.select(session_key(a.id, a.kind), cx);
                    this.beside(session_key(b.id, b.kind), window, cx);
                }
            },
            cx,
        );
    }

    /// Show `key` in a pane to the right.
    fn beside(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
        let was = self.panes_on_screen().len();
        self.split_pane(Zone::Right, cx);
        self.settle_panes(window, cx);
        if self.panes_on_screen().len() > was {
            self.select(key, cx);
        }
    }

    /// The other answer to the same message, while there is one.
    fn partner(&self, id: Id) -> Option<String> {
        let key = |id: Id| {
            let f = self.model.fleet.as_ref()?;
            let mut all = f.projects.iter().flat_map(|p| &p.sessions);
            let s = all.find(|s| s.id == id)?;
            Some(session_key(id, s.kind))
        };
        let other = key(*self.library()?.pairs.get(&id)?)?;
        (!self.toasts.removals.hides(&other)).then_some(other)
    }

    /// Above the message box of a chat that was asked along with another.
    pub(crate) fn keep_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (p, Some(s)) = self.model.cur_project()? else {
            return None;
        };
        let other = self.partner(s.id)?;
        let (id, project) = (s.id, p.project.id);
        let (me, them) = match s.kind {
            SessionKind::Claude => (crate::projects::agent_label(s.kind), "Codex"),
            k => (crate::projects::agent_label(k), "Claude"),
        };
        let shown = self
            .panes_on_screen()
            .into_iter()
            .any(|p| self.key_in(p).as_ref() == Some(&other));
        let show = other.clone();
        let keep = cx.listener(move |v, _: &ClickEvent, _, cx| {
            v.act(
                method::SESSION_KEEP,
                json!({"id": id}),
                "session",
                |_| None,
                cx,
            );
            v.remove_session(other.clone(), project, cx);
        });
        let bar = div()
            .w_full()
            .max_w(crate::looks::chat_width())
            .mx_auto()
            .h(px(40.))
            .pl(px(14.))
            .pr(px(6.))
            .rounded(rd(10.))
            .border_1()
            .border_color(c(LINE2))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(icon("split", 14., MUTE))
            .child(
                crate::view::clipped(text(format!("{them} was asked the same"), 13., INK2))
                    .flex_1(),
            )
            .when(!shown, |d| {
                d.child(
                    button_sm(BtnKind::Ghost)
                        .id("show-other")
                        .cursor_pointer()
                        .text_color(c(INK2))
                        .child(format!("Show {them}"))
                        .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| {
                            v.beside(show.clone(), window, cx);
                        })),
                )
            })
            .child(
                button_sm(BtnKind::Default)
                    .id("keep-this")
                    .cursor_pointer()
                    .child(format!("Keep {me}"))
                    .tooltip(tip(
                        "Go on with this one, which may then edit. Deletes the other chat",
                    ))
                    .on_click(keep),
            );
        Some(div().px(px(24.)).pb(px(8.)).child(bar))
    }

    /// Save a chat as Markdown, where the user says.
    pub(crate) fn export_chat(&mut self, id: Id, cx: &mut Context<Self>) {
        self.act_then(
            method::SESSION_EXPORT,
            json!({"id": id}),
            "export",
            None,
            |_, v, window, cx| {
                let (Some(name), Some(text)) = (v["name"].as_str(), v["text"].as_str()) else {
                    return;
                };
                let text = text.to_string();
                let home = mellifer_sys::user_home().unwrap_or_default();
                let docs = home.join("Documents");
                let dir = if docs.is_dir() { docs } else { home };
                let picked = cx.prompt_for_new_path(&dir, Some(name));
                cx.spawn_in(window, async move |this, cx| {
                    let said = match picked.await {
                        Ok(Ok(Some(path))) => std::fs::write(&path, text)
                            .map(|()| format!("Saved {}", path.display()))
                            .map_err(|e| format!("Couldn't save it: {e}")),
                        Ok(Err(e)) => Err(format!("Couldn't open the save dialog: {e}")),
                        _ => return,
                    };
                    let _ = this.update(cx, |v, cx| {
                        match said {
                            Ok(t) => crate::toast::push(v, t),
                            Err(t) => crate::toast::error(v, t),
                        }
                        cx.notify();
                    });
                })
                .detach();
            },
            cx,
        );
    }
}

/// The row to jump to for event `seq`: its text, not a tool it called too.
fn target(seqs: &[i64], feed: &[FeedItem], seq: i64) -> Option<usize> {
    let said = |ix: &usize| matches!(feed.get(*ix), Some(FeedItem::User(_) | FeedItem::Prose(_)));
    let of = |ix: &usize| seqs[*ix] == seq;
    let all = || 0..seqs.len();
    let exact = all().filter(of).find(said).or_else(|| all().find(of));
    // One that isn't shown by itself: what comes after it.
    exact.or_else(|| all().find(|ix| seqs[*ix] > seq))
}

/// What the agent said in the answer that row `end` belongs to.
fn answer(feed: &[FeedItem], end: usize) -> String {
    let feed = &feed[..feed.len().min(end + 1)];
    let asked = feed.iter().rposition(|f| matches!(f, FeedItem::User(_)));
    let said: Vec<&str> = feed[asked.map_or(0, |i| i + 1)..]
        .iter()
        .filter_map(|f| match f {
            FeedItem::Prose(t) => Some(&**t),
            _ => None,
        })
        .collect();
    said.join("\n\n")
}

/// What the palette lists of these: group, icon, label, detail.
pub fn palette(v: &MainView) -> Vec<(&'static str, &'static str, String, String, Do)> {
    let mut out = Vec::new();
    if v.model.demo {
        return out;
    }
    if let Some(id) = v.some_project() {
        let name = v.project_name(id);
        for c in v.project_settings(id).map_or(&[][..], |s| &s.commands) {
            let run = Do::Run {
                project: id,
                command: c.clone(),
            };
            let label = format!("Run {}", c.name);
            out.push(("Commands", "terminal", label, name.clone(), run));
        }
        let label = format!("Settings of {name}");
        out.push((
            "Commands",
            "settings",
            label,
            String::new(),
            Do::Settings(id),
        ));
    }
    for p in v.library().map_or(&[][..], |l| &l.prompts) {
        let of = p.project_id.map(|id| v.project_name(id));
        let label = format!("/{}", p.name);
        let act = Do::Prompt(p.id);
        out.push(("Prompts", "pencil", label, of.unwrap_or_default(), act));
    }
    if let Some((_, Some(s))) = v.model.cur_project()
        && s.kind.is_chat()
    {
        let label = "Export this chat as Markdown".to_string();
        out.push(("Actions", "file", label, s.title.clone(), Do::Export(s.id)));
    }
    out
}

/// The agent's mark, or a terminal.
pub fn chat_mark(kind: SessionKind) -> AnyElement {
    match kind.agent() {
        Some(a) => crate::view::agent_mark(a).into_any_element(),
        None => icon("terminal", 12., MUTE).into_any_element(),
    }
}

/// `t` with `marks` (bytes) lit.
pub fn lit(t: &str, marks: &[(usize, usize)]) -> gpui::StyledText {
    let style = gpui::HighlightStyle {
        color: Some(hsla(INK)),
        background_color: Some(ca(SAGE, 0.28).into()),
        font_weight: Some(FontWeight::MEDIUM),
        ..Default::default()
    };
    let ok = |r: &&(usize, usize)| r.0 < r.1 && t.get(r.0..r.1).is_some();
    let all = marks.iter().filter(ok).map(|r| (r.0..r.1, style));
    gpui::StyledText::new(t.to_string()).with_highlights(all)
}

/// The chat behind a key, with its project.
pub fn chat_of<'a>(v: &'a MainView, key: &str) -> Option<(&'a ProjectView, &'a Session)> {
    let id = session_id(key)?;
    let f = v.model.fleet.as_ref()?;
    f.projects
        .iter()
        .find_map(|p| Some((p, p.sessions.iter().find(|s| s.id == id)?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed() -> Vec<FeedItem> {
        let tool = FeedItem::Tool {
            state: crate::model::ToolState::Ok,
            name: "Run".into(),
            target: "ls".into(),
            meta: "".into(),
        };
        vec![
            FeedItem::User("one".into()),
            FeedItem::Prose("a".into()),
            FeedItem::User("two".into()),
            tool,
            FeedItem::Prose("b".into()),
            FeedItem::Prose("c".into()),
            FeedItem::System("done".into()),
        ]
    }

    #[test]
    fn an_answer_is_what_was_said_since_the_question() {
        assert_eq!(answer(&feed(), 6), "b\n\nc");
        assert_eq!(answer(&feed(), 1), "a");
        assert_eq!(answer(&feed(), 99), "b\n\nc");
        assert_eq!(answer(&[], 0), "");
    }

    #[test]
    fn a_jump_lands_on_the_text() {
        let seqs = [1, 2, 5, 6, 6, 8, 9];
        assert_eq!(target(&seqs, &feed(), 6), Some(4));
        assert_eq!(target(&seqs, &feed(), 1), Some(0));
        assert_eq!(target(&seqs, &feed(), 7), Some(5));
        // Not read yet.
        assert_eq!(target(&seqs, &feed(), 10), None);
    }
}
