//! The first screen: the agents that are here, the projects the user already
//! works in, and something safe to try. It fills the pane while nothing is
//! open yet, and is a page of its own until the first message was sent.

use std::cell::{Cell, OnceCell};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder,
};
use mellifer_core::library::ProjectCommand;
use mellifer_core::{Agent, Id};
use mellifer_protocol::start::{AgentReady, FoundProject, Looked, method};
use mellifer_ui::{BtnKind, button, button_sm, c, color::*, dn, icon, mono_text, px, rd, text};
use serde_json::json;

use super::Page;
use super::settings::scard;
use crate::library_sheets::{moment, now};
use crate::model::Fleet;
use crate::view::{MainView, agent_mark, clipped, tip};

#[derive(Default)]
pub struct State {
    agents: Option<Vec<AgentReady>>,
    /// When the agents were asked last.
    asked: Cell<Option<Instant>>,
    found: Option<Looked>,
    picked: BTreeSet<String>,
    /// The agent whose install command is shown.
    install: Option<Agent>,
    /// Also those far down the list.
    all: bool,
    /// The user said that they are done with it.
    done: OnceCell<bool>,
}

/// Look again while something is missing: it is being installed.
const AGAIN: Duration = Duration::from_secs(12);
/// Projects shown at first.
const FEW: usize = 7;
/// What the sample's agent is asked. Its page has just that mistake in it.
const TASK: &str = "The amount everybody pays in index.html is too low. Find out why and fix it.";

const LOOK: &str = "start-look";
const BRING: &str = "start-bring";
const SAMPLE: &str = "start-sample";

/// Its being there says that the user is done with the first steps.
const DONE: &str = "getting-started-done";

fn done_file() -> std::path::PathBuf {
    mellifer_protocol::home_dir().join(DONE)
}

fn done(v: &MainView) -> bool {
    *v.pages.start.done.get_or_init(|| done_file().exists())
}

/// Something is left to do before the first message.
pub(crate) fn unfinished(v: &MainView) -> bool {
    let fresh = |f: &Fleet| f.history.fresh;
    !v.model.demo && !done(v) && v.model.fleet.as_deref().is_some_and(fresh)
}

/// The way back to it from the sidebar, while there is something in it.
pub(crate) fn sidebar_row(v: &MainView, cx: &mut Context<MainView>) -> Option<Div> {
    let working = |f: &Fleet| f.history.working;
    let working = v.model.fleet.as_deref().is_some_and(working);
    // With nothing open it is on screen already.
    if v.model.demo || v.nothing_yet() || !(unfinished(v) || working) {
        return None;
    }
    let label = match working {
        true => "Bringing in chats…",
        false => "Getting started",
    };
    let row = div()
        .id("sidebar-start")
        .h(dn(28.))
        .px(px(8.))
        .rounded(rd(6.))
        .flex()
        .items_center()
        .gap(px(8.))
        .cursor_pointer()
        .hover(|s| s.bg(mellifer_ui::hover()))
        .child(icon("clock", 13., MUTE))
        .child(text(label, 13., MUTE))
        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| match working {
            true => super::earlier::open(v, None, cx),
            false => v.go(Page::Start, cx),
        }));
    Some(div().pt(px(8.)).child(row))
}

/// Ask the agents whether they are ready, now and then while it is on screen.
fn ask(v: &MainView, cx: &mut Context<MainView>) {
    let st = &v.pages.start;
    let ready = |all: &Vec<AgentReady>| all.iter().all(AgentReady::is_ready);
    let recent = st.asked.get().is_some_and(|t| t.elapsed() < AGAIN);
    if recent || v.model.live.is_none() || st.agents.as_ref().is_some_and(ready) {
        return;
    }
    st.asked.set(Some(Instant::now()));
    cx.spawn(async move |this, cx| {
        let _ = this.update(cx, |v, cx| {
            v.act_then(
                method::AGENTS,
                json!({}),
                crate::composer::QUIET,
                None,
                |v, a, _, cx| {
                    v.pages.start.agents = serde_json::from_value(a.clone()).ok();
                    cx.notify();
                },
                cx,
            );
        });
        cx.background_executor()
            .timer(AGAIN + Duration::from_millis(200))
            .await;
        // Drawn again, it asks again if it is still on screen.
        let _ = this.update(cx, |_, cx| cx.notify());
    })
    .detach();
}

fn act(
    id: &'static str,
    kind: BtnKind,
    label: impl Into<SharedString>,
    cx: &mut Context<MainView>,
    f: impl Fn(&mut MainView, &mut Window, &mut Context<MainView>) + 'static,
) -> gpui::Stateful<Div> {
    button_sm(kind)
        .id(id)
        .flex_none()
        .cursor_pointer()
        .child(label.into())
        .on_click(cx.listener(move |v, _: &ClickEvent, window, cx| f(v, window, cx)))
}

