//! A chat in its own copy of the project: the button in the message box that
//! says where it works, the offer when somebody else works in the folder, and
//! the sheets behind them.
//!
//! What happens to the files is the daemon's (`copy.*`). Every way out of a
//! copy says what it does before, and has an undo or a branch after.

use std::rc::Rc;

use gpui::{
    Anchor, AnyElement, ClickEvent, Context, Div, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use mellifer_core::library::ProjectSettings;
use mellifer_core::session::ChatCopy;
use mellifer_core::{Id, Project, Session, SessionState};
use mellifer_protocol::ChatMessage;
use mellifer_protocol::copies::{
    self as p, Brought, CopyView, Deleted, Kept, Left, NewCopy, Wanted,
};
use mellifer_protocol::review::method as review;
use mellifer_ui::{BtnKind, button_sm, c, color::*, icon, mono_text, px, rd, text, ts};
use serde_json::json;

use crate::composer::Target;
use crate::context::{self, Item, item};
use crate::forms::{Form, cancel, err_line, go_button, h3, mrow, para, rlab};
use crate::inspect::{catcher, floating};
use crate::library_sheets::switch;
use crate::model::FilesSrc;
use crate::projects::session_key;
use crate::toast;
use crate::view::{MainView, clipped, tip};

const MENU: &str = "chat-place";
const BUSY: &str = "copy";
/// Files that a conflict lists by name.
const NAMED: usize = 8;

/// The files of project `p`, or those of the copy that chat `s` works in.
pub fn files_of(p: &Project, s: Option<&Session>) -> FilesSrc {
    let copy = s.and_then(|s| Some((s.id, s.copy.as_ref().filter(|c| c.is_ready())?)));
    let path = copy.map_or(&p.path, |(_, c)| &c.path);
    match &p.box_name {
        Some(name) => FilesSrc::Box {
            project: copy.map_or(p.id, |(id, _)| mellifer_protocol::files::of_chat(id)),
            name: name.clone(),
            dir: path.clone(),
        },
        None => FilesSrc::Dir {
            repo: path.into(),
            dir: path.into(),
        },
    }
}

impl MainView {
    /// The chat or terminal in front, if it is in a copy of `project`: a new
    /// terminal belongs there too, or people try the wrong code.
    pub(crate) fn copy_in_front(&self, project: Id) -> Option<(Id, &ChatCopy)> {
        let (p, s) = self.model.cur_project()?;
        let s = s.filter(|_| p.project.id == project)?;
        Some((s.id, s.copy.as_ref().filter(|c| c.is_ready())?))
    }
}

/// A copy can't go while a terminal is open in it. One that was closed just
/// now ends at once then.
fn terminal_open(v: &mut MainView, copy: &str, cx: &mut Context<MainView>) -> bool {
    let all = v.model.fleet.iter().flat_map(|f| &f.projects);
    let mine = |s: &&Session| !s.kind.is_chat() && s.copy.as_ref().is_some_and(|c| c.id == copy);
    let open: Option<String> = all
        .flat_map(|p| &p.sessions)
        .filter(mine)
        .find(|s| !v.toasts.removals.hides(&session_key(s.id, s.kind)))
        .map(|s| s.title.clone());
    match open {
        Some(t) => toast::error(v, format!("Close “{t}” first. It is open in this copy.")),
        None => {
            v.end_removals(cx);
            return false;
        }
    }
    cx.notify();
    true
}

/// What the message box knows of it.
#[derive(Default)]
pub struct State {
    /// The next new chat gets one.
    pub next: Option<NewCopy>,
    /// Chats, by key, in which the user doesn't want the offer.
    declined: Vec<String>,
}

pub enum Sheet {
    /// Once per project: which files come along that git ignores.
    Files {
        project: Id,
        all: Vec<(String, bool)>,
        copy: NewCopy,
        message: ChatMessage,
    },
    Delete(CopyView),
    Conflict {
        files: Vec<String>,
        branch: String,
    },
    /// All copies of a project.
    List {
        project: Id,
        all: Option<Vec<CopyView>>,
    },
}

pub struct Open {
    what: Sheet,
    err: Option<String>,
}

fn open(v: &mut MainView, what: Sheet, cx: &mut Context<MainView>) {
    v.open_form(Form::Copy(Box::new(Open { what, err: None })), cx);
}

fn sheet(v: &mut MainView) -> Option<&mut Sheet> {
    match &mut v.form {
        Some(Form::Copy(o)) => Some(&mut o.what),
        _ => None,
    }
}

/// "340 MB"
pub(crate) fn size(bytes: u64) -> String {
    let b = bytes as f64;
    match bytes {
        0..1_000_000 => format!("{} KB", (b / 1e3).ceil()),
        1_000_000..1_000_000_000 => format!("{:.0} MB", b / 1e6),
        _ => format!("{:.1} GB", b / 1e9),
    }
}

fn files(n: u32) -> String {
    match n {
        1 => "1 file".into(),
        n => format!("{n} files"),
    }
}

/// What would be lost, as in "3 files and 2 commits". `None`: nothing.
fn work(c: &CopyView) -> Option<String> {
    let commits = match c.commits {
        1 => "1 commit".to_string(),
        n => format!("{n} commits"),
    };
    match (c.changed, c.commits) {
        (0, _) => None,
        (n, 0) => Some(files(n)),
        (n, _) => Some(format!("{} and {commits}", files(n))),
    }
}

/// ".env and 2 more"
fn some(all: &[String]) -> String {
    match all {
        [] => String::new(),
        [one] => one.clone(),
        [one, more @ ..] => format!("{one} and {} more", more.len()),
    }
}

// ------------------------------------------------------------- the message box

impl MainView {
    /// The chat on screen, if there is one yet.
    fn chat_here(&self) -> Option<&Session> {
        self.model.cur_project()?.1.filter(|s| s.kind.is_chat())
    }

    /// Where the chat works, as a button with what can be done about it.
    pub(crate) fn composer_place(
        &self,
        t: &Target,
        mbtn: impl Fn(Div) -> Div,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let copy = match t.chat {
            Some(_) => self.chat_here()?.copy.clone(),
            None if self.comp.both => return None,
            None => self.comp.copies.next.map(|n| ChatCopy {
                changes: n.changes,
                ..ChatCopy::default()
            }),
        };
        // A chat that began in the folder says nothing about it.
        if t.chat.is_some() && copy.is_none() {
            return None;
        }
        let on = copy.is_some();
        let open = self.pages.menu.as_deref() == Some(MENU);
        let ink = if on { SAGE } else { INK2 };
        let hint = match &copy {
            Some(c) if c.is_ready() => format!("Works on the branch {}", c.branch),
            Some(_) => "Made with the first message, on a branch of its own".into(),
            None => "Where this chat works".into(),
        };
        let b = mbtn(div().px(px(10.)))
            .child(icon(if on { "branch" } else { "folder" }, 13., ink))
            .child(clipped(text(
                if on { "Its own copy" } else { "This folder" },
                13.,
                ink,
            )))
            .child(icon("chevron-up", 10., ink))
            .when(on, |d| d.bg(c(SAGEB)))
            .when(open && !on, |d| d.bg(mellifer_ui::selected()))
            .id("place-button")
            .relative()
            .cursor_pointer()
            .when(!open, |d| d.tooltip(tip(hint)))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                let items = place_items(this);
                context::toggle(this, MENU.into(), items, cx);
                ask_port(this, cx);
            }));
        if !open {
            return Some(b.into_any_element());
        }
        let menu = floating(self, Anchor::BottomLeft, 300., cx);
        Some(
            b.child(catcher(cx))
                .child(div().absolute().top(px(-6.)).left(px(0.)).child(menu))
                .into_any_element(),
        )
    }

    /// Somebody else is at work in the folder: offer a copy, in one line.
    pub(crate) fn composer_offer(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.chat_target()?;
        let key = self.model.selected.clone()?;
        if t.working || self.comp.both || self.comp.copies.declined.contains(&key) {
            return None;
        }
        match t.chat {
            None if self.comp.copies.next.is_some() => return None,
            Some(_) if self.chat_here()?.copy.is_some() => return None,
            _ => {}
        }
        let (project, _) = self.model.cur_project()?;
        let other = project.sessions.iter().find(|s| {
            s.kind.is_chat()
                && Some(s.id) != t.chat
                && s.state == SessionState::Working
                && s.copy.is_none()
        })?;
        let act = |id: &'static str, label: &'static str, ink: u32| {
            text(label, 12.5, ink)
                .id(id)
                .flex_none()
                .px(px(7.))
                .py(px(2.))
                .rounded(rd(6.))
                .cursor_pointer()
                .hover(|s| s.bg(mellifer_ui::hover()))
        };
        let chat = t.chat;
        Some(
            div()
                .w_full()
                .max_w(crate::looks::chat_width())
                .h(px(34.))
                .mx_auto()
                .mb(px(8.))
                .pl(px(14.))
                .pr(px(8.))
                .rounded(rd(10.))
                .border_1()
                .border_color(c(LINE))
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    clipped(text(
                        format!("“{}” is working in this folder", other.title),
                        13.5,
                        INK2,
                    ))
                    .flex_1(),
                )
                .child(
                    act("offer-copy", "Work in a copy", INK)
                        .tooltip(tip("On a branch of its own, so they don't mix"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            choose(this, chat, Some(NewCopy { changes: true }), cx);
                        })),
                )
                .child(act("offer-no", "Stay here", MUTE).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.comp.copies.declined.push(key.clone());
                        cx.notify();
                    },
                ))),
        )
    }

    /// Before a new chat in its own copy starts: ask once which files come
    /// along that git ignores. True: the sheet or an error has it now.
    pub(crate) fn ask_copy_files(
        &mut self,
        project: Id,
        copy: NewCopy,
        m: ChatMessage,
        cx: &mut Context<Self>,
    ) {
        let message = m.clone();
        self.act_then(
            p::WANTED,
            json!({"project_id": project}),
            BUSY,
            Some(m),
            move |this, a, window, cx| {
                let w: Wanted = serde_json::from_value(a.clone()).unwrap_or_default();
                if let Some(why) = w.refused {
                    // The message goes back, and the user can take the folder.
                    toast::error(this, why);
                    this.comp.copies.next = None;
                    this.restore(message, window, cx);
                } else if w.asked || w.files.is_empty() {
                    this.create_chat(project, message, Some(copy), cx);
                } else {
                    let all = w.files.into_iter().map(|f| (f, true)).collect();
                    let s = Sheet::Files {
                        project,
                        all,
                        copy,
                        message,
                    };
                    open(this, s, cx);
                }
            },
            cx,
        );
    }
}

