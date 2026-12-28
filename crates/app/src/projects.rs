//! Boxes › projects › chats and terminals: opening a folder, starting a chat
//! with claude or codex in it, terminals, and the sidebar's menus for them.
//! None of it needs a crew.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{Context, PathPromptOptions, SharedString, Window, prelude::*};
use mellifer_core::{Id, Session, SessionKind, SessionState};
use mellifer_protocol::copies::NewCopy;
use mellifer_protocol::{ChatMessage, method};
use serde_json::json;

use crate::pages::Page;
use crate::toast::{Gone, Removal};
use crate::view::MainView;

/// What the one-line sheet asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    /// A folder on this box, to open as a project.
    Folder {
        box_name: String,
    },
    Rename {
        id: Id,
    },
}

pub fn agent_label(k: SessionKind) -> &'static str {
    k.agent().map_or("Terminal", crate::agents::label)
}

pub fn project_key(id: Id) -> String {
    format!("project:{id}")
}

/// Terminals have their own prefix: they open on the Terminal tab.
pub fn session_key(id: Id, kind: SessionKind) -> String {
    if kind.is_chat() {
        format!("chat:{id}")
    } else {
        format!("term:{id}")
    }
}

/// The id in a `chat:` or `term:` key.
pub fn session_id(key: &str) -> Option<Id> {
    key.strip_prefix("chat:")
        .or_else(|| key.strip_prefix("term:"))?
        .parse()
        .ok()
}

impl MainView {
    /// Live, connected, and nothing has been opened yet.
    pub(crate) fn nothing_yet(&self) -> bool {
        self.no_crews()
            && self
                .model
                .fleet
                .as_ref()
                .is_some_and(|f| f.projects.is_empty())
    }

