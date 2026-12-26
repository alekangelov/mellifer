//! Connecting a box: the hosts from the user's ssh config, one click each, the
//! check that ticks off its steps, and what to do about whatever is missing.
//! Shown on the boxes page and in Settings › Boxes.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClickEvent, ClipboardItem, Context, Div, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder,
};
use mellifer_core::connect::{Fix, SshHost, Step, Trouble, box_name_for};
use mellifer_core::probe::Todo;
use mellifer_core::{BoxCheck, remote};
use mellifer_protocol::{ConnectView, StepState, StepView, method};
use mellifer_ui::{BtnKind, button, button_sm, c, color::*, icon, mono_text, px, rd, text};
use serde_json::json;

use super::boxes::{
    close_button, close_forms, err_text, forget, form_card, h4, input_value, on_escape, reply, rpc,
    tag,
};
use super::{Page, text_box};
use crate::model::{Model, Reply};
use crate::toast;
use crate::view::MainView;

/// Tags of the answers in `Model::replies`.
const T_HOSTS: &str = "box.hosts";

/// The answers of check number `run`, apart from those of the one before.
fn t_go(run: u64) -> String {
    tag("box.connect", &run.to_string())
}

/// How wide the rows are, so a button stays near what it is about.
const WIDE: f32 = 720.;

/// How often a running check is asked for and redrawn.
const FRAME: Duration = Duration::from_millis(60);
/// How long a terminal may take to show a prompt.
const PROMPT: Duration = Duration::from_secs(20);

/// The check on screen.
pub struct Going {
    /// Counts the checks, so the loop of an old one ends.
    run: u64,
    view: ConnectView,
    /// When the step that runs now began.
    since: Instant,
    /// It is shown in the box's own card: it was a box already.
    pub in_card: bool,
    /// The check couldn't start.
    error: Option<String>,
}

impl Going {
    pub fn is(&self, name: &str) -> bool {
        self.view.name == name
    }

    pub fn running(&self) -> bool {
        !self.view.done && self.error.is_none()
    }
}

/// Read the ssh config again; the answer is [`hosts`].
pub(crate) fn ask_hosts(v: &mut MainView) {
    if !v.model.demo && !matches!(reply(v, T_HOSTS), Some(Reply::Pending)) {
        rpc(v, T_HOSTS, method::BOX_HOSTS, json!({}));
    }
}

/// The hosts in the user's ssh config, once they are known.
pub(crate) fn hosts(m: &Model) -> Option<Vec<SshHost>> {
    match m.replies.get(T_HOSTS)? {
        Reply::Ok(v) => serde_json::from_value(v.clone()).ok(),
        Reply::Err(_) => Some(Vec::new()),
        Reply::Pending => None,
    }
}

/// Check `destination` and make it a box if ssh works. A box already is
/// checked again, in its card.
pub(crate) fn start(
    v: &mut MainView,
    name: Option<&str>,
    destination: &str,
    cx: &mut Context<MainView>,
) {
    if v.model.demo {
        return;
    }
    let fleet = v.model.fleet.clone().unwrap_or_default();
    let known = fleet.boxes.iter().map(|b| &b.view).find(|b| match name {
        Some(n) => b.name == n,
        None => b.destination == destination,
    });
    let taken: Vec<String> = fleet.boxes.iter().map(|b| b.view.name.clone()).collect();
    let name = match (known, name) {
        (Some(b), _) => b.name.clone(),
        (None, Some(n)) => n.to_string(),
        (None, None) => box_name_for(destination, &taken),
    };
    let st = &mut v.pages.boxes;
    if st
        .going
        .as_ref()
        .is_some_and(|g| g.is(&name) && g.running())
    {
        return;
    }
    // Trying again stays where it was.
    let in_card = match &st.going {
        Some(g) if g.is(&name) && st.connect_open => g.in_card,
        _ => known.is_some(),
    };
    st.checks += 1;
    let run = st.checks;
    let steps = Step::ALL.map(|step| StepView {
        step,
        state: if step == Step::Reach {
            StepState::Running
        } else {
            StepState::Waiting
        },
        ms: None,
        note: None,
    });
    st.going = Some(Going {
        run,
        view: ConnectView {
            name: name.clone(),
            destination: destination.into(),
            steps: steps.into(),
            ..Default::default()
        },
        since: Instant::now(),
        in_card,
        error: None,
    });
    st.connect_open = !in_card;
    st.rent_open = false;
    rpc(
        v,
        &t_go(run),
        method::BOX_CONNECT,
        json!({"name": name, "destination": destination}),
    );
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(FRAME).await;
            let more = this.update(cx, |this, cx| {
                cx.notify();
                step_on(this, run)
            });
            if !matches!(more, Ok(true)) {
                break;
            }
        }
    })
    .detach();
    cx.notify();
}