/// Where the chat on screen, or the next one, works.
fn choose(v: &mut MainView, chat: Option<Id>, copy: Option<NewCopy>, cx: &mut Context<MainView>) {
    match chat {
        None => {
            v.comp.copies.next = copy;
            cx.notify();
        }
        Some(id) => v.act_then(
            p::CHOOSE,
            json!(p::ChooseParams { id, copy }),
            BUSY,
            None,
            |_, _, _, _| {},
            cx,
        ),
    }
}

fn place_items(v: &MainView) -> Vec<Item> {
    let s = v.chat_here();
    if let Some((id, c)) = s.and_then(|s| Some((s.id, s.copy.clone()?)))
        && c.is_ready()
    {
        return ready_items(v, id, c);
    }
    let chat = s.map(|s| s.id);
    let now = match s {
        Some(s) => s.copy.as_ref().map(|c| c.changes),
        None => v.comp.copies.next.map(|n| n.changes),
    };
    let one = |label: &'static str, glyph, how: Option<bool>| {
        let copy = how.map(|changes| NewCopy { changes });
        item(label, move |v, _, cx| choose(v, chat, copy, cx))
            .icon(glyph)
            .picked(now == how)
    };
    vec![
        one("This folder", "folder", None),
        one("Its own copy, as the folder is now", "branch", Some(true)),
        one("Its own copy, as last committed", "branch", Some(false)),
    ]
}