/// A terminal needs a folder: that of an open project here, else the sample's.
fn with_place(
    v: &mut MainView,
    cx: &mut Context<MainView>,
    f: impl FnOnce(&mut MainView, Id, &mut Context<MainView>) + 'static,
) {
    let all = v.model.fleet.iter().flat_map(|f| &f.projects);
    let here = all
        .filter(|p| p.project.box_name.is_none())
        .map(|p| p.project.id)
        .next();
    if let Some(id) = here {
        return f(v, id, cx);
    }
    v.act_then(
        method::SAMPLE,
        json!({}),
        SAMPLE,
        None,
        move |v, p, _, cx| {
            if let Some(id) = p["id"].as_i64() {
                f(v, id, cx);
            }
        },
        cx,
    );
}

fn install(v: &mut MainView, a: &AgentReady, cx: &mut Context<MainView>) {
    let command = ProjectCommand {
        name: format!("Install {}", a.name),
        command: a.install.clone(),
        ..Default::default()
    };
    v.pages.start.install = None;
    v.pages.start.asked.set(None);
    with_place(v, cx, move |v, id, cx| v.start_command(id, command, cx));
}

fn sign_in(v: &mut MainView, agent: Agent, cx: &mut Context<MainView>) {
    v.pages.start.asked.set(None);
    with_place(v, cx, move |v, id, cx| v.open_agent(id, agent, true, cx));
}

fn look(v: &mut MainView, cx: &mut Context<MainView>) {
    v.act_then(
        method::LOOK,
        json!({}),
        LOOK,
        None,
        |v, a, _, cx| {
            v.pages.start.found = serde_json::from_value(a.clone()).ok();
            cx.notify();
        },
        cx,
    );
}

fn bring(v: &mut MainView, cx: &mut Context<MainView>) {
    let paths = std::mem::take(&mut v.pages.start.picked);
    let found = v.pages.start.found.iter().flat_map(|f| &f.projects);
    let mut picked = found.filter(|p| paths.contains(&p.path));
    let talked = picked.any(|p| p.claude + p.codex > 0);
    v.act_then(
        method::BRING,
        json!({"paths": paths}),
        BRING,
        None,
        move |v, a, window, cx| {
            v.pages.start.found = None;
            if let Some(id) = a[0]["id"].as_i64() {
                v.blank_chat(id, window, cx);
            }
            if talked {
                crate::toast::push(v, "Your chats are coming in. You can start already.");
            }
        },
        cx,
    );
}

pub(crate) fn sample(v: &mut MainView, cx: &mut Context<MainView>) {
    v.act_then(
        method::SAMPLE,
        json!({}),
        SAMPLE,
        None,
        |v, a, window, cx| {
            if let Some(id) = a["id"].as_i64() {
                v.blank_chat(id, window, cx);
                v.settle_draft(window, cx);
                v.put_in_box(TASK, window, cx);
            }
        },
        cx,
    );
}

// ------------------------------------------------------------------ drawing