/// Take what the check has said since the last frame and ask for more.
/// Whether it still runs.
fn step_on(v: &mut MainView, run: u64) -> bool {
    let t = t_go(run);
    let answer = reply(v, &t).cloned();
    let Some(g) = v.pages.boxes.going.as_mut().filter(|g| g.run == run) else {
        forget(v, &t);
        return false;
    };
    let new = match answer {
        Some(Reply::Pending) => return true,
        Some(Reply::Ok(new)) => serde_json::from_value::<ConnectView>(new)
            .map_err(|e| format!("Mellifer's background service gave an odd answer: {e}")),
        Some(Reply::Err(e)) => Err(e),
        None => Err("The check was lost. Try again.".into()),
    };
    match new {
        Ok(new) => {
            if new.rev != g.view.rev {
                g.since = Instant::now();
            }
            g.view = new;
        }
        Err(e) => g.error = Some(e),
    }
    if !g.running() {
        forget(v, &t);
        return false;
    }
    let ask = json!({"name": g.view.name, "seen": g.view.rev});
    rpc(v, &t, method::BOX_CONNECTING, ask);
    true
}

/// What was typed at the bottom of the form.
pub(super) fn start_typed(v: &mut MainView, cx: &mut Context<MainView>) {
    let typed = input_value(&v.inputs.bx.dest, cx);
    // People paste the whole command.
    let dest = typed.strip_prefix("ssh ").unwrap_or(&typed).trim();
    match remote::validate_destination(dest) {
        Ok(()) => {
            v.pages.boxes.connect_err = None;
            start(v, None, dest, cx);
        }
        Err(_) if dest.is_empty() => {
            v.pages.boxes.connect_err = Some("Type an address, like alek@192.168.1.20.".into());
        }
        Err(_) => {
            v.pages.boxes.connect_err = Some(format!(
                "“{dest}” isn't an address ssh takes. Use user@host, or ssh://user@host:2222 for another port."
            ));
        }
    }
    cx.notify();
}

// -------------------------------------------------------------- drawing

/// "Connect your own": the hosts to pick from, then the check of one.
pub(crate) fn connect_panel(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let going = v.pages.boxes.going.as_ref().filter(|g| !g.in_card);
    let title = match going {
        Some(g) if g.running() => format!("Connecting {}", g.view.name),
        Some(g) if g.view.check.is_some() => format!("{} is connected", g.view.name),
        Some(g) if g.view.trouble.as_ref().is_some_and(|t| t.fix == Fix::Trust) => {
            format!("Is this {}?", g.view.name)
        }
        Some(g) => format!("Can't connect {}", g.view.name),
        None => "Connect your own box".into(),
    };
    let card = on_escape(form_card(), cx).child(
        div()
            .flex()
            .items_center()
            .child(h4(title))
            .child(div().ml_auto().child(close_button("bx-connect-x", cx))),
    );
    match going {
        Some(g) => card.child(progress(v, g, cx)),
        None => card.child(host_list(v, cx)).child(typed(v, cx)),
    }
}

fn host_list(v: &MainView, cx: &mut Context<MainView>) -> AnyElement {
    let Some(hosts) = hosts(&v.model) else {
        return text("Reading your ssh config…", 13., DIM).into_any_element();
    };
    if hosts.is_empty() {
        return text(
            "Your ssh config has no machines in it yet. Type the address of one.",
            13.,
            MUTE,
        )
        .into_any_element();
    }
    let rows = hosts.into_iter().enumerate().map(|(ix, h)| {
        let taken = h.connected.is_some();
        div()
            .id(("bx-host", ix))
            .flex_none()
            .h(px(28.))
            .px(px(8.))
            .mx(px(-8.))
            .rounded(rd(6.))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(icon("server", 14., if taken { DIM } else { MUTE }))
            .child(
                clip(text(h.name.clone(), 13., if taken { MUTE } else { INK }))
                    .w(px(200.))
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM),
            )
            .child(clip(mono_text(h.at(), 13., DIM)).flex_1())
            .child(if taken {
                text("Connected", 12., DIM)
            } else {
                text("Connect", 12., INK2)
            })
            .when(!taken, |d| {
                d.cursor_pointer()
                    .hover(|d| d.bg(mellifer_ui::hover()))
                    .active(|d| d.bg(mellifer_ui::pressed()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        start(this, None, &h.name, cx);
                    }))
            })
    });
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .max_w(px(WIDE))
        .child(text("From your ssh config", 12., DIM))
        .child(
            div()
                .id("bx-hosts")
                // Half a row more, so it shows that the list goes on.
                .max_h(px(28. * 9.5))
                .px(px(8.))
                .mx(px(-8.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(rows),
        )
        .into_any_element()
}

fn typed(v: &MainView, cx: &mut Context<MainView>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(text("Or type what you'd type after ssh", 12., DIM))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(text_box(v, &v.inputs.bx.dest).h(px(32.)).w(px(320.)))
                .child(
                    button(BtnKind::Default)
                        .id("bx-add-go")
                        .cursor_pointer()
                        .hover(|d| d.border_color(c(BORDER_HOLD)))
                        .child("Connect")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| start_typed(this, cx))),
                ),
        )
        .when_some(v.pages.boxes.connect_err.clone(), |d, e| {
            d.child(err_text(e))
        })
}