fn ready_items(v: &MainView, id: Id, copy: ChatCopy) -> Vec<Item> {
    let project = v.model.cur_project().map(|(p, _)| &p.project);
    let on = project.and_then(|p| p.box_name.clone());
    let project = project.map(|p| p.id);
    let mut out = vec![
        item("Bring its work into the folder", move |v, _, cx| {
            bring(v, id, cx)
        })
        .icon("import"),
    ];
    let which = p::CopyParams {
        copy: copy.id,
        box_name: on.clone(),
        anyway: false,
    };
    let w = which.clone();
    out.push(
        item("Keep it as a branch", move |v, _, cx| {
            keep(v, w.clone(), cx)
        })
        .icon("branch"),
    );
    if on.is_none() {
        out.push(context::reveal(copy.path.clone().into()).sep());
    }
    out.push(context::copy("Copy its path", copy.path));
    out.extend(
        v.chat_here()
            .and_then(|s| s.port)
            .map(|p| port_item(p, None)),
    );
    if let Some(project) = project {
        out.push(
            item("All copies of this project", move |v, _, cx| {
                list(v, project, cx)
            })
            .icon("layers"),
        );
    }
    let mut last = item("Delete the copy…", move |v, _, cx| {
        look(v, id, which.clone(), cx)
    })
    .icon("trash")
    .sep();
    last.danger = true;
    out.push(last);
    out
}

