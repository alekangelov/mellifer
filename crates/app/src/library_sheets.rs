//! The sheets of `library.rs`: write a prompt, fill in its blanks, set up a
//! project, agree to a command, and plan a schedule.

use std::rc::Rc;

use gpui::{
    AppContext, ClickEvent, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div,
};
use gpui_component::Sizable;
use gpui_component::input::{InputEvent, InputState, Textarea, TextareaState};
use mellifer_core::Id;
use mellifer_core::library::{
    ProjectCommand, ProjectSettings, Prompt, Schedule, When, blanks, fill,
};
use mellifer_core::session::{ChatMode, ChatOptions};
use mellifer_protocol::agents;
use mellifer_protocol::library::method;
use mellifer_ui::{BtnKind, button_sm, c, color::*, icon, mono_text, px, rd, sans, text, ts};
use serde_json::json;

use crate::context::RightClick;
use crate::forms::{Form, cancel, err_line, field, go_button, h3, mrow, para, rlab};
use crate::pages::{dropdown_owned, seg, toggle};
use crate::view::MainView;

/// The most blanks a prompt can have; more is a form, not a prompt.
const BLANKS: usize = 6;

pub enum Sheet {
    Prompt(Prompt),
    Fill(Prompt, Vec<String>),
    Project {
        id: Id,
        set: ProjectSettings,
        /// What the project's files offer, once they have been read.
        found: Option<Vec<ProjectCommand>>,
        /// Files that git ignores and a chat's own copy could need.
        wanted: Vec<String>,
        /// What the user allowed its files to start was taken back, or there
        /// was nothing.
        forgot: Option<bool>,
    },
    /// The file behind a command changed: what it was, and is now.
    Agree {
        project: Id,
        old: ProjectCommand,
        now: Option<ProjectCommand>,
    },
    Schedule(Schedule, usize),
}

pub struct Open {
    what: Sheet,
    err: Option<String>,
}

pub struct Inputs {
    /// Search in all chats.
    pub find: Entity<InputState>,
    name: Entity<InputState>,
    model: Entity<InputState>,
    cmd_name: Entity<InputState>,
    cmd_line: Entity<InputState>,
    setup: Entity<InputState>,
    date: Entity<InputState>,
    time: Entity<InputState>,
    every: Entity<InputState>,
    cap: Entity<InputState>,
    blanks: [Entity<InputState>; BLANKS],
    text: Entity<TextareaState>,
}

impl Inputs {
    pub fn new(window: &mut Window, cx: &mut Context<MainView>) -> Inputs {
        let mk = |p: &'static str, window: &mut Window, cx: &mut Context<MainView>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(p))
        };
        let i = Inputs {
            find: mk("Search in all chats", window, cx),
            name: mk("", window, cx),
            model: mk("The agent's default", window, cx),
            cmd_name: mk("dev server", window, cx),
            cmd_line: mk("npm run dev", window, cx),
            setup: mk("npm ci", window, cx),
            date: mk("2027-01-31", window, cx),
            time: mk("09:00", window, cx),
            every: mk("2 hours", window, cx),
            cap: mk("No limit", window, cx),
            blanks: std::array::from_fn(|_| mk("", window, cx)),
            text: cx.new(|cx| TextareaState::new(window, cx).auto_grow(4, 12)),
        };
        cx.subscribe_in(
            &i.find,
            window,
            |this, _, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change => crate::pages::search::typed(this, cx),
                InputEvent::PressEnter { .. } => crate::pages::search::open_picked(this, cx),
                _ => {}
            },
        )
        .detach();
        let submits = [
            &i.name, &i.model, &i.setup, &i.date, &i.time, &i.every, &i.cap,
        ];
        for s in submits.into_iter().chain(&i.blanks) {
            cx.subscribe_in(s, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    submit(this, window, cx);
                }
            })
            .detach();
        }
        for s in [&i.cmd_name, &i.cmd_line] {
            cx.subscribe_in(s, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    add_command(this, window, cx);
                }
            })
            .detach();
        }
        cx.subscribe(&i.text, |this, state, ev: &InputEvent, cx| {
            match ev {
                InputEvent::Focus => this.inputs.focused = Some(state.entity_id()),
                InputEvent::Blur if this.inputs.focused == Some(state.entity_id()) => {
                    this.inputs.focused = None;
                }
                _ => return,
            }
            cx.notify();
        })
        .detach();
        i
    }

    pub fn all(&self) -> impl Iterator<Item = &Entity<InputState>> {
        [
            &self.find,
            &self.name,
            &self.model,
            &self.cmd_name,
            &self.cmd_line,
            &self.setup,
            &self.date,
            &self.time,
            &self.every,
            &self.cap,
        ]
        .into_iter()
        .chain(&self.blanks)
    }
}

fn put(s: &Entity<InputState>, t: &str, window: &mut Window, cx: &mut Context<MainView>) {
    let t = t.to_string();
    s.update(cx, |s, cx| s.set_value(t, window, cx));
}

fn put_text(v: &MainView, t: &str, window: &mut Window, cx: &mut Context<MainView>) {
    let t = t.to_string();
    v.inputs
        .lib
        .text
        .update(cx, |s, cx| s.set_value(t, window, cx));
}

