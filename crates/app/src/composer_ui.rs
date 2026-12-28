//! Drawing the message box (`composer.rs`): attachments, the `@` and `/`
//! list, waiting messages and the model menu. The box and the menu follow
//! `.cbox`, `.fchip` and `.mpop` in docs/prototype.html.

use std::path::Path;

use gpui::{
    Anchor, AnyElement, BoxShadow, ClickEvent, Context, Div, InteractiveElement, IntoElement,
    MouseButton, ObjectFit, ParentElement, StatefulInteractiveElement, Styled, StyledImage,
    anchored, deferred, div, img, point, prelude::FluentBuilder,
};
use gpui_component::Sizable;
use gpui_component::input::{
    Enter, Escape, IndentInline, MoveDown, MoveUp, OutdentInline, Textarea,
};
use mellifer_core::session::{ChatMode, ChatOptions};
use mellifer_core::{Agent, SessionKind};
use mellifer_ui::{c, ca, color::*, icon, mono, mono_text, px, rd, sans, text, ts};

use crate::composer::{PICKER, Target};
use crate::context;
use crate::inspect::{catcher, floating};
use crate::projects::agent_label;
use crate::view::{MainView, agent_chip, tip};

/// "xhigh" as people say it.
pub(crate) fn effort_label(e: &str) -> String {
    match e {
        "xhigh" => "Extra high".into(),
        _ => {
            let mut c = e.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    }
}

/// What the message box's first button says: agent, model, effort.
pub fn model_label(kind: SessionKind, o: &ChatOptions, name: Option<&str>) -> String {
    let mut s = agent_label(kind).to_string();
    if let Some(m) = &o.model {
        // "Claude · Claude Opus" says it twice.
        let m = name.unwrap_or(m);
        let m = m.strip_prefix("Claude ").unwrap_or(m);
        s.push_str(&format!(" · {m}"));
    }
    if let Some(e) = &o.effort {
        s.push_str(&format!(" · {}", effort_label(e)));
    }
    s
}

pub(crate) fn popup_shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: mellifer_ui::shade(0.6),
        offset: point(px(0.), px(18.)),
        blur_radius: px(50.),
        spread_radius: px(0.),
        inset: false,
    }]
}

fn small_x(size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(c(LINE2)))
        .child(icon("close", 9., MUTE))
}

/// The images and files of a sent message, over its text.
pub fn sent_files(paths: &[String]) -> Div {
    let row = div().flex().flex_wrap().justify_end().gap(px(8.));
    row.children(paths.iter().map(|p| {
        let path = Path::new(p);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if crate::composer::is_image(path) {
            let gone = name.clone();
            img(path.to_path_buf())
                .max_w(px(260.))
                .h(px(150.))
                .rounded(rd(12.))
                .object_fit(ObjectFit::Contain)
                .with_fallback(move || chip(gone.clone()).into_any_element())
                .into_any_element()
        } else {
            chip(name).into_any_element()
        }
    }))
}