/// The copy's own port. `Some(None)`: nothing listens there.
fn port_item(port: u16, look: Option<p::Port>) -> Item {
    let look = look.unwrap_or_default();
    let label = match &look {
        l if l.other => format!("Something else uses its port {port}"),
        p::Port { url: Some(u), .. } => format!("Open {}", u.trim_start_matches("http://")),
        // Not looked at yet.
        l if l.port.is_none() => format!("Its own port is {port}"),
        _ => format!("Nothing runs on its port {port} yet"),
    };
    item(label, move |v, _, cx| match &look.url {
        Some(u) => cx.open_url(u),
        None if look.other => toast::push(
            v,
            format!("Something else uses port {port}. The next message brings a new one"),
        ),
        None => toast::push(v, format!("Nothing runs on port {port} yet")),
    })
    .icon("globe")
    .note("Programs started here get it as PORT. One with a fixed port ignores it.")
}

/// The open menu says whether something listens on the port.
fn ask_port(v: &mut MainView, cx: &mut Context<MainView>) {
    let open = v.pages.menu.as_deref() == Some(MENU);
    let s = v.chat_here().filter(|s| open && s.port.is_some());
    let Some(id) = s.map(|s| s.id) else { return };
    v.act_then(
        p::PORT,
        json!({"id": id}),
        "copy-port",
        None,
        move |v, a, _, cx| {
            let a: p::Port = serde_json::from_value(a.clone()).unwrap_or_default();
            let here = v.chat_here().is_some_and(|s| s.id == id);
            let open = v.pages.menu.as_deref() == Some(MENU) && here;
            if let (true, Some(port), Some(m)) = (open, a.port, &mut v.pages.context)
                && let Some(i) = m.items.iter_mut().find(|i| !i.note.is_empty())
            {
                *i = port_item(port, Some(a));
                cx.notify();
            }
        },
        cx,
    );
}

// ------------------------------------------------------------------- what it does