fn read(s: &Entity<InputState>, cx: &gpui::App) -> String {
    s.read(cx).value().trim().to_string()
}

fn open(v: &mut MainView, what: Sheet, cx: &mut Context<MainView>) {
    v.open_form(Form::Library(Box::new(Open { what, err: None })), cx);
}

fn sheet(v: &mut MainView) -> Option<&mut Sheet> {
    match &mut v.form {
        Some(Form::Library(o)) => Some(&mut o.what),
        _ => None,
    }
}

// ------------------------------------------------------------------ open

/// Write a new prompt (`id` 0) or change one.
pub fn prompt(v: &mut MainView, p: Prompt, window: &mut Window, cx: &mut Context<MainView>) {
    let name = v.inputs.lib.name.clone();
    put(&name, &p.name, window, cx);
    put_text(v, &p.text, window, cx);
    open(v, Sheet::Prompt(p), cx);
    name.update(cx, |s, cx| s.focus(window, cx));
}

pub fn fill_in(v: &mut MainView, p: Prompt, window: &mut Window, cx: &mut Context<MainView>) {
    let mut names = blanks(&p.text);
    names.truncate(BLANKS);
    let boxes = v.inputs.lib.blanks.clone();
    for b in &boxes {
        put(b, "", window, cx);
    }
    open(v, Sheet::Fill(p, names), cx);
    boxes[0].update(cx, |s, cx| s.focus(window, cx));
}

pub fn project(v: &mut MainView, id: Id, window: &mut Window, cx: &mut Context<MainView>) {
    let set = v.project_settings(id).cloned().unwrap_or_default();
    put_text(v, &set.instructions, window, cx);
    let (model, name, line) = {
        let l = &v.inputs.lib;
        (l.model.clone(), l.cmd_name.clone(), l.cmd_line.clone())
    };
    put(&model, set.model.as_deref().unwrap_or(""), window, cx);
    put(&name, "", window, cx);
    put(&line, "", window, cx);
    let setup = v.inputs.lib.setup.clone();
    put(&setup, &set.setup, window, cx);
    let s = Sheet::Project {
        id,
        set,
        found: None,
        wanted: Vec::new(),
        forgot: None,
    };
    open(v, s, cx);
    v.act_then(
        mellifer_protocol::copies::WANTED,
        json!({"project_id": id}),
        "wanted",
        None,
        move |this, a, _, cx| {
            let w: mellifer_protocol::copies::Wanted =
                serde_json::from_value(a.clone()).unwrap_or_default();
            if let Some(Sheet::Project { id: on, wanted, .. }) = sheet(this)
                && *on == id
            {
                *wanted = w.files;
            }
            cx.notify();
        },
        cx,
    );
    v.load_allowed(id, cx);
    let here = v.model.fleet.as_ref().and_then(|f| {
        let mut all = f.projects.iter().map(|p| &p.project);
        all.find(|p| p.id == id && p.box_name.is_none())
    });
    if let Some(path) = here.map(|p| p.path.clone()) {
        v.load_starts(id, &path, cx);
    }
    v.act_then(
        method::PROJECT_COMMANDS,
        json!({"id": id}),
        "found",
        None,
        move |this, a, _, cx| {
            let all = serde_json::from_value(a.clone()).unwrap_or_default();
            if let Some(Sheet::Project { id: on, found, .. }) = sheet(this)
                && *on == id
            {
                *found = Some(all);
            }
            cx.notify();
        },
        cx,
    );
}

pub fn agree(
    v: &mut MainView,
    project: Id,
    old: ProjectCommand,
    now: Option<ProjectCommand>,
    cx: &mut Context<MainView>,
) {
    open(v, Sheet::Agree { project, old, now }, cx);
}

/// Plan a new schedule (`None`) or change one.
pub fn schedule(
    v: &mut MainView,
    s: Option<Schedule>,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let Some(project_id) = s.as_ref().map(|s| s.project_id).or(v.some_project()) else {
        crate::toast::push(v, "Open a folder first");
        cx.notify();
        return;
    };
    let s = s.unwrap_or_else(|| Schedule {
        id: 0,
        project_id,
        name: String::new(),
        prompt: String::new(),
        kind: v.usual_for_schedules(project_id),
        options: ChatOptions::default(),
        when: When::Days {
            days: vec![0, 1, 2, 3, 4],
            minute: 9 * 60,
        },
        cap_usd: None,
        paused: false,
        next_at: None,
        last_at: None,
        last_session: None,
        running: false,
        spent_usd: 0.0,
        failures: 0,
        note: None,
    });
    let tomorrow = now() + 86_400;
    let (kind, minute, date, every) = match &s.when {
        When::Days { minute, .. } => (0, *minute, tomorrow, 120),
        When::Every { minutes } => (1, 9 * 60, tomorrow, *minutes),
        When::Once { at } => (2, clock_of(*at), *at, 120),
    };
    let i = &v.inputs.lib;
    let boxes = [&i.name, &i.model, &i.time, &i.date, &i.every, &i.cap].map(Entity::clone);
    let cap = s.cap_usd.map(|c| format!("{c}")).unwrap_or_default();
    let texts = [
        s.name.clone(),
        s.options.model.clone().unwrap_or_default(),
        clock(minute),
        day_of(date),
        span(every),
        cap,
    ];
    for (b, t) in boxes.iter().zip(&texts) {
        put(b, t, window, cx);
    }
    put_text(v, &s.prompt, window, cx);
    open(v, Sheet::Schedule(s, kind), cx);
    v.inputs
        .lib
        .text
        .clone()
        .update(cx, |s, cx| s.focus(window, cx));
}

