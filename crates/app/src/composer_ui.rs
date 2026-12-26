//! Drawing the message box (`composer.rs`): attachments, the `@` and `/`
//! list, waiting messages and the model menu. The box and the menu follow
//! `.cbox`, `.fchip` and `.mpop` in docs/prototype.html.

use std::path::Path;

use gpui::{
    Anchor, AnyElement, BoxShadow, ClickEvent, Context, Div, FontWeight, InteractiveElement,
    IntoElement, MouseButton, ObjectFit, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, StyledImage, anchored, deferred, div, img, point, prelude::FluentBuilder,
};
use gpui_component::Sizable;
use gpui_component::input::{
    Enter, Escape, IndentInline, MoveDown, MoveUp, OutdentInline, Textarea,
};
use mellifer_core::session::{ChatMode, ChatOptions};
use mellifer_core::{Agent, SessionKind};
use mellifer_ui::{c, ca, color::*, icon, mono, mono_text, motion, px, rd, sans, text, ts};

use crate::composer::{PICKER, Target};
use crate::inspect::catcher;
use crate::projects::agent_label;
use crate::view::{MainView, agent_chip, tip};

fn agent(k: SessionKind) -> Agent {
    if k == SessionKind::Codex {
        Agent::Codex
    } else {
        Agent::Claude
    }
}