fn clip(d: Div) -> Div {
    d.min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

/// `80 ms`, `1.4 s`.
fn took(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", ms as f64 / 1000.)
    }
}

/// The steps of a check, then what to do next.
pub(super) fn progress(v: &MainView, g: &Going, cx: &mut Context<MainView>) -> Div {
    let still = v.pages.settings.reduce_motion();
    let turn = if still {
        0.
    } else {
        g.since.elapsed().as_secs_f32().fract()
    };
    let steps = g.view.steps.iter().map(|s| {
        let (mark, label, note) = match s.state {
            StepState::Ok => (icon("check", 13., GOOD).into_any_element(), INK2, DIM),
            StepState::Todo => (icon("info", 13., INK2).into_any_element(), INK2, INK2),
            StepState::Failed => (icon("close", 13., RED).into_any_element(), RED, RED),
            StepState::Running if g.error.is_none() => {
                (super::spin(13., turn).into_any_element(), INK, MUTE)
            }
            _ => (
                div()
                    .size(px(5.))
                    .rounded_full()
                    .bg(c(BORDER_STRONG))
                    .into_any_element(),
                DIM,
                DIM,
            ),
        };
        let time = match s.state {
            // Not while it is quick: that only flickers.
            StepState::Running if g.running() => {
                let ms = g.since.elapsed().as_millis() as u64;
                (ms >= 1000).then(|| took(ms))
            }
            _ => s.ms.filter(|ms| *ms > 0).map(took),
        };
        div()
            .h(px(28.))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .size(px(16.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(mark),
            )
            .child(text(s.step.label(), 13., label).w(px(90.)).flex_none())
            .child(clip(text(s.note.clone().unwrap_or_default(), 13., note)).flex_1())
            .children(time.map(|t| text(t, 12., DIM).font_features(super::tnum())))
    });
    let d = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(div().max_w(px(WIDE)).flex().flex_col().children(steps));
    if g.running() {
        return d;
    }
    let (name, dest) = (&g.view.name, &g.view.destination);
    if let Some(e) = &g.error {
        return d.child(err_text(e.clone())).child(again(name, dest, cx));
    }
    if let Some(t) = &g.view.trouble {
        return d.child(trouble(v, name, dest, t, true, cx));
    }
    let Some(check) = &g.view.check else {
        return d;
    };
    d.child(todo_rows(name, dest, check, true, cx))
        .child(next(name, dest, check, cx))
}

fn small(
    kind: BtnKind,
    id: String,
    label: &'static str,
    cx: &mut Context<MainView>,
    f: impl Fn(&mut MainView, &mut Window, &mut Context<MainView>) + 'static,
) -> gpui::Stateful<Div> {
    button_sm(kind)
        .id(SharedString::from(id))
        .flex_none()
        .cursor_pointer()
        .when(kind == BtnKind::Ghost, |d| {
            d.hover(|d| d.bg(mellifer_ui::hover()))
        })
        .when(kind == BtnKind::Default, |d| {
            d.hover(|d| d.border_color(c(BORDER_HOLD)))
        })
        .child(label)
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| f(this, window, cx)))
}

fn again(name: &str, dest: &str, cx: &mut Context<MainView>) -> Div {
    let (n, d) = (name.to_string(), dest.to_string());
    div().flex().child(small(
        BtnKind::Default,
        format!("bx-again-{name}"),
        "Try again",
        cx,
        move |this, _, cx| start(this, Some(&n), &d, cx),
    ))
}

/// Done with the form or the steps in the card.
fn finish(v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>) {
    v.pages.boxes.going = None;
    close_forms(v, window, cx);
}