// ------------------------------------------------------------------ save

fn fail(v: &mut MainView, why: impl Into<String>, cx: &mut Context<MainView>) {
    if let Some(Form::Library(o)) = &mut v.form {
        o.err = Some(why.into());
    }
    cx.notify();
}

/// Send it, and close the sheet if that worked.
fn send(
    v: &mut MainView,
    method: &'static str,
    params: serde_json::Value,
    cx: &mut Context<MainView>,
) {
    if v.busy("library") {
        return;
    }
    v.act_then(
        method,
        params,
        "library",
        None,
        |this, _, window, cx| {
            if matches!(this.form, Some(Form::Library(_))) {
                this.close_overlay(window, cx);
            }
        },
        cx,
    );
}

pub fn submit(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let i = &v.inputs.lib;
    let body = i.text.read(cx).value().trim().to_string();
    let (name, model) = (read(&i.name, cx), read(&i.model, cx));
    let model = Some(model).filter(|m| !m.is_empty());
    let Some(Form::Library(o)) = &v.form else {
        return;
    };
    match &o.what {
        Sheet::Prompt(p) => {
            let p = Prompt {
                name,
                text: body,
                ..p.clone()
            };
            if blanks(&p.text).len() > BLANKS {
                return fail(v, format!("A prompt can have {BLANKS} blanks."), cx);
            }
            send(v, method::PROMPT_SAVE, json!(p), cx);
        }
        Sheet::Fill(p, names) => {
            let with: Vec<(String, String)> = names
                .iter()
                .zip(&i.blanks)
                .map(|(n, b)| (n.clone(), read(b, cx)))
                .collect();
            if let Some((n, _)) = with.iter().find(|(_, t)| t.is_empty()) {
                let why = format!("Fill in: {n}");
                return fail(v, why, cx);
            }
            let said = fill(&p.text, &with);
            v.close_overlay(window, cx);
            v.put_in_box(&said, window, cx);
        }
        Sheet::Project { id, set, .. } => {
            let (id, mut set) = (*id, set.clone());
            set.instructions = body;
            set.model = model.filter(|_| set.agent.is_some());
            set.setup = read(&i.setup, cx);
            // Typed and not added yet.
            let (n, l) = (read(&i.cmd_name, cx), read(&i.cmd_line, cx));
            if !n.is_empty() || !l.is_empty() {
                set.commands.push(ProjectCommand {
                    name: n,
                    command: l,
                    ..Default::default()
                });
            }
            if let Err(e) = set.check() {
                return fail(v, e, cx);
            }
            let params = json!({"id": id, "settings": set});
            send(v, method::PROJECT_SETTINGS, params, cx);
        }
        Sheet::Agree { project, now, .. } => {
            let (project, Some(now)) = (*project, now.clone()) else {
                return v.close_overlay(window, cx);
            };
            agreed(v, project, now, window, cx);
        }
        Sheet::Schedule(s, kind) => {
            let cap = read(&i.cap, cx);
            let (time, date) = (parse_clock(&read(&i.time, cx)), read(&i.date, cx));
            let every = parse_span(&read(&i.every, cx));
            let mut s = s.clone();
            let when = match (kind, &s.when) {
                (1, _) => every.map(|minutes| When::Every { minutes }),
                (2, _) => time.and_then(|t| Some(When::Once { at: at(&date, t)? })),
                (_, When::Days { days, .. }) => time.map(|minute| When::Days {
                    days: days.clone(),
                    minute,
                }),
                _ => None,
            };
            let Some(when) = when else {
                let why = match kind {
                    1 => "Write how often, like 30 minutes, 2 hours or 1 day.",
                    2 => "Write the day like 2027-01-31 and the time like 09:00.",
                    _ => "Write the time like 09:00.",
                };
                return fail(v, why, cx);
            };
            if let Err(e) = when.check() {
                return fail(v, e, cx);
            }
            s.cap_usd = match cap.trim_start_matches('$') {
                _ if s.kind.agent().is_none_or(|a| !a.can().cap) => None,
                "" => None,
                t => match t.parse::<f64>() {
                    Ok(n) if n > 0. && n.is_finite() => Some(n),
                    _ => return fail(v, "Write the limit in dollars, like 5.", cx),
                },
            };
            if body.is_empty() {
                return fail(v, "Say what to send.", cx);
            }
            s.when = when;
            s.name = name;
            s.prompt = body;
            s.options.model = model;
            send(v, method::SCHEDULE_SAVE, json!(s), cx);
        }
    }
}