fn bring(v: &mut MainView, id: Id, cx: &mut Context<MainView>) {
    if v.busy(BUSY) {
        return;
    }
    toast::push(v, "Bringing the work into the folder");
    v.act_then(
        p::BRING,
        json!({"id": id}),
        BUSY,
        None,
        move |v, a, _, cx| {
            let Ok(b) = serde_json::from_value::<Brought>(a.clone()) else {
                return;
            };
            match b {
                Brought::Done {
                    files: n,
                    undo,
                    links,
                } => {
                    let mut said = match n {
                        0 => "The work is in the folder now".into(),
                        n => format!("{} changed in the folder", files(n)),
                    };
                    if !links.is_empty() {
                        said = format!("{said}. {}", links_stay(&links));
                    }
                    let act = Rc::new(move |v: &mut MainView| {
                        let said = |_: &_| Some("The folder is as it was".into());
                        let p = json!({"id": undo});
                        v.start_act(review::REDO, p, BUSY, Box::new(said), None);
                    });
                    not_brought(v, id, said, Some(act), cx);
                }
                Brought::Nothing => {
                    not_brought(v, id, "The folder has all of it already".into(), None, cx);
                }
                Brought::Links { links } => {
                    not_brought(v, id, links_stay(&links), None, cx);
                }
                Brought::Changed => {
                    toast::error(v, "A file was saved in this moment. Try again.");
                }
                Brought::Busy { copy } => toast::error(
                    v,
                    match copy {
                        true => "The chat is still at work. Wait until it is done.",
                        false => "Another chat is working in the folder. Wait until it is done.",
                    },
                ),
                Brought::Conflict { files, branch } => {
                    open(v, Sheet::Conflict { files, branch }, cx);
                }
            }
            cx.notify();
        },
        cx,
    );
}

fn links_stay(links: &[String]) -> String {
    format!(
        "Links can't be made here and stay in the copy: {}",
        some(links)
    )
}

/// Says what came of bringing, and in the same message what stayed behind
/// because git ignores it: a second message would take the place of Undo.
fn not_brought(
    v: &mut MainView,
    id: Id,
    what: String,
    undo: Option<toast::Action>,
    cx: &mut Context<MainView>,
) {
    let say = move |v: &mut MainView, t: String| match undo.clone() {
        Some(u) => toast::push_undo(v, t, u),
        None => toast::push(v, t),
    };
    say(v, what.clone());
    let said =
        move |v: &mut MainView, a: &serde_json::Value, _: &mut Window, cx: &mut Context<_>| {
            let c: CopyView = serde_json::from_value(a.clone()).unwrap_or_default();
            if !c.ignored.is_empty() {
                say(
                    v,
                    format!("{what}. Not {}: git ignores it", some(&c.ignored)),
                );
            }
            cx.notify();
        };
    v.act_then(p::LOOK, json!({"id": id}), "copies", None, said, cx);
}

fn keep(v: &mut MainView, which: p::CopyParams, cx: &mut Context<MainView>) {
    if v.busy(BUSY) || terminal_open(v, &which.copy, cx) {
        return;
    }
    v.act_then(
        p::KEEP,
        json!(which),
        BUSY,
        None,
        |v, a, _, cx| {
            let k: Kept = serde_json::from_value(a.clone()).unwrap_or_default();
            let more = match k.ignored.is_empty() {
                true => String::new(),
                false => format!(
                    ". Not {}: git ignores it. The list of copies has it for 30 days",
                    some(&k.ignored)
                ),
            };
            toast::push(v, format!("The work is on the branch {}{more}", k.branch));
            again(v, cx);
        },
        cx,
    );
}

/// See what is in it, then ask.
fn look(v: &mut MainView, id: Id, which: p::CopyParams, cx: &mut Context<MainView>) {
    if terminal_open(v, &which.copy, cx) {
        return;
    }
    v.act_then(
        p::LOOK,
        json!({"id": id}),
        BUSY,
        None,
        move |v, a, _, cx| {
            let mut c: CopyView = serde_json::from_value(a.clone()).unwrap_or_default();
            (c.id, c.box_name) = (which.copy, which.box_name);
            open(v, Sheet::Delete(c), cx);
        },
        cx,
    );
}

fn delete(v: &mut MainView, c: &CopyView, cx: &mut Context<MainView>) {
    let which = p::CopyParams {
        copy: c.id.clone(),
        box_name: c.box_name.clone(),
        anyway: !c.inside.is_empty() || c.trouble.is_some(),
    };
    let params = json!(which);
    v.act_then(
        p::DELETE,
        params,
        BUSY,
        None,
        move |v, a, window, cx| {
            v.close_overlay(window, cx);
            let d: Deleted = serde_json::from_value(a.clone()).unwrap_or_default();
            if d.can_return {
                toast::push_undo(
                    v,
                    "The copy is deleted",
                    Rc::new(move |v: &mut MainView| {
                        let said = |_: &_| Some("The copy is back".into());
                        v.start_act(p::RESTORE, json!(which), BUSY, Box::new(said), None);
                    }),
                );
            } else {
                toast::push(v, "The copy is deleted");
            }
            cx.notify();
        },
        cx,
    );
}