    /// Add a project: the system's folder dialog here, a typed path on a box.
    /// `then` is a message to start a chat with once it is open.
    pub(crate) fn open_folder(
        &mut self,
        box_name: Option<String>,
        then: Option<ChatMessage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.demo {
            crate::toast::push(self, "The demo has its own projects");
            cx.notify();
            return;
        }
        let box_name = box_name.or_else(|| crate::home::here().map(Into::into));
        if let Some(box_name) = box_name {
            crate::forms::ask(self, Ask::Folder { box_name }, "", window, cx);
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(e)) => {
                    let _ = this.update(cx, |v, cx| {
                        crate::toast::error(v, format!("Couldn't open the folder dialog: {e}"));
                        cx.notify();
                    });
                    None
                }
                _ => None,
            };
            let Some(path) = path else { return };
            let _ = this.update_in(cx, |v, _, cx| {
                v.add_project(path.to_string_lossy().into_owned(), None, then, cx);
            });
        })
        .detach();
    }

    pub(crate) fn add_project(
        &mut self,
        path: String,
        box_name: Option<String>,
        then: Option<ChatMessage>,
        cx: &mut Context<Self>,
    ) {
        self.act_then(
            method::PROJECT_ADD,
            json!({"path": path, "box": box_name}),
            "project",
            None,
            move |this, v, window, cx| {
                let Some(id) = v["id"].as_i64() else { return };
                this.go(Page::Session, cx);
                this.select(project_key(id), cx);
                match then {
                    Some(m) => {
                        // It was typed before there was a project to keep it.
                        this.settle_draft(window, cx);
                        this.clear_composer(window, cx);
                        this.start_chat(id, m, cx);
                    }
                    None => this.focus_input(window, cx),
                }
            },
            cx,
        );
    }

    /// The first message of a new chat with the agent picked in the message
    /// box.
    pub(crate) fn start_chat(&mut self, project: Id, m: ChatMessage, cx: &mut Context<Self>) {
        let both = std::mem::take(&mut self.comp.both);
        if both {
            self.ask_both(project, m, cx);
            return;
        }
        match self.comp.copies.next.take() {
            Some(copy) => self.ask_copy_files(project, copy, m, cx),
            None => self.create_chat(project, m, None, cx),
        }
    }

    pub(crate) fn create_chat(
        &mut self,
        project: Id,
        m: ChatMessage,
        copy: Option<NewCopy>,
        cx: &mut Context<Self>,
    ) {
        let kind = self.next_agent();
        self.act_then(
            method::SESSION_CREATE,
            json!({
                "project_id": project, "kind": kind, "text": m.text,
                "attachments": m.attachments, "options": self.fresh_options(kind),
                "copy": copy,
            }),
            "chat",
            Some(m),
            move |this, v, window, cx| {
                let Some(id) = v["id"].as_i64() else { return };
                this.select(session_key(id, kind), cx);
                // The user may be typing in another pane by now.
                if this.pane_focused() {
                    this.focus_input(window, cx);
                }
            },
            cx,
        );
    }

    pub(crate) fn send_chat(&mut self, id: Id, m: ChatMessage, now: bool, cx: &mut Context<Self>) {
        self.act_then(
            method::SESSION_SEND,
            json!({"id": id, "text": m.text, "attachments": m.attachments, "now": now}),
            "chat",
            Some(m),
            |_, _, _, _| {},
            cx,
        );
    }

    /// In the folder of the project, or in the copy that the chat in front
    /// works in.
    pub(crate) fn new_terminal(&mut self, project: Id, cx: &mut Context<Self>) {
        let beside = self.copy_in_front(project).map(|(id, _)| id);
        self.new_terminal_beside(project, beside, cx);
    }

    pub(crate) fn new_terminal_beside(
        &mut self,
        project: Id,
        beside: Option<Id>,
        cx: &mut Context<Self>,
    ) {
        self.act_then(
            method::SESSION_CREATE,
            json!({"project_id": project, "kind": SessionKind::Terminal, "beside": beside}),
            "terminal",
            None,
            |this, v, _, cx| {
                let Some(id) = v["id"].as_i64() else { return };
                this.go(Page::Session, cx);
                this.select(session_key(id, SessionKind::Terminal), cx);
            },
            cx,
        );
    }

    /// The project to start something in: the selected one, else the first.
    fn a_project(&self) -> Option<Id> {
        if let Some((p, _)) = self.model.cur_project() {
            return Some(p.project.id);
        }
        let all = &self.model.fleet.as_ref()?.projects;
        // Not one that was just removed and can still be undone.
        all.iter()
            .map(|p| p.project.id)
            .find(|id| !self.toasts.removals.hides(&project_key(*id)))
    }

    /// Show an empty chat in a project, ready to type in. It is listed once
    /// the first message is sent.
    pub(crate) fn blank_chat(&mut self, project: Id, window: &mut Window, cx: &mut Context<Self>) {
        self.comp.picked = None;
        self.go(Page::Session, cx);
        self.select(project_key(project), cx);
        self.focus_input(window, cx);
    }

    pub(crate) fn new_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.a_project() {
            Some(p) => self.blank_chat(p, window, cx),
            None => self.open_folder(None, None, window, cx),
        }
    }

    pub(crate) fn new_terminal_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.a_project() {
            Some(p) => self.new_terminal(p, cx),
            None => self.open_folder(None, None, window, cx),
        }
    }

    pub(crate) fn focus_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |s, cx| s.focus(window, cx));
    }

    /// `+` on a project in the sidebar.
    pub(crate) fn project_menu(&self, id: Id, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        crate::inspect::row_menu(
            self,
            format!("project-menu-{id}"),
            "plus",
            "New chat or terminal",
            cx,
            move |v| crate::context::project(v, Some(id), Some(project_key(id)), String::new()),
        )
    }

    /// Take a project and its chats off the list, with time to undo it.
    pub(crate) fn remove_project(&mut self, id: Id, cx: &mut Context<Self>) {
        let key = project_key(id);
        let hides = |k: &str| self.toasts.removals.hides(k);
        let fleet = self.model.fleet.as_ref();
        let Some(p) = fleet.and_then(|f| f.projects.iter().find(|p| p.project.id == id)) else {
            return;
        };
        if hides(&key) {
            return;
        }
        let name = p.project.name.clone();
        let sessions: Vec<Id> = p.sessions.iter().map(|s| s.id).collect();
        let left = p.sessions.iter().map(|s| (session_key(s.id, s.kind), s));
        let left: Vec<_> = left.filter(|(k, _)| !hides(k)).collect();
        if left.iter().any(|(_, s)| s.state == SessionState::Working) {
            crate::toast::error(self, "Stop its chats first");
            cx.notify();
            return;
        }
        let terms = left.iter().filter(|(_, s)| !s.kind.is_chat()).count();
        let text = removed_text(&name, left.len() - terms, terms);
        let mut keys = vec![key];
        keys.extend(left.into_iter().map(|(k, _)| k));
        self.hold_removal(text, keys, id, name, Gone::Project { sessions }, cx);
    }

    /// `…` on a chat or terminal in the sidebar.
    pub(crate) fn session_menu(
        &self,
        key: &str,
        name: SharedString,
        _project: Id,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let key = key.to_string();
        let id = session_id(&key).unwrap_or_default();
        crate::inspect::row_menu(
            self,
            format!("session-menu-{id}"),
            "more",
            "Rename or delete",
            cx,
            move |v| crate::context::session(v, &key, &name, false),
        )
    }

    /// Delete the chat or close the terminal `key` of `project`, with time to
    /// undo it. Until then its history and its shell are kept.
    pub(crate) fn remove_session(&mut self, key: String, project: Id, cx: &mut Context<Self>) {
        let hides = |k: &str| self.toasts.removals.hides(k);
        let fleet = self.model.fleet.as_ref();
        let list = fleet.and_then(|f| f.projects.iter().find(|p| p.project.id == project));
        let Some((s, list)) = list.and_then(|p| {
            let s = p.sessions.iter().find(|s| Some(s.id) == session_id(&key))?;
            Some((s.clone(), &p.sessions))
        }) else {
            return;
        };
        if hides(&key) {
            return;
        }
        // Its tab was the only one: go on with the chat next to it.
        let next = self.only_tabs_of(&key).then(|| {
            let shown = list.iter().map(|s| session_key(s.id, s.kind));
            let shown: Vec<String> = shown.filter(|k| !hides(k)).collect();
            neighbour(&shown, &key).unwrap_or_else(|| project_key(project))
        });
        if s.state == SessionState::Working {
            self.stop_removed(s.id, cx);
        }
        let did = if s.kind.is_chat() {
            "Deleted"
        } else {
            "Closed"
        };
        let what = Gone::Session { made: s.created_at };
        let text = format!("{did} \"{}\"", s.title);
        self.hold_removal(text, vec![key], s.id, s.title, what, cx);
        if let Some(next) = next {
            self.select(next, cx);
        }
    }

    fn stop_removed(&mut self, id: Id, cx: &mut Context<Self>) {
        self.act(
            method::SESSION_STOP,
            json!({"id": id}),
            "session",
            |_| None,
            cx,
        );
    }

    /// Hide `keys` and offer Undo. The daemon is told when that is over, or
    /// when the next thing is deleted.
    fn hold_removal(
        &mut self,
        text: String,
        keys: Vec<String>,
        id: Id,
        name: String,
        what: Gone,
        cx: &mut Context<Self>,
    ) {
        self.end_removals(cx);
        let seq = self.toasts.removals.add(keys.clone(), id, name, what);
        self.hide_tabs(seq, keys, cx);
        let undo = move |v: &mut MainView| {
            if v.toasts.removals.undo(seq) {
                v.bring_back_tabs(seq);
            }
        };
        crate::toast::push_undo(self, text, Rc::new(undo));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::toast::UNDO).await;
            let _ = this.update(cx, |v, cx| v.carry_out(seq, cx));
        })
        .detach();
        cx.notify();
    }

    /// What was removed can't be undone from here on.
    pub(crate) fn end_removals(&mut self, cx: &mut Context<Self>) {
        for seq in self.toasts.removals.undoable() {
            self.carry_out(seq, cx);
        }
    }

    /// Undo is over: really remove it.
    fn carry_out(&mut self, seq: u64, cx: &mut Context<Self>) {
        let Some(r) = self.toasts.removals.take_due(seq) else {
            return;
        };
        self.keep_hidden(seq);
        cx.spawn(async move |this, cx| {
            // The daemon refuses while an answer is being written, and a
            // stopped one needs a moment to end.
            for i in 0..50 {
                let wait = this.update(cx, |v, cx| {
                    let working = v.removed_works(&r);
                    if working && i == 0 {
                        v.stop_removed(r.id, cx);
                    }
                    working
                });
                match wait {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(_) => return,
                }
                cx.background_executor().timer(TICK * 2).await;
            }
            let tag = format!("remove:{seq}");
            let done = Rc::new(Cell::new(false));
            let sent = this.update(cx, |v, cx| v.send_removal(&r, &tag, done.clone(), cx));
            if !matches!(sent, Ok(true)) {
                return;
            }
            // Hidden until the list is without it, or it couldn't be removed.
            let mut left = 50;
            loop {
                cx.background_executor().timer(TICK).await;
                let wait = this.update(cx, |v, cx| {
                    if v.busy(&tag) {
                        return true;
                    }
                    left -= 1;
                    if done.get() && left > 0 && v.lists_removed(&r) {
                        return true;
                    }
                    v.toasts.removals.end(seq);
                    cx.notify();
                    false
                });
                if !matches!(wait, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Tell the daemon. `false` if the project is in use again.
    fn send_removal(
        &mut self,
        r: &Removal,
        tag: &str,
        done: Rc<Cell<bool>>,
        cx: &mut Context<Self>,
    ) -> bool {
        let method = match &r.what {
            Gone::Session { .. } => method::SESSION_REMOVE,
            Gone::Project { sessions } => {
                let fleet = self.model.fleet.as_ref();
                let p = fleet.and_then(|f| f.projects.iter().find(|p| p.project.id == r.id));
                let new = p.is_some_and(|p| p.sessions.iter().any(|s| !sessions.contains(&s.id)));
                // Its folder was opened again, or something started in it.
                if new || self.selected_in(&r.keys) {
                    self.toasts.removals.end(r.seq);
                    let text = format!("{} stays in the list: it is in use again", r.name);
                    crate::toast::push(self, text);
                    cx.notify();
                    return false;
                }
                method::PROJECT_REMOVE
            }
        };
        let keys = r.keys.clone();
        self.act_then(
            method,
            json!({"id": r.id}),
            tag,
            None,
            move |this, _, _, cx| {
                this.forget_tabs(&keys, cx);
                if this.selected_in(&keys) {
                    this.select(crate::model::HOST_KEY.into(), cx);
                }
                done.set(true);
            },
            cx,
        );
        true
    }

    fn selected_in(&self, keys: &[String]) -> bool {
        let on = self.model.selected.as_ref();
        on.is_some_and(|k| keys.contains(k))
    }

    fn removed_works(&self, r: &Removal) -> bool {
        self.model.fleet.as_ref().is_some_and(|f| {
            let mut all = f.projects.iter().flat_map(|p| &p.sessions);
            all.any(|s| is_removed(r, s) && s.state == SessionState::Working)
        })
    }

    fn lists_removed(&self, r: &Removal) -> bool {
        self.model.fleet.as_ref().is_some_and(|f| match r.what {
            Gone::Project { .. } => f.projects.iter().any(|p| p.project.id == r.id),
            Gone::Session { .. } => {
                let mut all = f.projects.iter().flat_map(|p| &p.sessions);
                all.any(|s| is_removed(r, s))
            }
        })
    }
}

/// How often a removal looks whether the daemon got further.
const TICK: Duration = Duration::from_millis(100);

fn is_removed(r: &Removal, s: &Session) -> bool {
    r.id == s.id && r.what == Gone::Session { made: s.created_at }
}

/// What to show instead of `gone`: the one after it, else the one before.
fn neighbour(keys: &[String], gone: &str) -> Option<String> {
    let i = keys.iter().position(|k| k == gone)?;
    let next = keys.get(i + 1);
    next.or_else(|| keys.get(i.checked_sub(1)?)).cloned()
}

fn removed_text(name: &str, chats: usize, terms: usize) -> String {
    let n = |n: usize, what: &str| match n {
        0 => None,
        1 => Some(format!("1 {what}")),
        _ => Some(format!("{n} {what}s")),
    };
    let with: Vec<String> = n(chats, "chat")
        .into_iter()
        .chain(n(terms, "terminal"))
        .collect();
    let with = if with.is_empty() {
        String::new()
    } else {
        format!(" and its {}", with.join(" and "))
    };
    format!("Removed {name}{with}. The folder is untouched.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleting_the_open_chat_shows_its_neighbour() {
        let keys = ["chat:1", "term:2", "chat:3"].map(String::from);
        assert_eq!(neighbour(&keys, "term:2").as_deref(), Some("chat:3"));
        assert_eq!(neighbour(&keys, "chat:3").as_deref(), Some("term:2"));
        assert_eq!(neighbour(&keys[..1], "chat:1"), None);
        assert_eq!(neighbour(&keys, "chat:9"), None);
    }

    #[test]
    fn a_removed_project_says_what_went_with_it() {
        assert_eq!(
            removed_text("shop", 3, 0),
            "Removed shop and its 3 chats. The folder is untouched."
        );
        assert_eq!(
            removed_text("shop", 1, 2),
            "Removed shop and its 1 chat and 2 terminals. The folder is untouched."
        );
        assert_eq!(
            removed_text("shop", 0, 0),
            "Removed shop. The folder is untouched."
        );
    }

    #[test]
    fn session_keys_round_trip() {
        for k in [
            SessionKind::Claude,
            SessionKind::Codex,
            SessionKind::Terminal,
        ] {
            assert_eq!(session_id(&session_key(7, k)), Some(7));
        }
        assert_eq!(session_id("run:7"), None);
        assert_eq!(session_id("chat:x"), None);
    }
}