/// The user read what the command runs now: remember that, and run it.
fn agreed(
    v: &mut MainView,
    project: Id,
    now: ProjectCommand,
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let mut set = v.project_settings(project).cloned().unwrap_or_default();
    let mut run = now.clone();
    for c in &mut set.commands {
        if c.command == now.command {
            c.runs = now.runs.clone();
            c.seal = now.seal.clone();
            c.from = now.from.clone();
            run.name = c.name.clone();
        }
    }
    v.act(
        method::PROJECT_SETTINGS,
        json!({"id": project, "settings": set}),
        "library",
        |_| None,
        cx,
    );
    v.close_overlay(window, cx);
    v.start_command(project, run, cx);
}

fn add_command(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    let (name, line) = (v.inputs.lib.cmd_name.clone(), v.inputs.lib.cmd_line.clone());
    let new = ProjectCommand {
        name: read(&name, cx),
        command: read(&line, cx),
        ..Default::default()
    };
    if add(v, new, cx) {
        put(&name, "", window, cx);
        put(&line, "", window, cx);
        name.update(cx, |s, cx| s.focus(window, cx));
    }
}

/// Add a command to the open project sheet, if it is a good one.
fn add(v: &mut MainView, new: ProjectCommand, cx: &mut Context<MainView>) -> bool {
    let Some(Sheet::Project { set, .. }) = sheet(v) else {
        return false;
    };
    let mut with = set.clone();
    with.commands.push(new);
    let bad = with.check().err();
    let ok = bad.is_none();
    if ok {
        *set = with;
    }
    if let Some(Form::Library(o)) = &mut v.form {
        o.err = bad;
    }
    cx.notify();
    ok
}

// ---------------------------------------------------------------- render

pub fn width(o: &Open) -> f32 {
    match o.what {
        Sheet::Fill(..) | Sheet::Agree { .. } => 520.,
        _ => 620.,
    }
}

/// A box for many lines.
fn area(v: &MainView) -> impl IntoElement + use<> {
    let state = v.inputs.lib.text.clone();
    let inner = state.clone();
    let focused = v.inputs.focused == Some(state.entity_id());
    div()
        .mt(px(8.))
        .px(px(12.))
        .py(px(8.))
        .rounded(rd(9.))
        .border_1()
        .border_color(c(if focused { BORDER_HOLD } else { LINE2 }))
        .bg(c(SEG))
        .cursor_text()
        .own_menu()
        .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
            if !window.default_prevented() {
                inner.update(cx, |s, cx| s.focus(window, cx));
                window.prevent_default();
            }
        })
        .child(
            Textarea::new(&state)
                .appearance(false)
                .xsmall()
                .p_0()
                .text_size(ts(14.))
                .line_height(ts(21.))
                .font_family(sans()),
        )
}

fn hint(t: impl Into<SharedString>) -> Div {
    text(t, 12.5, DIM).mt(px(6.)).line_height(ts(19.))
}

/// A labelled column.
fn part(label: impl Into<SharedString>, el: impl IntoElement) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .child(rlab(label))
        .child(div().mt(px(8.)).child(el))
}

fn columns() -> Div {
    div().flex().gap(px(14.))
}

fn code(t: impl Into<SharedString>) -> Div {
    div()
        .mt(px(8.))
        .px(px(12.))
        .py(px(9.))
        .rounded(rd(9.))
        .bg(c(WELL))
        .border_1()
        .border_color(c(LINE2))
        .child(mono_text(t, 12.5, INK2).line_height(ts(19.)))
}

fn project_pick(
    v: &MainView,
    on: Option<Id>,
    everywhere: bool,
    cx: &mut Context<MainView>,
    pick: fn(&mut MainView, Option<Id>),
) -> impl IntoElement + use<> {
    let all = v.model.fleet.as_ref().map(|f| f.projects.as_slice());
    let mut ids: Vec<Option<Id>> = Vec::new();
    let mut names: Vec<SharedString> = Vec::new();
    if everywhere {
        ids.push(None);
        names.push("Every project".into());
    }
    for p in all.unwrap_or_default() {
        ids.push(Some(p.project.id));
        names.push(v.project_name(p.project.id).into());
    }
    let ix = ids.iter().position(|i| *i == on).unwrap_or(0);
    dropdown_owned(
        "lib-project",
        names,
        ix,
        (278., 36.),
        v,
        cx,
        Rc::new(move |this: &mut MainView, i| {
            if let Some(id) = ids.get(i) {
                pick(this, *id);
            }
        }),
    )
}