/// Its files stay where they are, and Mellifer forgets it.
fn leave(v: &mut MainView, cx: &mut Context<MainView>) {
    let Some(Sheet::Delete(c)) = sheet(v) else {
        return;
    };
    let which = p::CopyParams {
        copy: c.id.clone(),
        box_name: c.box_name.clone(),
        anyway: false,
    };
    v.act_then(
        p::LEAVE,
        json!(which),
        BUSY,
        None,
        |v, a, window, cx| {
            v.close_overlay(window, cx);
            let l: Left = serde_json::from_value(a.clone()).unwrap_or_default();
            toast::push(v, format!("Its files stay in {}", l.path));
            cx.notify();
        },
        cx,
    );
}

/// The copies of a project, also those that nobody works in.
pub fn list(v: &mut MainView, project: Id, cx: &mut Context<MainView>) {
    open(v, Sheet::List { project, all: None }, cx);
    fetch(v, project, cx);
}

fn fetch(v: &mut MainView, project: Id, cx: &mut Context<MainView>) {
    v.act_then(
        p::LIST,
        json!({"id": project}),
        "copies",
        None,
        move |v, a, _, cx| {
            let new = serde_json::from_value(a.clone()).unwrap_or_default();
            if let Some(Sheet::List { project: on, all }) = sheet(v)
                && *on == project
            {
                *all = Some(new);
            }
            cx.notify();
        },
        cx,
    );
}

/// The list on screen, if it is, is old.
fn again(v: &mut MainView, cx: &mut Context<MainView>) {
    if let Some(Sheet::List { project, .. }) = sheet(v) {
        let project = *project;
        fetch(v, project, cx);
    }
}

// ----------------------------------------------------------------- the sheets

pub fn submit(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    if v.busy(BUSY) {
        return;
    }
    let Some(Form::Copy(o)) = &v.form else { return };
    match &o.what {
        Sheet::Files {
            project,
            all,
            copy,
            message,
        } => {
            let (project, copy, message) = (*project, *copy, message.clone());
            let mut set: ProjectSettings = v.project_settings(project).cloned().unwrap_or_default();
            let picked = all.iter().filter(|f| f.1).map(|f| f.0.clone());
            set.copy_files = Some(picked.collect());
            v.act_then(
                mellifer_protocol::library::method::PROJECT_SETTINGS,
                json!({"id": project, "settings": set}),
                BUSY,
                None,
                move |v, _, window, cx| {
                    v.form = None;
                    v.close_overlay(window, cx);
                    v.create_chat(project, message, Some(copy), cx);
                },
                cx,
            );
        }
        Sheet::Delete(c) => {
            let c = c.clone();
            delete(v, &c, cx);
        }
        Sheet::Conflict { .. } | Sheet::List { .. } => v.close_overlay(window, cx),
    }
}

/// The sheet goes away without a yes: the message goes back into the box.
pub fn closed(v: &mut MainView, o: Open, window: &mut Window, cx: &mut Context<MainView>) {
    if let Sheet::Files { message, .. } = o.what {
        v.restore(message, window, cx);
    }
}

pub fn width(o: &Open) -> f32 {
    match o.what {
        Sheet::List { .. } => 640.,
        _ => 500.,
    }
}

fn row() -> Div {
    div()
        .min_h(px(40.))
        .py(px(8.))
        .flex()
        .items_center()
        .gap(px(12.))
        .border_b_1()
        .border_color(c(LINE))
}

fn name_rows(all: &[String]) -> Div {
    let mut d = div().mt(px(10.));
    for f in all.iter().take(NAMED) {
        d = d.child(clipped(mono_text(f.clone(), 12.5, INK2)).py(px(3.)));
    }
    let more = all.len().saturating_sub(NAMED);
    d.when(more > 0, |d| {
        d.child(text(format!("and {more} more"), 12.5, DIM).py(px(3.)))
    })
}