/// "xhigh" as people say it.
fn effort_label(e: &str) -> String {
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

fn popup_shadow() -> Vec<BoxShadow> {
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

    /// The usage limit is used up: when the chat goes on, and what else the
    /// user can do.
    pub(crate) fn composer_limit(&self, cx: &mut Context<Self>) -> Option<Div> {
        let at = self.model.session.as_ref()?.resumes_at?;
        let t = self.chat_target()?;
        let id = t.chat?;
        let other = match t.kind {
            SessionKind::Codex => SessionKind::Claude,
            _ => SessionKind::Codex,
        };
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
                .child(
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
                    )),
                )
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
            .child(agent_chip(if both { Agent::Claude } else { agent(t.kind) }))
            .when(both, |d| d.child(agent_chip(Agent::Codex)))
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
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_picker(cx)));
        if open {
            model = model.child(catcher(cx)).child(self.picker(t, cx));
        }
        let plan = both || t.options.mode == ChatMode::Plan;
        let mode = mbtn(div().px(px(10.)))
            .child(icon(
                if plan { "review" } else { "pencil" },
                13.,
                if plan { SAGE } else { INK2 },
            ))
            .child(text(
                if plan { "Plan only" } else { "Can edit" },
                13.,
                if plan { SAGE } else { INK2 },
            ))
            .when(plan, |d| d.bg(c(SAGEB)))
            .id("mode-button")
            .cursor_pointer()
            .tooltip(tip(if both {
                "Two agents in one folder only read"
            } else if plan {
                "Reads and answers, changes nothing (Shift+Tab)"
            } else {
                "Works in the folder (Shift+Tab to only plan)"
            }))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.toggle_mode(cx);
            }));
        vec![model.into_any_element(), mode.into_any_element()]
    }

    /// `.mpop`: agents on the left, the shown agent's models and effort on
    /// the right.
    fn picker(&self, t: &Target, cx: &mut Context<Self>) -> Div {
        let shown = self.comp.shown.unwrap_or(t.kind);
        let both = self.comp.both && t.chat.is_none();
        let mut left = div()
            .w(px(196.))
            .flex_none()
            .py(px(4.))
            .pr(px(6.))
            .border_r_1()
            .border_color(c(LINE))
            .flex()
            .flex_col()
            .gap(px(2.));
        let row = |on: bool| {
            div()
                .p(px(8.))
                .rounded(rd(9.))
                .flex()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .when(on, |d| d.bg(mellifer_ui::selected()))
                .when(!on, |d| d.hover(|s| s.bg(c(RAI))))
        };
        let names = |a: &'static str, b: &'static str| {
            div()
                .child(text(a, 14., INK).font_weight(FontWeight::MEDIUM))
                .child(text(b, 12., MUTE))
        };
        for k in [SessionKind::Claude, SessionKind::Codex] {
            let about = if k == t.kind && !both {
                "In use"
            } else if k == SessionKind::Codex {
                "OpenAI"
            } else {
                "Anthropic"
            };
            left = left.child(
                row(k == shown && !both)
                    .id(agent_label(k))
                    .child(agent_chip(agent(k)))
                    .child(names(agent_label(k), about))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.comp.shown = Some(k);
                        this.comp.both = false;
                        this.fetch_offers(k, cx);
                        cx.stop_propagation();
                        cx.notify();
                    })),
            );
        }
        if t.chat.is_none() {
            left = left.child(
                row(both)
                    .id("ask-both")
                    .child(
                        div()
                            .size(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("split", 14., INK2)),
                    )
                    .child(names("Ask both", "Two answers, no edits"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.comp.both = !this.comp.both;
                        this.pages.menu = None;
                        cx.stop_propagation();
                        cx.notify();
                    })),
            );
        }

        let note = if shown == t.kind {
            "From the next message"
        } else if t.chat.is_some() {
            "Picking one hands the chat over"
        } else {
            ""
        };
        let options = if shown == t.kind {
            t.options.clone()
        } else if t.chat.is_none() {
            self.fresh_options(shown)
        } else {
            // The other agent doesn't know this one's models.
            ChatOptions {
                mode: t.options.mode,
                ..Default::default()
            }
        };
        let mut right = div()
            .flex_1()
            .min_w_0()
            .py(px(4.))
            .pl(px(8.))
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(10.))
                    .pt(px(8.))
                    .pb(px(6.))
                    .flex()
                    .items_baseline()
                    .child(text(agent_label(shown), 14., INK).font_weight(FontWeight::SEMIBOLD))
                    .child(div().flex_1())
                    .child(text(note, 12.5, MUTE)),
            );
        match self.offers(shown) {
            None => {
                let wait = self.busy("offers");
                let t = if wait {
                    format!("Asking {} for its models…", agent_label(shown))
                } else {
                    format!("{} didn't list its models.", agent_label(shown))
                };
                right = right.child(text(t, 13., MUTE).px(px(10.)).py(px(8.)));
            }
            Some(o) => {
                let mut list = div()
                    .id("models")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.));
                let now = options.model.as_deref().unwrap_or("");
                let in_use = |id: &str| shown == t.kind && !both && id == now;
                // A model typed with /model isn't in the list.
                let typed = (!now.is_empty() && o.models.iter().all(|m| m.id != now))
                    .then(|| (now.to_string(), now.to_string(), "Typed by you".to_string()));
                let rows = typed.into_iter().chain(
                    o.models
                        .iter()
                        .map(|m| (m.id.clone(), m.name.clone(), m.about.clone())),
                );
                for (id, name, about) in rows {
                    let sel = in_use(&id);
                    let mut next = options.clone();
                    next.model = Some(id.clone()).filter(|m| !m.is_empty());
                    // Not every model has every effort.
                    let efforts = o.models.iter().find(|m| m.id == id).map(|m| &m.efforts);
                    if let (Some(e), Some(all)) = (&next.effort, efforts)
                        && !all.contains(e)
                    {
                        next.effort = None;
                    }
                    list = list.child(
                        div()
                            .id(SharedString::from(format!("model-{id}")))
                            .flex_none()
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(rd(9.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .cursor_pointer()
                            .when(sel, |d| d.bg(mellifer_ui::selected()))
                            .hover(|s| s.bg(mellifer_ui::hover()))
                            .child(agent_chip(agent(shown)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(text(name, 14., INK).font_weight(FontWeight::MEDIUM))
                                    .child(
                                        text(about, 12.5, MUTE)
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis(),
                                    ),
                            )
                            .when(sel, |d| d.child(icon("check", 13., SAGE)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.comp.both = false;
                                this.set_options(shown, next.clone(), cx);
                                this.pages.menu = None;
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    );
                }
                right = right.child(list);
                let efforts = o
                    .models
                    .iter()
                    .find(|m| m.id == now)
                    .or(o.models.first())
                    .map_or(&[][..], |m| &m.efforts);
                if !efforts.is_empty() && shown == t.kind {
                    right = right.child(self.effort(shown, &options, efforts, cx));
                }
            }
        }

        let pop = div()
            .w(px(580.))
            .h(px(446.))
            .p(px(6.))
            .rounded(rd(14.))
            .border_1()
            .border_color(c(LINE2))
            .bg(c(POP))
            .shadow(popup_shadow())
            .occlude()
            .cursor_default()
            // Presses in the menu are not presses on its button.
            .id("model-pop")
            .on_click(|_, _, cx| cx.stop_propagation())
            .flex()
            .child(left)
            .child(right);
        div().absolute().top(px(-8.)).left(px(-1.)).child(
            deferred(
                anchored()
                    .anchor(Anchor::BottomLeft)
                    .snap_to_window_with_margin(px(8.))
                    .child(motion::pop(pop, "model-pop-in", 10.)),
            )
            .with_priority(2),
        )
    }

    /// `.eff`: a track with a stop for each effort. No effort picked leaves
    /// it to the agent.
    fn effort(
        &self,
        kind: SessionKind,
        options: &ChatOptions,
        efforts: &[String],
        cx: &mut Context<Self>,
    ) -> Div {
        let on = options
            .effort
            .as_ref()
            .and_then(|e| efforts.iter().position(|x| x == e));
        let head = div()
            .flex()
            .items_baseline()
            .gap(px(8.))
            .child(text("Effort", 12.5, MUTE))
            .child(
                text(
                    on.map_or("Default".into(), |i| effort_label(&efforts[i])),
                    14.,
                    INK,
                )
                .font_weight(FontWeight::SEMIBOLD),
            )
            .child(div().flex_1())
            .when(on.is_some(), |d| {
                let mut next = options.clone();
                next.effort = None;
                d.child(
                    text("Use the default", 12.5, MUTE)
                        .id("effort-default")
                        .cursor_pointer()
                        .hover(|s| s.text_color(c(INK)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.set_options(kind, next.clone(), cx);
                            cx.stop_propagation();
                        })),
                )
            });
        let mut track = div().mt(px(10.)).flex();
        for (i, e) in efforts.iter().enumerate() {
            let mut next = options.clone();
            next.effort = Some(e.clone());
            let lit = on.is_some_and(|o| i <= o);
            track = track.child(
                div()
                    .id(("effort", i))
                    .flex_1()
                    .min_w_0()
                    .px(px(1.))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .child(div().h(px(14.)).flex().items_center().child(
                        div().h(px(4.)).w_full().rounded(rd(2.)).bg(c(if lit {
                            INK
                        } else {
                            LINE2
                        })),
                    ))
                    .child(
                        text(effort_label(e), 11.5, if on == Some(i) { INK } else { DIM })
                            .font_family(sans())
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    )
                    .hover(|s| s.opacity(0.8))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_options(kind, next.clone(), cx);
                        cx.stop_propagation();
                    })),
            );
        }
        div()
            .flex_none()
            .mt(px(6.))
            .pt(px(12.))
            .pb(px(6.))
            .px(px(10.))
            .border_t_1()
            .border_color(c(LINE))
            .child(head)
            .child(track)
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