pub fn render(v: &MainView, o: &Open, cx: &mut Context<MainView>) -> Div {
    let i = &v.inputs.lib;
    let busy = v.busy("library");
    let (body, go) = match &o.what {
        Sheet::Prompt(p) => {
            let title = if p.id == 0 {
                "New prompt"
            } else {
                "Edit prompt"
            };
            let d = div()
                .child(h3(title))
                .child(columns().child(part("Name", field(v, &i.name))).child(part(
                    "Offered in",
                    project_pick(v, p.project_id, true, cx, |v, id| {
                        if let Some(Sheet::Prompt(p)) = sheet(v) {
                            p.project_id = id;
                        }
                    }),
                )))
                .child(rlab("Text"))
                .child(area(v))
                .child(hint(
                    "Put {{two braces}} around what changes each time. You are asked for it when \
                     you use the prompt.",
                ));
            (d, "Save")
        }
        Sheet::Fill(p, names) => {
            let mut d = div().child(h3(format!("/{}", p.name)));
            for (n, b) in names.iter().zip(&i.blanks) {
                d = d.child(rlab(n.clone())).child(field(v, b).mt(px(8.)));
            }
            (d, "Put in the message box")
        }
        Sheet::Project {
            id,
            set,
            found,
            wanted,
            forgot,
        } => (
            project_sheet(v, *id, set, found.as_deref(), wanted, *forgot, cx),
            "Save",
        ),
        Sheet::Agree { old, now, .. } => agree_sheet(old, now.as_ref()),
        Sheet::Schedule(s, kind) => (schedule_sheet(v, s, *kind, cx), "Save"),
    };
    body.children(err_line(&o.err)).child(
        mrow()
            .child(cancel(cx))
            .child(go_button("lib-go", go, busy, cx, submit)),
    )
}

fn agree_sheet(old: &ProjectCommand, now: Option<&ProjectCommand>) -> (Div, &'static str) {
    let file = old.from.clone().unwrap_or_default();
    let d = div().child(h3(format!("Run {}?", old.name)));
    let was = old.runs.clone().unwrap_or_default();
    let other = now.and_then(|n| n.from.clone()).filter(|f| *f != file);
    let what = match other {
        Some(f) => format!("It comes from {f} now, no longer from {file}."),
        None => format!("{file}, or a file used with it, changed since you added this command."),
    };
    match now {
        Some(n) if n.runs == old.runs => {
            let d = d
                .child(para(format!(
                    "{what} Its own line is the same. It runs with your rights, so look at the \
                     file first."
                )))
                .child(code(was));
            (d, "Run it")
        }
        Some(n) => {
            let d = d
                .child(para(format!(
                    "{what} It runs with your rights, so look at it first."
                )))
                .child(rlab("Now"))
                .child(code(n.runs.clone().unwrap_or_default()))
                .child(rlab("Before"))
                .child(code(was));
            (d, "Run it")
        }
        None => {
            let why = format!("{file} doesn't have it any more, so it wasn't run.");
            (d.child(para(why)).child(code(old.command.clone())), "OK")
        }
    }
}