/// The buttons under a check that went through.
fn next(name: &str, dest: &str, check: &BoxCheck, cx: &mut Context<MainView>) -> Div {
    let ready = check.ready();
    let (n1, n2, n3) = (name.to_string(), name.to_string(), name.to_string());
    let (d2, d3) = (dest.to_string(), dest.to_string());
    div()
        .flex()
        .gap(px(8.))
        .when(ready, |r| {
            r.child(small(
                BtnKind::Primary,
                format!("bx-next-folder-{name}"),
                "Open a folder on it",
                cx,
                move |this, window, cx| {
                    finish(this, window, cx);
                    this.open_folder(Some(n1.clone()), None, window, cx);
                },
            ))
        })
        .child(small(
            if ready {
                BtnKind::Default
            } else {
                BtnKind::Primary
            },
            format!("bx-next-again-{name}"),
            "Check again",
            cx,
            move |this, _, cx| start(this, Some(&n3), &d3, cx),
        ))
        .child(small(
            BtnKind::Default,
            format!("bx-next-term-{name}"),
            "Terminal",
            cx,
            move |this, window, cx| {
                finish(this, window, cx);
                crate::tabs::open_box_terminal(this, &n2, &d2, cx);
            },
        ))
        .child(small(
            BtnKind::Ghost,
            format!("bx-next-done-{name}"),
            "Done",
            cx,
            finish,
        ))
}

/// A command the user runs themselves, with Copy.
fn command_row(id: String, cmd: &str, cx: &mut Context<MainView>) -> Div {
    let copied = cmd.to_string();
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .min_w_0()
                .px(px(10.))
                .py(px(5.))
                .rounded(rd(8.))
                .bg(c(WELL))
                .border_1()
                .border_color(c(LINE2))
                .child(mono_text(cmd.to_string(), 13., INK2)),
        )
        .child(small(BtnKind::Ghost, id, "Copy", cx, move |this, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
            toast::push(this, "Copied");
            cx.notify();
        }))
}

/// Why ssh didn't work, and the one thing that fixes it. `here` is right after
/// a check: a host key can only be trusted while it is on screen.
pub(super) fn trouble(
    v: &MainView,
    name: &str,
    dest: &str,
    t: &Trouble,
    here: bool,
    cx: &mut Context<MainView>,
) -> Div {
    let trusting = v.busy(&tag("trust", name));
    let print = t
        .fingerprint
        .clone()
        .filter(|_| here && t.fix == Fix::Trust);
    // Trusting it is what tries again.
    let first = print.is_some();
    let (n, d) = (name.to_string(), dest.to_string());
    let mut buttons = div().flex().gap(px(8.));
    match (t.fix, print.clone()) {
        (Fix::Trust, Some(print)) => {
            buttons = buttons.child(
                small(
                    BtnKind::Primary,
                    format!("bx-trust-{name}"),
                    if trusting { "Adding it…" } else { "Trust it" },
                    cx,
                    move |this, _, cx| trust(this, &n, &d, &print, cx),
                )
                .when(trusting, |b| b.opacity(0.6)),
            );
        }
        (Fix::SignIn, _) => {
            buttons = buttons.child(small(
                BtnKind::Primary,
                format!("bx-signin-{name}"),
                "Open a terminal",
                cx,
                move |this, _, cx| crate::tabs::open_box_terminal(this, &n, &d, cx),
            ));
        }
        _ => {}
    }
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(text(t.title.clone(), 13., INK).font_weight(FontWeight::MEDIUM))
                .child(text(t.text.clone(), 13., MUTE).max_w(px(WIDE))),
        )
        .children(print.map(|p| {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(text("Fingerprint", 12., DIM))
                .child(mono_text(p, 13., INK))
        }))
        .children(
            t.command
                .as_ref()
                .map(|cmd| command_row(format!("bx-fix-copy-{name}"), cmd, cx)),
        )
        .child(buttons.when(!first, |d| d.child(again(name, dest, cx))))
}

/// Add the key on screen to the user's known_hosts, then go on.
fn trust(v: &mut MainView, name: &str, dest: &str, print: &str, cx: &mut Context<MainView>) {
    let key = tag("trust", name);
    if v.busy(&key) {
        return;
    }
    let (n, d) = (name.to_string(), dest.to_string());
    v.act_then(
        method::BOX_TRUST,
        json!({"name": name, "fingerprint": print}),
        &key,
        None,
        move |this, _, _, cx| start(this, Some(&n), &d, cx),
        cx,
    );
}