/// Which files come along, each with a switch.
pub(crate) fn file_rows(
    all: &[(String, bool)],
    cx: &mut Context<MainView>,
    turn: fn(&mut MainView, usize),
) -> Div {
    let mut d = div().mt(px(8.));
    for (ix, (f, on)) in all.iter().enumerate() {
        d = d.child(
            row()
                .child(clipped(mono_text(f.clone(), 13., INK)).flex_1())
                .child(switch(("copy-file", ix), *on, cx, move |v, cx| {
                    turn(v, ix);
                    cx.notify();
                })),
        );
    }
    d
}

pub fn render(v: &MainView, o: &Open, cx: &mut Context<MainView>) -> Div {
    let busy = v.busy(BUSY);
    let (body, go) = match &o.what {
        Sheet::Files { all, .. } => {
            let d = div()
                .child(h3("Files the copy needs"))
                .child(para(
                    "Git ignores these, so a copy would be without them. They are only copied \
                     next to the project and go nowhere else.",
                ))
                .child(file_rows(all, cx, |v, ix| {
                    if let Some(Sheet::Files { all, .. }) = sheet(v)
                        && let Some(f) = all.get_mut(ix)
                    {
                        f.1 = !f.1;
                    }
                }))
                .child(hint(
                    "Asked once. Change it later in the project's settings.",
                ));
            (d, Some("Start the chat"))
        }
        Sheet::Delete(copy) => (delete_sheet(copy), Some("Delete the copy")),
        Sheet::Conflict { files, branch } => {
            let d = div()
                .child(h3("Both changed the same lines"))
                .child(para(
                    "The folder stays as it is. All of this chat's work is saved on a branch, \
                     where you or an agent can merge it:",
                ))
                .child(mono_text(branch.clone(), 13., SAGE).mt(px(10.)))
                .child(rlab("Changed in both places"))
                .child(name_rows(files));
            (d, None)
        }
        Sheet::List { all, .. } => (list_sheet(v, all.as_deref(), cx), None),
    };
    let row = mrow();
    let lost = matches!(&o.what, Sheet::Delete(c) if c.trouble.is_some());
    let row = match go {
        Some(go) => row
            .child(cancel(cx))
            .when(lost, |r| {
                r.child(
                    button_sm(BtnKind::Ghost)
                        .id("copy-leave")
                        .cursor_pointer()
                        .child("Keep its files")
                        .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
                            if !v.busy(BUSY) {
                                leave(v, cx);
                            }
                        })),
                )
            })
            .child(go_button("copy-go", go, busy, cx, submit)),
        None => row.child(go_button("copy-ok", "Done", false, cx, submit)),
    };
    body.children(err_line(&o.err)).child(row)
}

fn hint(t: &'static str) -> Div {
    text(t, 12.5, DIM).mt(px(10.)).line_height(ts(19.))
}

fn delete_sheet(c: &CopyView) -> Div {
    let mut d = div().child(h3("Delete this copy?"));
    d = d.child(para(match (work(c), &c.trouble) {
        (_, Some(_)) => "Its work can't be read, so it would be gone for good.".to_string(),
        (None, _) if !c.ignored.is_empty() => {
            "It has changes in files that git ignores. You can get them back for 30 days, in the \
             project's list of copies."
                .into()
        }
        (None, _) => "The folder has all of its work.".into(),
        (Some(w), _) => format!(
            "It has {w} that the folder doesn't have. You can get it all back for 30 days, in the \
             project's list of copies."
        ),
    }));
    if let Some(t) = &c.trouble {
        d = d.child(text(t.clone(), 13., RED).mt(px(10.)).line_height(ts(19.)));
    }
    if !c.ignored.is_empty() && c.trouble.is_none() {
        d = d
            .child(rlab("Changed, and ignored by git"))
            .child(name_rows(&c.ignored));
    }
    if !c.inside.is_empty() {
        d = d
            .child(rlab("Gone for good: repositories made in the copy"))
            .child(name_rows(&c.inside));
    }
    d.child(hint(
        "Installed packages and build output are not kept. The chat goes on in the project's \
         folder.",
    ))
}