fn heading(t: &'static str, why: Option<&'static str>) -> Div {
    div()
        .mt(px(26.))
        .mb(px(8.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(text(t, 14., INK).font_weight(FontWeight::SEMIBOLD))
        .children(why.map(|w| text(w, 13., MUTE)))
}

fn agent_row(v: &MainView, a: &AgentReady, cx: &mut Context<MainView>) -> Div {
    let id = a.id;
    let (word, tone) = match a {
        a if a.problem.is_some() => ("Can't be used", RED),
        a if a.path.is_none() => ("Not installed", MUTE),
        a => match a.signed_in {
            Some(true) => ("Ready", GOOD),
            Some(false) => ("Not signed in", AMB),
            None => ("Installed. It doesn't say if you are signed in", MUTE),
        },
    };
    let name = id.as_str();
    let button = if a.path.is_none() {
        let shown = v.pages.start.install == Some(id);
        (!shown).then(|| {
            button_sm(BtnKind::Default)
                .id(SharedString::from(format!("install-{name}")))
                .cursor_pointer()
                .child("Install")
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    v.pages.start.install = Some(id);
                    cx.notify();
                }))
        })
    } else {
        (a.signed_in != Some(true)).then(|| {
            button_sm(BtnKind::Default)
                .id(SharedString::from(format!("sign-in-{name}")))
                .cursor_pointer()
                .child("Sign in")
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| sign_in(v, id, cx)))
        })
    };
    let row = div()
        .min_h(dn(36.))
        .flex()
        .items_center()
        .gap(px(10.))
        .child(agent_mark(id))
        .child(
            text(a.name.clone(), 13.5, INK)
                .font_weight(FontWeight::MEDIUM)
                .flex_none(),
        )
        .children(
            a.version
                .clone()
                .map(|n| text(n, 12.5, DIM).flex_none().whitespace_nowrap()),
        )
        .child(div().flex_1())
        .when(word == "Ready", |d| d.child(icon("check-done", 12., GOOD)))
        .child(clipped(text(word, 13., tone)))
        .children(button.map(|b| b.flex_none()));
    let mut all = div().w_full().flex().flex_col().child(row);
    if let Some(e) = &a.problem {
        all = all.child(text(e.clone(), 13., MUTE).pb(px(8.)));
    }
    if v.pages.start.install == Some(id) && a.path.is_none() {
        let own = a.clone();
        all = all.child(
            div()
                .pb(px(10.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(text(
                    format!("This is the command {}'s maker gives for it:", a.name),
                    13.,
                    MUTE,
                ))
                .child(
                    div()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(rd(6.))
                        .bg(c(HI))
                        .child(mono_text(a.install.clone(), 12.5, INK2)),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(act(
                            "install-run",
                            BtnKind::Primary,
                            "Run it in a terminal",
                            cx,
                            move |v, _, cx| install(v, &own, cx),
                        ))
                        .child(act(
                            "install-not",
                            BtnKind::Ghost,
                            "Not now",
                            cx,
                            |v, _, cx| {
                                v.pages.start.install = None;
                                cx.notify();
                            },
                        )),
                ),
        );
    }
    all
}

fn agents(v: &MainView, cx: &mut Context<MainView>) -> Div {
    ask(v, cx);
    match &v.pages.start.agents {
        None => scard(vec![
            div().min_h(dn(36.)).flex().items_center().child(text(
                "Looking for Claude and Codex…",
                13.,
                MUTE,
            )),
        ]),
        Some(all) => scard(all.iter().map(|a| agent_row(v, a, cx)).collect()),
    }
}

fn chats(p: &FoundProject) -> String {
    match p.claude + p.codex {
        0 => "no chats yet".into(),
        1 => "1 chat".into(),
        n => format!("{n} chats"),
    }
}

fn project_row(v: &MainView, ix: usize, p: &FoundProject, cx: &mut Context<MainView>) -> Div {
    let on = v.pages.start.picked.contains(&p.path);
    let path = p.path.clone();
    let shown = mellifer_sys::tilde(std::path::Path::new(&p.path));
    let when = match p.claude + p.codex {
        0 => chats(p),
        _ => format!("{}, last {}", chats(p), moment(p.last_at, now())),
    };
    let row = div()
        .id(("found-project", ix))
        .w_full()
        .min_h(dn(36.))
        .flex()
        .items_center()
        .gap(px(10.))
        .cursor_pointer()
        .child(
            div()
                .size(px(16.))
                .flex_none()
                .rounded(rd(4.))
                .border_1()
                .border_color(c(if on { SAGEB } else { BORDER_HOLD }))
                .when(on, |b| b.bg(c(SAGEB)))
                .flex()
                .items_center()
                .justify_center()
                .when(on, |b| b.child(icon("check-done", 10., SAGE))),
        )
        .child(
            text(p.name.clone(), 13.5, INK)
                .font_weight(FontWeight::MEDIUM)
                .flex_none()
                .max_w(px(220.))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap(),
        )
        .child(clipped(mono_text(shown, 12.5, DIM)).flex_1())
        .child(
            text(
                if p.project_id.is_some() {
                    format!("open, {}", chats(p))
                } else {
                    when
                },
                12.5,
                DIM,
            )
            .flex_none(),
        )
        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
            let picked = &mut v.pages.start.picked;
            if !picked.remove(&path) {
                picked.insert(path.clone());
            }
            cx.notify();
        }));
    div().w_full().child(row)
}