fn project_sheet(
    v: &MainView,
    id: Id,
    set: &ProjectSettings,
    found: Option<&[ProjectCommand]>,
    wanted: &[String],
    forgot: Option<bool>,
    cx: &mut Context<MainView>,
) -> Div {
    let i = &v.inputs.lib;
    let row = || {
        div()
            .min_h(px(36.))
            .py(px(6.))
            .flex()
            .items_center()
            .gap(px(12.))
            .border_b_1()
            .border_color(c(LINE))
    };
    let line = |cmd: &ProjectCommand| {
        let mut what = cmd.command.clone();
        if let Some(r) = &cmd.runs {
            what = format!("{what}  →  {r}");
        }
        crate::view::clipped(mono_text(what, 12.5, MUTE)).flex_1()
    };
    let mut mine = div();
    for (ix, cmd) in set.commands.iter().enumerate() {
        mine = mine.child(
            row()
                .child(text(cmd.name.clone(), 14., INK).w(px(130.)).flex_none())
                .child(line(cmd))
                .child(
                    div()
                        .id(("cmd-off", ix))
                        .cursor_pointer()
                        .tooltip(crate::view::tip("Remove"))
                        .child(icon("close", 12., MUTE))
                        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                            if let Some(Sheet::Project { set, .. }) = sheet(v)
                                && ix < set.commands.len()
                            {
                                set.commands.remove(ix);
                            }
                            cx.notify();
                        })),
                ),
        );
    }
    let has = |c: &ProjectCommand| set.commands.iter().any(|m| m.command == c.command);
    let offered: Vec<&ProjectCommand> = found
        .unwrap_or_default()
        .iter()
        .filter(|c| !has(c))
        .collect();
    let all = v.chat_kinds(id, set.agent);
    let mut agents: Vec<SharedString> = vec!["Last used".into()];
    agents.extend(all.iter().map(|k| crate::projects::agent_label(*k).into()));
    let on = set.agent.and_then(|a| all.iter().position(|k| *k == a));
    let on = on.map_or(0, |i| i + 1);
    let agent = dropdown_owned(
        "lib-agent",
        agents,
        on,
        (278., 36.),
        v,
        cx,
        Rc::new(move |this: &mut MainView, i| {
            if let Some(Sheet::Project { set, .. }) = sheet(this) {
                set.agent = i.checked_sub(1).and_then(|i| all.get(i).copied());
            }
        }),
    );
    let mut d =
        div()
            .child(h3(v.project_name(id)))
            .child(rlab("Standing instructions"))
            .child(area(v))
            .child(hint(
                "Every new chat in this project gets them. Chats that are open keep what they \
             started with.",
            ))
            .child(columns().child(part("New chats start with", agent)).child(
                if set.agent.is_some() {
                    part("Model", field(v, &i.model))
                } else {
                    div().flex_1()
                },
            ))
            .child(rlab("Commands"))
            .child(mine)
            .child(
                div()
                    .mt(px(10.))
                    .flex()
                    .gap(px(8.))
                    .child(field(v, &i.cmd_name).w(px(140.)).flex_none())
                    .child(field(v, &i.cmd_line).flex_1().min_w_0())
                    .child(
                        button_sm(BtnKind::Default)
                            .id("cmd-add")
                            .h(px(36.))
                            .cursor_pointer()
                            .child("Add")
                            .on_click(cx.listener(|v, _: &ClickEvent, window, cx| {
                                add_command(v, window, cx);
                            })),
                    ),
            )
            .child(hint(
                "One click runs it in a terminal in the project's folder.",
            ));
    if !offered.is_empty() {
        let mut list = div().id("offered").max_h(px(190.)).overflow_y_scroll();
        for (ix, cmd) in offered.into_iter().enumerate() {
            let new = cmd.clone();
            list = list.child(
                row()
                    .child(
                        crate::view::clipped(text(cmd.name.clone(), 14., INK2))
                            .w(px(130.))
                            .flex_none(),
                    )
                    .child(line(cmd))
                    .child(text(cmd.from.clone().unwrap_or_default(), 12., DIM).flex_none())
                    .child(
                        button_sm(BtnKind::Ghost)
                            .id(("cmd-take", ix))
                            .cursor_pointer()
                            .text_color(c(INK2))
                            .child("Add")
                            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                                add(v, new.clone(), cx);
                            })),
                    ),
            );
        }
        d = d
            .child(rlab("Found in this project"))
            .child(list)
            .child(hint(
                "After the arrow is what the line runs. If that changes later, you are asked \
                 before it runs.",
            ));
    }
    d = copies_part(v, d, id, set, wanted, cx);
    if let Some(list) = v.allowed_list(id, cx) {
        d = d
            .child(rlab("Agents may always run"))
            .child(list)
            .child(hint("You allowed these when an agent asked."));
    }
    let here = v.model.fleet.as_ref().and_then(|f| {
        let mut all = f.projects.iter().map(|p| &p.project);
        all.find(|p| p.id == id && p.box_name.is_none())
    });
    if let Some(p) = here {
        let path = p.path.clone();
        d = d.child(rlab("Files that start programs"));
        if forgot.is_none() {
            let said = v.starts_said(id, now());
            d = d.children(said.into_iter().map(hint));
        }
        d = d
            .child(
                div().mt(px(8.)).flex().child(
                    button_sm(BtnKind::Default)
                        .id("forget-starts")
                        .cursor_pointer()
                        .child("Ask me again")
                        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                            let p = json!(agents::FolderParams { path: path.clone() });
                            let then =
                                |this: &mut MainView,
                                 had: &serde_json::Value,
                                 _: &mut Window,
                                 cx: &mut Context<MainView>| {
                                    if let Some(Sheet::Project { forgot, .. }) = sheet(this) {
                                        *forgot = had.as_bool();
                                    }
                                    cx.notify();
                                };
                            v.act_then(agents::FORGET_STARTS, p, "forget-starts", None, then, cx);
                        })),
                ),
            )
            .child(hint(match forgot {
                None => {
                    "Takes back what you allowed this project's hooks, servers and scripts to do."
                }
                Some(true) => "Taken back. You are asked before the next agent starts here.",
                Some(false) => "You haven't allowed any files here, so you are asked anyway.",
            }));
    }
    d
}

/// What a chat's own copy of the project gets.
fn copies_part(
    v: &MainView,
    d: Div,
    id: Id,
    set: &ProjectSettings,
    wanted: &[String],
    cx: &mut Context<MainView>,
) -> Div {
    let all = copy_files(set, wanted);
    let files = (!all.is_empty()).then(|| {
        crate::copies::file_rows(&all, cx, |v, ix| {
            if let Some(Sheet::Project { set, wanted, .. }) = sheet(v) {
                let mut all = copy_files(set, wanted);
                if let Some(f) = all.get_mut(ix) {
                    f.1 = !f.1;
                }
                set.copy_files = Some(all.into_iter().filter(|f| f.1).map(|f| f.0).collect());
            }
        })
    });
    d.child(rlab("When a chat gets its own copy"))
        .child(field(v, &v.inputs.lib.setup).mt(px(8.)))
        .child(hint(
            "Runs in each new copy before the chat begins. Leave it empty if nothing is needed.",
        ))
        .children(files)
        .child(
            div().mt(px(10.)).flex().child(
                button_sm(BtnKind::Default)
                    .id("copies-list")
                    .cursor_pointer()
                    .child("Show its copies")
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        crate::copies::list(v, id, cx);
                    })),
            ),
        )
}

/// The files a copy could get, and which do.
fn copy_files(set: &ProjectSettings, wanted: &[String]) -> Vec<(String, bool)> {
    let picked = set.copy_files.as_deref().unwrap_or_default();
    let more = picked.iter().filter(|f| !wanted.contains(f));
    let all = wanted.iter().chain(more);
    all.map(|f| (f.clone(), picked.contains(f))).collect()
}