/// What is still missing on the box, each with the button that does it. With
/// `all` also what the box can do without.
pub(super) fn todo_rows(
    name: &str,
    dest: &str,
    check: &BoxCheck,
    all: bool,
    cx: &mut Context<MainView>,
) -> Div {
    let todos = check.todos();
    let rows = todos.into_iter().filter(|t| all || !t.optional);
    let rows = rows.enumerate().map(|(ix, t)| {
        let (n, d) = (name.to_string(), dest.to_string());
        let does = t.command.is_some();
        div()
            .min_h(px(28.))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .size(px(16.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("info", 13., if t.optional { DIM } else { INK })),
            )
            .child(text(t.title.clone(), 13., if t.optional { MUTE } else { INK }).flex_none())
            .child(clip(text(t.text.clone(), 13., DIM)).flex_1())
            .when(does, |r| {
                r.child(small(
                    BtnKind::Default,
                    format!("bx-todo-{name}-{ix}-{all}"),
                    t.button,
                    cx,
                    move |this, _, cx| type_on_box(this, &n, &d, &t, cx),
                ))
            })
    });
    div()
        .max_w(px(WIDE))
        .flex()
        .flex_col()
        .gap(px(4.))
        .children(rows)
}

// ------------------------------------------------- typing in a terminal

/// Whether a shell waits for a command after `line`, the text left of the
/// cursor. A question or a running program must not get one typed into it.
fn is_prompt(line: &str) -> bool {
    let l = line.trim_end();
    l.ends_with(['$', '%', '#', '>', '❯', '➜', 'λ', '»', '›'])
        || (l.starts_with(['❯', '➜', 'λ']) && !l.ends_with([':', '?']))
}

/// Open a terminal on the box and type the command of `t` once its shell is
/// there. Only what `t` says to run is run; the user presses Enter on the rest.
fn type_on_box(v: &mut MainView, name: &str, dest: &str, t: &Todo, cx: &mut Context<MainView>) {
    let Some(cmd) = t.command.clone() else { return };
    let run = t.run;
    crate::tabs::open_box_terminal(v, name, dest, cx);
    let key = tag("box", name);
    cx.spawn(async move |this, cx| {
        let start = Instant::now();
        let mut last = String::new();
        while start.elapsed() < PROMPT {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let done = this.update(cx, |this, _| {
                let Some(p) = this.stabs.terms.get(&key) else {
                    // It couldn't start: the tab says why.
                    return this.stabs.terms.errors.contains_key(&key);
                };
                if p.exited() {
                    return true;
                }
                let line = p.before_cursor();
                // Still the same as a moment ago: the prompt is finished.
                let ready = is_prompt(&line) && line == last;
                last = line;
                if ready {
                    p.write(cmd.as_bytes());
                    if run {
                        p.write(b"\r");
                    }
                }
                ready
            });
            if !matches!(done, Ok(false)) {
                return;
            }
        }
        let _ = this.update(cx, |this, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(cmd));
            toast::push(
                this,
                "The command is copied. Paste it when the terminal is ready",
            );
            cx.notify();
        });
    })
    .detach();
    cx.notify();
}

/// From the palette: the boxes page with the check of `destination`.
pub(crate) fn go(v: &mut MainView, destination: &str, cx: &mut Context<MainView>) {
    v.go(Page::Boxes, cx);
    v.pages.boxes.going = None;
    start(v, None, destination, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_short() {
        assert_eq!(took(80), "80 ms");
        assert_eq!(took(1449), "1.4 s");
    }

    #[test]
    fn only_a_prompt_gets_a_command() {
        for yes in [
            "alek@gpu:~$ ",
            "gpu% ",
            "[root@box ~]# ",
            "PS1> ",
            "➜  ~ ",
            "❯ ",
        ] {
            assert!(is_prompt(yes), "{yes:?}");
        }
        for no in [
            "",
            "alek@gpu's password: ",
            "Enter passphrase for key '/k/id': ",
            "Are you sure you want to continue connecting (yes/no/[fingerprint])? ",
            "--- Type one of the keys in parentheses --- ",
            "Installing 40",
        ] {
            assert!(!is_prompt(no), "{no:?}");
        }
    }

    #[test]
    fn hosts_come_with_the_model() {
        let mut m = Model::default();
        assert_eq!(hosts(&m), None);
        m.replies.insert(T_HOSTS.into(), Reply::Pending);
        assert_eq!(hosts(&m), None);
        let ok = json!([{"name": "gpu-box", "user": "alek", "address": "10.0.0.5"}]);
        m.replies.insert(T_HOSTS.into(), Reply::Ok(ok));
        assert_eq!(hosts(&m).unwrap()[0].at(), "alek@10.0.0.5");
        // An older background service doesn't know the question.
        m.replies.insert(T_HOSTS.into(), Reply::Err("x".into()));
        assert_eq!(hosts(&m), Some(vec![]));
    }
}