fn list_sheet(v: &MainView, all: Option<&[CopyView]>, cx: &mut Context<MainView>) -> Div {
    let d = div().child(h3("Copies of this project")).child(para(
        "Each is a chat's own folder, on its own branch. One without a chat was left behind.",
    ));
    let Some(all) = all else {
        return d.child(text("Counting…", 13.5, MUTE).mt(px(14.)));
    };
    if all.is_empty() {
        return d.child(text("There are none.", 13.5, MUTE).mt(px(14.)));
    }
    let mut rows = div()
        .id("copies")
        .mt(px(10.))
        .max_h(px(420.))
        .overflow_y_scroll();
    for (ix, one) in all.iter().enumerate() {
        rows = rows.child(list_row(v, ix, one, cx));
    }
    d.child(rows)
}

fn list_row(v: &MainView, ix: usize, one: &CopyView, cx: &mut Context<MainView>) -> Div {
    let title = one.session_id.and_then(|id| {
        let f = v.model.fleet.as_ref()?;
        let mut all = f.projects.iter().flat_map(|p| &p.sessions);
        Some(all.find(|s| s.id == id)?.title.clone())
    });
    let (name, ink) = match (title, one.gone) {
        (_, Some(_)) => ("Deleted".to_string(), MUTE),
        (Some(t), _) => (t, INK),
        (None, _) => ("Left behind".into(), AMB),
    };
    let about = match (one.gone, work(one), &one.trouble) {
        (Some(_), ..) => "Can still come back".into(),
        (_, _, Some(t)) => format!("{} · {t}", size(one.bytes)),
        (_, None, _) if !one.ignored.is_empty() => format!(
            "{} · changed {}, which git ignores",
            size(one.bytes),
            some(&one.ignored)
        ),
        (_, None, _) => format!("{} · nothing the folder lacks", size(one.bytes)),
        (_, Some(w), _) => format!("{} · {w} to bring back", size(one.bytes)),
    };
    let which = p::CopyParams {
        copy: one.id.clone(),
        box_name: one.box_name.clone(),
        anyway: false,
    };
    let act = |id: &'static str, label: &'static str| {
        button_sm(BtnKind::Ghost)
            .id((id, ix))
            .flex_none()
            .cursor_pointer()
            .text_color(c(INK2))
            .child(label)
    };
    let r = row().child(
        div()
            .flex_1()
            .min_w_0()
            .child(clipped(text(name, 14., ink)))
            .child(clipped(mono_text(one.branch.clone(), 12., MUTE)).mt(px(3.)))
            .child(clipped(text(about, 12.5, DIM)).mt(px(3.))),
    );
    if one.gone.is_some() {
        return r.child(act("copy-back", "Bring back").on_click(cx.listener(
            move |v, _: &ClickEvent, _, cx| {
                let p = json!(which);
                v.act_then(p::RESTORE, p, BUSY, None, |v, _, _, cx| again(v, cx), cx);
            },
        )));
    }
    let gone = one.clone();
    r.child(act("copy-keep", "Keep as a branch").on_click(cx.listener(
        move |v, _: &ClickEvent, _, cx| {
            keep(v, which.clone(), cx);
        },
    )))
    .child(
        act("copy-del", "Delete").on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
            if !terminal_open(v, &gone.id, cx) {
                open(v, Sheet::Delete(gone.clone()), cx);
            }
        })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_would_be_lost_in_words() {
        let mut c = CopyView {
            commits: 2,
            ..CopyView::default()
        };
        // Commits that change nothing the folder lacks.
        assert_eq!(work(&c), None);
        c.changed = 1;
        assert_eq!(work(&c).unwrap(), "1 file and 2 commits");
        (c.changed, c.commits) = (3, 0);
        assert_eq!(work(&c).unwrap(), "3 files");
    }

    #[test]
    fn sizes_are_short() {
        assert_eq!(size(900), "1 KB");
        assert_eq!(size(48_200_000), "48 MB");
        assert_eq!(size(2_340_000_000), "2.3 GB");
    }
}