/// It is known to have no mode that only reads.
fn no_plan(a: mellifer_core::Agent) -> bool {
    let can = a.can();
    can.known && !can.plan
}

const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

fn schedule_sheet(v: &MainView, s: &Schedule, kind: usize, cx: &mut Context<MainView>) -> Div {
    let i = &v.inputs.lib;
    let all = v.chat_kinds(s.project_id, Some(s.kind));
    let agent = dropdown_owned(
        "lib-kind",
        all.iter()
            .map(|k| crate::projects::agent_label(*k).into())
            .collect(),
        all.iter().position(|k| *k == s.kind).unwrap_or(0),
        (180., 34.),
        v,
        cx,
        Rc::new(move |v: &mut MainView, i| {
            if let Some(Sheet::Schedule(s, _)) = sheet(v) {
                s.kind = all[i];
                if s.kind.agent().is_some_and(no_plan) {
                    s.options.mode = ChatMode::Edit;
                }
            }
        }),
    );
    let mode = seg(
        "lib-mode",
        &["Can edit", "Plan only"],
        usize::from(s.options.mode == ChatMode::Plan),
        28.,
        cx,
        |v, i| {
            if let Some(Sheet::Schedule(s, _)) = sheet(v) {
                s.options.mode = [ChatMode::Edit, ChatMode::Plan][i.min(1)];
            }
        },
    );
    let how = seg(
        "lib-when",
        &["On days", "On repeat", "Once"],
        kind,
        28.,
        cx,
        |v, i| {
            if let Some(Sheet::Schedule(s, k)) = sheet(v) {
                *k = i;
                if i == 0 && !matches!(s.when, When::Days { .. }) {
                    s.when = When::Days {
                        days: (0..7).collect(),
                        minute: 0,
                    };
                }
            }
        },
    );
    let time = |label: &'static str| part(label, field(v, &i.time)).flex_none().w(px(120.));
    let when = match kind {
        1 => columns().child(part("Every", field(v, &i.every)).flex_none().w(px(200.))),
        2 => columns()
            .child(part("Day", field(v, &i.date)).flex_none().w(px(160.)))
            .child(time("Time")),
        _ => {
            let on = match &s.when {
                When::Days { days, .. } => days.clone(),
                _ => Vec::new(),
            };
            let mut row = div().flex().gap(px(5.));
            for (n, name) in DAYS.into_iter().enumerate() {
                let is = on.contains(&(n as u8));
                row = row.child(
                    div()
                        .id(("day", n))
                        .h(px(36.))
                        .px(px(9.))
                        .rounded(rd(8.))
                        .border_1()
                        .border_color(c(if is { SAGE } else { LINE2 }))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .child(text(name, 13., if is { INK } else { MUTE }))
                        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                            if let Some(Sheet::Schedule(s, _)) = sheet(v)
                                && let When::Days { days, .. } = &mut s.when
                            {
                                let n = n as u8;
                                match days.iter().position(|d| *d == n) {
                                    Some(i) => drop(days.remove(i)),
                                    None => days.push(n),
                                }
                                days.sort_unstable();
                            }
                            cx.notify();
                        })),
                );
            }
            columns().child(time("Time")).child(part("Days", row))
        }
    };
    let title = if s.id == 0 {
        "New schedule"
    } else {
        "Edit schedule"
    };
    let limit = if s.kind.agent().is_none_or(|a| !a.can().cap) {
        let name = crate::projects::agent_label(s.kind);
        div()
            .flex_1()
            .child(rlab("Spending limit"))
            .child(hint(format!(
                "{name} can't be stopped at an amount, so there is none."
            )))
    } else {
        part("Off after spending, in $", field(v, &i.cap))
    };
    div()
        .child(h3(title))
        .child(rlab("What to send"))
        .child(area(v))
        .child(columns().child(part("Name", field(v, &i.name))).child(part(
            "Project",
            project_pick(v, Some(s.project_id), false, cx, |v, id| {
                if let (Some(Sheet::Schedule(s, _)), Some(id)) = (sheet(v), id) {
                    s.project_id = id;
                }
            }),
        )))
        .child(
            columns()
                .child(part("Agent", div().flex().child(agent)))
                .child(part("Files", div().flex().child(mode))),
        )
        .child(rlab("When"))
        .child(div().mt(px(8.)).flex().child(how))
        .child(when)
        .child(
            columns()
                .child(part("Model", field(v, &i.model)))
                .child(limit),
        )
}

/// A switch for something in a list.
pub fn switch(
    id: (&'static str, usize),
    on: bool,
    cx: &mut Context<MainView>,
    f: impl Fn(&mut MainView, &mut Context<MainView>) + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .cursor_pointer()
        .child(toggle(on))
        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| f(v, cx)))
}

// ----------------------------------------------------------------- times

pub fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

fn zoned(at: i64) -> jiff::Zoned {
    jiff::Timestamp::from_second(at)
        .unwrap_or_default()
        .to_zoned(jiff::tz::TimeZone::system())
}