fn projects(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let st = &v.pages.start;
    let folder = act(
        "start-folder",
        BtnKind::Default,
        "Open a folder",
        cx,
        |v, window, cx| v.open_folder(None, None, window, cx),
    );
    let Some(found) = &st.found else {
        let busy = v.busy(LOOK);
        let find = act(
            "start-find",
            BtnKind::Primary,
            if busy {
                "Looking…"
            } else {
                "Find my projects"
            },
            cx,
            |v, _, cx| {
                if !v.busy(LOOK) {
                    look(v, cx);
                }
            },
        );
        return div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(super::para(
                "Mellifer can find them by the chats you had: it reads the ones Claude and Codex \
                 keep in your home folder (.claude/projects and .codex/sessions), and looks for \
                 Git folders beside them and in places like Documents/GitHub. Nothing leaves this \
                 computer, and nothing is added until you pick it.",
                MUTE,
            ))
            .child(div().flex().gap(px(8.)).child(find).child(folder));
    };
    if found.projects.is_empty() {
        return div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(super::para(
                "There are no chats of Claude or Codex on this computer yet.",
                MUTE,
            ))
            .child(div().flex().child(folder));
    }
    let show = match st.all {
        true => found.projects.len(),
        false => FEW.min(found.projects.len()),
    };
    let mut rows: Vec<Div> = found.projects[..show]
        .iter()
        .enumerate()
        .map(|(ix, p)| project_row(v, ix, p, cx))
        .collect();
    let more = found.projects.len() - show;
    if more > 0 {
        rows.push(
            div().child(
                div()
                    .id("found-more")
                    .min_h(dn(32.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(text(format!("Show {more} more"), 13., MUTE))
                    .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
                        v.pages.start.all = true;
                        cx.notify();
                    })),
            ),
        );
    }
    let n = st.picked.len();
    let mut picked = found
        .projects
        .iter()
        .filter(|p| st.picked.contains(&p.path));
    let talked = picked.any(|p| p.claude + p.codex > 0);
    let label = match (n, talked) {
        (0, _) => "Pick the ones you want".to_string(),
        (1, false) => "Add it".to_string(),
        (n, false) => format!("Add {n} projects"),
        (1, _) => "Add it with its chats".to_string(),
        (n, _) => format!("Add {n} projects with their chats"),
    };
    let add = act(
        "start-add",
        if n > 0 {
            BtnKind::Primary
        } else {
            BtnKind::Default
        },
        label,
        cx,
        |v, _, cx| {
            if !v.pages.start.picked.is_empty() && !v.busy(BRING) {
                bring(v, cx);
            }
        },
    )
    .when(n == 0, |d| d.opacity(0.5).cursor_default());
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(scard(rows))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(add)
                .child(folder),
        )
        .child(super::para(
            "The chats are copied, so you can read, search and go on with them here. The files of \
             Claude and Codex stay as they are, and you can take the copies out again.",
            DIM,
        ))
        .when(found.gone > 0, |d| {
            let n = found.gone;
            let what = if n == 1 { "chat was" } else { "chats were" };
            d.child(super::para(
                format!("{n} more {what} in folders that are gone, or in no project."),
                DIM,
            ))
        })
}

/// How far bringing in is. Nothing when it isn't going on.
pub(crate) fn progress_line(v: &MainView) -> Option<Div> {
    let h = &v.model.fleet.as_deref()?.history;
    if let Some(e) = &h.problem {
        return Some(text(format!("Bringing in chats stopped: {e}"), 13., RED));
    }
    let said = match h.left {
        _ if !h.working => return None,
        0 => "Looking for the chats…".to_string(),
        1 => "Bringing in chats: 1 left".to_string(),
        n => format!("Bringing in chats: {n} left"),
    };
    Some(text(said, 13., MUTE))
}

/// Everything on the screen, for the pane and for the page.
pub(crate) fn body(v: &MainView, cx: &mut Context<MainView>) -> impl IntoElement + use<> {
    let try_it = act(
        "start-sample",
        BtnKind::Default,
        "Try it on a sample",
        cx,
        |v, _, cx| sample(v, cx),
    )
    .tooltip(tip(
        "Puts a small web page with a mistake in its own folder",
    ));
    div()
        .id("start")
        .size_full()
        .overflow_y_scroll()
        .px(px(24.))
        .py(px(36.))
        .child(
            div()
                .w_full()
                .max_w(px(640.))
                .mx_auto()
                .flex()
                .flex_col()
                .child(text("Welcome to Mellifer", 22., INK).font_weight(FontWeight::SEMIBOLD))
                .child(
                    text(
                        "Your own coding agents, side by side, in the folders you work in.",
                        14.,
                        MUTE,
                    )
                    .mt(px(4.)),
                )
                .child(heading("Agents on this computer", None))
                .child(agents(v, cx))
                .child(heading("Your projects", None))
                .children(progress_line(v).map(|p| p.mb(px(8.))))
                .child(projects(v, cx))
                .child(heading(
                    "Or just try it",
                    Some(
                        "A made-up web page with a mistake in it, in a folder of its own. Nothing \
                         of yours is touched.",
                    ),
                ))
                .child(div().mt(px(4.)).flex().child(try_it)),
        )
}

pub fn render(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let hide = button(BtnKind::Ghost)
        .h(px(28.))
        .id("start-hide")
        .cursor_pointer()
        .child("Done")
        .on_click(cx.listener(|v, _: &ClickEvent, _, cx| {
            v.pages.start.done = OnceCell::from(true);
            if let Err(e) = std::fs::write(done_file(), "") {
                eprintln!("mellifer: {}: {e}", done_file().display());
            }
            v.go(Page::Session, cx);
        }));
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(super::top("Getting started", None, hide))
        .child(div().flex_1().min_h_0().child(body(v, cx)))
        .into_any_element()
}