/// `.fchip`
fn chip(name: String) -> Div {
    div()
        .h(px(26.))
        .px(px(8.))
        .rounded(rd(7.))
        .bg(c(WELL))
        .border_1()
        .border_color(c(LINE2))
        .flex()
        .items_center()
        .gap(px(7.))
        .child(icon("file", 12., MUTE))
        .child(
            mono_text(name, 12.5, INK2)
                .max_w(px(260.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis(),
        )
}

impl MainView {
    /// The text box with its keys. The list's keys come first, so they are
    /// taken before the box moves its cursor.
    pub(crate) fn composer_text(&self, cx: &mut Context<Self>) -> Div {
        let view = cx.entity().downgrade();
        div()
            .mx(px(-4.))
            .capture_action(cx.listener(|this, a: &Enter, window, cx| {
                if this.key_enter(a.shift, a.secondary, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                if this.key_move(true, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                if this.key_move(false, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                this.key_tab(window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &OutdentInline, _, cx| {
                this.toggle_mode(cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                let empty = this.input.read(cx).value().is_empty();
                let working = this.chat_target().filter(|t| t.working);
                if this.key_escape(cx) {
                    cx.stop_propagation();
                } else if empty
                    && this.pages.menu.is_none()
                    && let Some(id) = working.and_then(|t| t.chat)
                {
                    this.stop_chat(id, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                Textarea::new(&self.input)
                    .appearance(false)
                    // The least padding of its own; the margin takes that back.
                    .xsmall()
                    .p_0()
                    .text_size(ts(15.))
                    .line_height(ts(24.))
                    .font_family(sans())
                    .on_paste(move |item, window, cx| {
                        view.update(cx, |this, cx| this.paste(item, window, cx))
                            .unwrap_or(false)
                    }),
            )
    }

    /// What goes with the message.
    pub(crate) fn composer_files(&self, cx: &mut Context<Self>) -> Option<Div> {
        let coming = crate::transfers::for_message(self, cx);
        if self.comp.files.is_empty() && self.comp.reading == 0 && coming.is_empty() {
            return None;
        }
        let mut row = div().flex().flex_wrap().items_end().gap(px(8.));
        for (ix, f) in self.comp.files.iter().enumerate() {
            let remove = cx.listener(move |this, _: &ClickEvent, _, cx| {
                if ix < this.comp.files.len() {
                    this.comp.files.remove(ix);
                }
                cx.stop_propagation();
                cx.notify();
            });
            row = row.child(if f.image {
                let thumb = img(f.path.clone())
                    .size(px(56.))
                    .rounded(rd(9.))
                    .object_fit(ObjectFit::Cover);
                div()
                    .relative()
                    .size(px(58.))
                    .rounded(rd(10.))
                    .border_1()
                    .border_color(c(LINE2))
                    .child(thumb)
                    .child(
                        small_x(18.)
                            .id(("unattach", ix))
                            .absolute()
                            .top(px(3.))
                            .right(px(3.))
                            .bg(c(WELL))
                            .on_click(remove),
                    )
                    .into_any_element()
            } else {
                chip(f.name.clone())
                    .child(small_x(16.).id(("unattach", ix)).on_click(remove))
                    .into_any_element()
            });
        }
        row = row.children(coming);
        if self.comp.reading > 0 {
            row = row.child(text("Reading…", 12.5, DIM));
        }
        Some(row)
    }

    /// Messages waiting for the answer to end, over the box.
    pub(crate) fn composer_waiting(&self, cx: &mut Context<Self>) -> Option<Div> {
        let waiting = self.waiting();
        if waiting.is_empty() {
            return None;
        }
        let mut list = div()
            .w_full()
            .max_w(crate::looks::chat_width())
            .mx_auto()
            .mb(px(8.))
            .flex()
            .flex_col()
            .gap(px(4.));
        for w in waiting {
            let n = w.n;
            let files = w.message.attachments.len();
            let mut line = w.message.text.lines().next().unwrap_or("").to_string();
            if files > 0 {
                let s = if files == 1 { "" } else { "s" };
                line = format!("{line} [{files} file{s}]").trim().to_string();
            }
            let act = |id: &'static str, label: &'static str| {
                text(label, 12.5, MUTE)
                    .id((id, n as usize))
                    .flex_none()
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(rd(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(mellifer_ui::hover()))
            };
            list = list.child(
                div()
                    .h(px(34.))
                    .pl(px(14.))
                    .pr(px(8.))
                    .rounded(rd(10.))
                    .border_1()
                    .border_color(c(LINE))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(text("Next", 12.5, DIM).flex_none())
                    .child(
                        text(line, 13.5, INK2)
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis(),
                    )
                    .child(
                        act("wait-now", "Send now")
                            .tooltip(tip("Stop the answer and send this"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.send_waiting_now(n, cx);
                            })),
                    )
                    .child(
                        act("wait-edit", "Edit")
                            .tooltip(tip("Take it back into the box"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.take_back(n, cx);
                            })),
                    ),
            );
        }
        Some(list)
    }

    /// "Asks first" is set and can't be had here: what happens instead.
    pub(crate) fn composer_mode_reason(&self) -> Option<Div> {
        let why = self.mode_reason()?;
        Some(
            div()
                .w_full()
                .max_w(crate::looks::chat_width())
                .mx_auto()
                .mb(px(8.))
                .px(px(14.))
                .py(px(8.))
                .rounded(rd(10.))
                .border_1()
                .border_color(c(LINE))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon("shield", 13., INK2))
                .child(
                    text(format!("{why} It only plans."), 13.5, INK2)
                        .flex_1()
                        .min_w_0(),
                ),
        )
    }

    /// What the agent left running goes on after its answer.
    pub(crate) fn composer_left(&self, cx: &mut Context<Self>) -> Option<Div> {
        let left = &self.model.session.as_ref()?.left;
        let t = self.chat_target()?;
        let id = t.chat.filter(|_| !left.is_empty())?;
        let line = format!("Still running: {}", left.join(", "));
        let stop = text("Stop", 12.5, INK)
            .id("left-stop")
            .flex_none()
            .px(px(7.))
            .py(px(2.))
            .rounded(rd(6.))
            .cursor_pointer()
            .hover(|s| s.bg(mellifer_ui::hover()))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.stop_chat(id, cx);
            }));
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
                .gap(px(8.))
                .child(icon("terminal", 13., INK2))
                .child(
                    text(line.clone(), 13.5, INK2)
                        .id("left-line")
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .tooltip(tip(line)),
                )
                // While it answers, stopping it is what the button in the box does.
                .children((!t.working).then_some(stop)),
        )
    }

    /// The usage limit is used up: when the chat goes on, and what else the
    /// user can do.
    pub(crate) fn composer_limit(&self, cx: &mut Context<Self>) -> Option<Div> {
        let at = self.model.session.as_ref()?.resumes_at?;
        let t = self.chat_target()?;
        let id = t.chat?;
        // Whoever else is here and was used last. Nobody: then only waiting.
        let (on, _) = self.agents_here();
        let others = on.iter().filter(|a| a.agent.can.chat);
        let other = others.map(|a| SessionKind::from(a.agent.id));
        let other = other.into_iter().find(|k| *k != t.kind);
        let when = jiff::Timestamp::from_second(at)
            .ok()?
            .to_zoned(jiff::tz::TimeZone::system());
        let when = if when.date() == jiff::Zoned::now().date() {
            when.strftime("%H:%M")
        } else {
            when.strftime("%a %H:%M")
        };
        let act = |id: &'static str, label: String, ink: u32| {
            text(label, 12.5, ink)
                .id(id)
                .flex_none()
                .px(px(7.))
                .py(px(2.))
                .rounded(rd(6.))
                .cursor_pointer()
                .hover(|s| s.bg(mellifer_ui::hover()))
        };
        let name = crate::projects::agent_label;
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
                    text(
                        format!(
                            "{}'s limit is used up. Goes on by itself at {when}",
                            name(t.kind)
                        ),
                        13.5,
                        INK2,
                    )
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis(),
                )
                .children(other.map(|other| {
                    act(
                        "limit-other",
                        format!("Go on with {} now", name(other)),
                        INK,
                    )
                    .tooltip(tip("It gets the conversation so far"))
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.go_on_with(id, other, cx);
                        },
                    ))
                }))
                .child(
                    act("limit-off", "Don't wait".into(), MUTE).on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            this.stop_chat(id, cx);
                        },
                    )),
                ),
        )
    }

    /// The `@` and `/` list, right above the box.
    pub(crate) fn composer_choices(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, choices) = self.choices(cx)?;
        const ROWS: usize = 8;
        let sel = self.comp.sel.min(choices.len() - 1);
        // The rows around the selected one.
        let from = (sel + 1).saturating_sub(ROWS);
        let mut list = div()
            .w(px(520.))
            .p(px(5.))
            .rounded(rd(12.))
            .border_1()
            .border_color(c(LINE2))
            .bg(c(POP))
            .shadow(popup_shadow())
            .occlude()
            .flex()
            .flex_col();
        for (ix, ch) in choices.into_iter().enumerate().skip(from).take(ROWS) {
            list = list.child(
                div()
                    .id(("choice", ix))
                    .h(px(32.))
                    .px(px(10.))
                    .rounded(rd(8.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .cursor_pointer()
                    .when(ix == sel, |d| d.bg(mellifer_ui::selected()))
                    .when(ix != sel, |d| d.hover(|s| s.bg(c(RAI))))
                    .child(
                        mono_text(ch.label, 13., INK)
                            .flex_none()
                            .max_w(px(280.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis(),
                    )
                    .child(
                        text(ch.about, 12.5, DIM)
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis(),
                    )
                    // Before the box sees the press and moves the cursor.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.pick_choice(ix, window, cx);
                            window.prevent_default();
                            cx.stop_propagation();
                        }),
                    ),
            );
        }
        let list = deferred(
            anchored()
                .anchor(Anchor::BottomLeft)
                .snap_to_window_with_margin(px(8.))
                .child(list),
        )
        .with_priority(2);
        Some(
            div()
                .absolute()
                .top(px(-8.))
                .left(px(0.))
                .child(list)
                .into_any_element(),
        )
    }

    /// The buttons under the text: agent and model, and the mode.
    pub(crate) fn composer_chat_buttons(
        &self,
        t: &Target,
        mbtn: impl Fn(Div) -> Div,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let open = self.pages.menu.as_deref() == Some(PICKER);
        let both = self.comp.both && t.chat.is_none();
        let label = if both {
            "Claude + Codex".to_string()
        } else {
            let name = self.offers(t.kind).and_then(|o| {
                let m = t.options.model.as_ref()?;
                Some(o.models.iter().find(|x| x.id == *m)?.name.as_str())
            });
            model_label(t.kind, &t.options, name)
        };
        let mut model = mbtn(div().pl(px(6.)).pr(px(10.)))
            .when(both, |d| {
                d.child(agent_chip(Agent::Claude))
                    .child(agent_chip(Agent::Codex))
            })
            .when(!both, |d| d.children(t.kind.agent().map(agent_chip)))
            .child(
                text(label, 13., INK2)
                    .max_w(px(260.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis(),
            )
            .child(icon("chevron-up", 10., INK2))
            .id("model-button")
            .relative()
            .cursor_pointer()
            .when(open, |d| d.bg(mellifer_ui::selected()))
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.toggle_picker(window, cx)),
            );
        if open {
            model = model.child(catcher(cx)).child(self.picker(t, cx));
        }
        let now = if both { ChatMode::Plan } else { t.options.mode };
        let set = now != ChatMode::Edit;
        let ink = if set { SAGE } else { INK2 };
        let opened = !both && self.pages.menu.as_deref() == Some(MODES);
        let mut mode = mbtn(div().px(px(10.)))
            .child(icon(mode_icon(now), 13., ink))
            .child(text(now.name(), 13., ink))
            .when(!both, |d| d.child(icon("chevron-up", 10., ink)))
            .when(set, |d| d.bg(c(SAGEB)))
            .when(opened && !set, |d| d.bg(mellifer_ui::selected()))
            .id("mode-button")
            .relative()
            .when(!opened, |d| {
                d.tooltip(tip(match both {
                    true => "Two agents in one folder only read",
                    false => "What it may do (Shift+Tab for the next)",
                }))
            });
        if !both {
            mode = mode
                .cursor_pointer()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    let items = mode_items(this);
                    context::toggle(this, MODES.into(), items, cx);
                }));
        }
        if opened {
            let menu = floating(self, gpui::Anchor::BottomLeft, 340., cx);
            mode = mode
                .child(catcher(cx))
                .child(div().absolute().top(px(-6.)).left(px(0.)).child(menu));
        }
        let mut out = vec![model.into_any_element()];
        // One with a single mode has nothing to choose.
        if both || set || self.modes(t.kind).len() > 1 {
            out.push(mode.into_any_element());
        }
        out.extend(self.composer_place(t, mbtn, cx));
        out
    }

    /// `.dropz`: shown over the conversation while files are dragged in.
    pub(crate) fn drop_zone(&self) -> Div {
        div()
            .absolute()
            .inset(px(10.))
            .invisible()
            .group_drag_over::<gpui::ExternalPaths>("feed-drop", |s| s.visible())
            .border_2()
            .border_dashed()
            .border_color(c(DOT_PAUSED))
            .rounded(rd(16.))
            .bg(ca(BG, 0.85))
            .flex()
            .items_center()
            .justify_center()
            .font_family(mono())
            .child(text("Drop files to attach them to your message", 16., INK2))
    }
}

/// The menu of what the agent may do.
const MODES: &str = "chat-mode";

fn mode_icon(m: ChatMode) -> &'static str {
    match m {
        ChatMode::Edit => "pencil",
        ChatMode::Ask => "shield",
        ChatMode::Plan => "search",
    }
}

fn mode_items(v: &MainView) -> Vec<context::Item> {
    let Some(t) = v.chat_target() else {
        return Vec::new();
    };
    let one = |m: ChatMode| {
        context::item(m.name(), move |v, _, cx| v.set_mode(m, cx))
            .icon(mode_icon(m))
            .note(m.about(t.kind))
            .picked(m == t.options.mode)
    };
    v.modes(t.kind).into_iter().map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_button_says_what_runs() {
        let mut o = ChatOptions::default();
        assert_eq!(model_label(SessionKind::Claude, &o, None), "Claude");
        o.model = Some("opus".into());
        o.effort = Some("xhigh".into());
        assert_eq!(
            model_label(SessionKind::Claude, &o, Some("Claude Opus")),
            "Claude · Opus · Extra high"
        );
        o.effort = None;
        assert_eq!(model_label(SessionKind::Codex, &o, None), "Codex · opus");
    }
}