fn clock_of(at: i64) -> u16 {
    let z = zoned(at);
    z.hour() as u16 * 60 + z.minute() as u16
}

fn day_of(at: i64) -> String {
    zoned(at).strftime("%Y-%m-%d").to_string()
}

fn at(day: &str, minute: u16) -> Option<i64> {
    let day: jiff::civil::Date = day.parse().ok()?;
    let t = day.at((minute / 60) as i8, (minute % 60) as i8, 0, 0);
    let z = t.to_zoned(jiff::tz::TimeZone::system()).ok()?;
    Some(z.timestamp().as_second())
}

/// "today 09:00", "Tue 09:00", "3 Feb 09:00".
pub fn moment(at: i64, now: i64) -> String {
    let (a, n) = (zoned(at), zoned(now));
    let near = (at - now).abs() < 6 * 86_400;
    let form = if a.date() == n.date() {
        "today %H:%M"
    } else if near {
        "%a %H:%M"
    } else {
        "%-d %b %H:%M"
    };
    a.strftime(form).to_string()
}

fn clock(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// Minutes after midnight in "9", "9:30", "21:05" or "9:30 pm".
fn parse_clock(t: &str) -> Option<u16> {
    let t = t.trim().to_lowercase();
    let (t, half) = match (t.strip_suffix("am"), t.strip_suffix("pm")) {
        (Some(t), _) => (t, Some(0)),
        (_, Some(t)) => (t, Some(12)),
        _ => (t.as_str(), None),
    };
    let (h, m) = t.trim().split_once([':', '.']).unwrap_or((t.trim(), "0"));
    let (mut h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?);
    if let Some(half) = half {
        if !(1..=12).contains(&h) {
            return None;
        }
        h = h % 12 + half;
    }
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Minutes in "30", "30 minutes", "2h" or "1 day".
fn parse_span(t: &str) -> Option<u32> {
    let t = t.trim().to_lowercase();
    let at = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let n: u32 = t[..at].parse().ok()?;
    let unit = match t[at..].trim() {
        "" | "m" | "min" | "mins" | "minute" | "minutes" => 1,
        "h" | "hour" | "hours" => 60,
        "d" | "day" | "days" => 60 * 24,
        _ => return None,
    };
    n.checked_mul(unit)
}

/// The other way round.
fn span(minutes: u32) -> String {
    let (n, unit) = match minutes {
        m if m > 0 && m.is_multiple_of(60 * 24) => (m / (60 * 24), "day"),
        m if m > 0 && m.is_multiple_of(60) => (m / 60, "hour"),
        m => (m, "minute"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

/// When it is sent, in words.
pub fn when_text(w: &When) -> String {
    match w {
        When::Once { at } => format!("Once, {}", zoned(*at).strftime("%-d %b %Y %H:%M")),
        When::Every { minutes } => match span(*minutes).strip_prefix("1 ") {
            Some(unit) => format!("Every {unit}"),
            None => format!("Every {}", span(*minutes)),
        },
        When::Days { days, minute } => {
            let on = match &days[..] {
                [0, 1, 2, 3, 4, 5, 6] => "Every day".to_string(),
                [0, 1, 2, 3, 4] => "Monday to Friday".into(),
                [5, 6] => "Weekends".into(),
                d => {
                    let names = d.iter().filter_map(|d| DAYS.get(*d as usize).copied());
                    names.collect::<Vec<_>>().join(", ")
                }
            };
            format!("{on} at {}", clock(*minute))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_read_as_people_write_them() {
        assert_eq!(parse_clock("9"), Some(540));
        assert_eq!(parse_clock(" 09:30 "), Some(570));
        assert_eq!(parse_clock("12:05 AM"), Some(5));
        assert_eq!(parse_clock("12pm"), Some(720));
        assert_eq!(parse_clock("9:30 pm"), Some(21 * 60 + 30));
        for bad in ["", "24:00", "9:60", "13pm", "noon", "-1"] {
            assert_eq!(parse_clock(bad), None, "{bad}");
        }
        assert_eq!(parse_span("30"), Some(30));
        assert_eq!(parse_span("2 hours"), Some(120));
        assert_eq!(parse_span("1d"), Some(1440));
        assert_eq!(parse_span("99999999 days"), None);
        assert_eq!(parse_span("often"), None);
    }

    #[test]
    fn a_schedule_in_words() {
        assert_eq!(when_text(&When::Every { minutes: 60 }), "Every hour");
        assert_eq!(when_text(&When::Every { minutes: 90 }), "Every 90 minutes");
        let days = |d: &[u8]| When::Days {
            days: d.to_vec(),
            minute: 545,
        };
        assert_eq!(
            when_text(&days(&[0, 1, 2, 3, 4])),
            "Monday to Friday at 09:05"
        );
        assert_eq!(when_text(&days(&[0, 2])), "Mon, Wed at 09:05");
    }

    #[test]
    fn a_day_and_time_go_there_and_back() {
        let t = at("2027-02-03", 545).unwrap();
        assert_eq!((day_of(t).as_str(), clock_of(t)), ("2027-02-03", 545));
        assert_eq!(at("tomorrow", 0), None);
    }
}
