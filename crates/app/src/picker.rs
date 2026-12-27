//! The message box's menu: who answers, with which model and effort. It
//! follows `.mpop` in docs/prototype.html: agents on the left, what the
//! picked one offers on the right. With many agents it is a list to type in.

use gpui::{
    Anchor, AnyElement, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, anchored, deferred,
    div, prelude::FluentBuilder,
};
use gpui_component::input::{Escape, MoveDown, MoveUp};
use mellifer_core::session::ChatOptions;
use mellifer_core::{Agent, SessionKind};
use mellifer_protocol::agents::{AgentHere, How};
use mellifer_ui::{
    BtnKind, button_sm, c, color::*, icon, mono_text, motion, px, rd, sans, text, ts,
};

use crate::agents::{found, missing, ready};
use crate::composer::{PICKER, Target};
use crate::composer_ui::{effort_label, popup_shadow};
use crate::projects::agent_label;
use crate::view::{MainView, agent_chip, clipped, tip};

/// More agents than this are looked for by typing.
const MANY: usize = 5;

/// Whom the menu lists: those that work here, then the others once they are
/// asked for. A search looks through both.
fn listed(
    on: Vec<AgentHere>,
    off: Vec<AgentHere>,
    q: &str,
    more: bool,
) -> (Vec<AgentHere>, Vec<AgentHere>) {
    let hits = |v: Vec<AgentHere>| {
        let mut all: Vec<_> = v.into_iter().filter(|a| found(a, q)).collect();
        // Its own name before its maker's: "goo" is Goose, then Google's.
        all.sort_by_key(|a| !named(a, q));
        all
    };
    let off = if more || !q.trim().is_empty() {
        hits(off)
    } else {
        Vec::new()
    };
    (hits(on), off)
}

/// A word of its name begins with `q`.
fn named(a: &AgentHere, q: &str) -> bool {
    let q = q.trim().to_lowercase();
    let name = a.agent.name.to_lowercase();
    name.starts_with(&q) || name.split_whitespace().any(|w| w.starts_with(&q))
}

/// The box to type in is there: not for two.
fn searches(on: &[AgentHere], more: bool) -> bool {
    more || on.len() > MANY
}

impl MainView {
    pub(crate) fn toggle_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.pages.menu.as_deref() == Some(PICKER);
        if open {
            self.close_picker(window, cx);
            return;
        }
        let Some(t) = self.chat_target() else { return };
        self.pages.menu = Some(PICKER.into());
        self.comp.shown = Some(t.kind);
        self.agents.sel = 0;
        self.agents.more = false;
        self.inputs
            .agent_find
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.ask_agents(Some(t.project), false, cx);
        self.fetch_offers(t.kind, cx);
        if searches(&self.agents_here().0, false) {
            self.focus_agent_find(window, cx);
        }
        cx.notify();
    }

    /// List also those that aren't here.
    pub(crate) fn show_more(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.agents.more = true;
        self.focus_agent_find(window, cx);
        cx.notify();
    }

    fn focus_agent_find(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.inputs
            .agent_find
            .update(cx, |s, cx| s.focus(window, cx));
    }

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pages.menu = None;
        self.focus_input(window, cx);
        cx.notify();
    }

    fn picker_rows(&self, cx: &gpui::App) -> (Vec<AgentHere>, Vec<AgentHere>) {
        let (on, off) = self.agents_here();
        let q = self.inputs.agent_find.read(cx).value().to_string();
        listed(on, off, &q, self.agents.more)
    }

    /// ↑ and ↓ while the box to type in has the keyboard.
    fn picker_step(&mut self, up: bool, cx: &mut Context<Self>) {
        let (on, off) = self.picker_rows(cx);
        let n = on.len() + off.len();
        if n > 0 {
            let at = self.agents.sel.min(n - 1);
            self.agents.sel = (at + if up { n - 1 } else { 1 }) % n;
            let a = on.iter().chain(&off).nth(self.agents.sel);
            self.comp.shown = a.map(|a| a.agent.id.into());
        }
        cx.notify();
    }

    /// The box to type in changed: what fits best is shown on the right.
    pub(crate) fn picker_typed(&mut self, cx: &mut Context<Self>) {
        self.agents.sel = 0;
        let typed = !self.inputs.agent_find.read(cx).value().trim().is_empty();
        let (on, off) = self.picker_rows(cx);
        if let Some(a) = on.first().filter(|_| typed) {
            self.fetch_offers(a.agent.id.into(), cx);
        }
        self.comp.shown = match on.first().or(off.first()) {
            Some(a) if typed => Some(a.agent.id.into()),
            _ => self.chat_target().map(|t| t.kind),
        };
        cx.notify();
    }

    /// Enter in the box to type in: go on with the marked agent.
    pub(crate) fn picker_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pages.menu.as_deref() != Some(PICKER) {
            return;
        }
        let (on, off) = self.picker_rows(cx);
        let at = self
            .agents
            .sel
            .min((on.len() + off.len()).saturating_sub(1));
        if let Some(a) = on.get(at) {
            self.go_with(a.agent.id, window, cx);
        } else if let Some(a) = off.get(at - on.len().min(at)) {
            // Not here: say what is missing.
            self.comp.shown = Some(a.agent.id.into());
            cx.notify();
        }
    }

    /// The chat goes on with `a` as it is set up, and the menu closes.
    fn go_with(&mut self, a: Agent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.chat_target() else { return };
        let kind = SessionKind::from(a);
        if !self.can(kind).chat {
            self.open_agent(t.project, a, false, cx);
            return;
        }
        self.comp.both = false;
        let options = self.options_for(&t, kind);
        self.set_options(kind, options, cx);
        self.close_picker(window, cx);
    }

    /// What the chat runs with if `kind` answers next.
    fn options_for(&self, t: &Target, kind: SessionKind) -> ChatOptions {
        if kind == t.kind {
            t.options.clone()
        } else if t.chat.is_none() {
            self.fresh_options(kind)
        } else {
            // The other agent doesn't know this one's models.
            ChatOptions {
                mode: t.options.mode,
                ..Default::default()
            }
        }
    }

    pub(crate) fn picker(&self, t: &Target, cx: &mut Context<Self>) -> Div {
        let left = self.picker_agents(t, cx);
        let right = self.picker_offer(t, cx);
        let pop = div()
            .w(px(600.))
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

    fn picker_agents(&self, t: &Target, cx: &mut Context<Self>) -> Div {
        let shown = self.comp.shown.unwrap_or(t.kind);
        let both = self.comp.both && t.chat.is_none();
        let (on, off) = self.agents_here();
        let find = searches(&on, self.agents.more);
        let hidden = off.len();
        let typed = !self.inputs.agent_find.read(cx).value().trim().is_empty();
        let ask_both = t.chat.is_none() && !typed && self.can_ask_both();
        let (on, off) = self.picker_rows(cx);
        let mut list = div()
            .id("agents")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.));
        let none = on.is_empty() && off.is_empty();
        let sel = self.agents.sel;
        for (ix, a) in on.iter().chain(&off).enumerate() {
            let here = ix < on.len();
            let k = SessionKind::from(a.agent.id);
            if ix == on.len() {
                list = list.child(
                    text("Not here yet", 12., DIM)
                        .px(px(8.))
                        .pt(px(10.))
                        .pb(px(4.)),
                );
            }
            let about = if k == t.kind && !both {
                "In use".to_string()
            } else if here && !a.agent.can.chat {
                "In a terminal".into()
            } else if a.agent.own {
                "Added by you".into()
            } else {
                a.agent.maker.clone()
            };
            let lit = !both && k == shown;
            list = list.child(
                self.picker_row(lit)
                    .id(SharedString::from(format!("agent-{}", a.agent.id)))
                    .when(!here, |d| d.opacity(0.5))
                    .when(find && typed && ix == sel, |d| {
                        d.border_color(c(BORDER_STRONG))
                    })
                    .child(agent_chip(a.agent.id))
                    .child(names(a.agent.name.clone(), about))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.picker_click(k, here, window, cx);
                    })),
            );
        }
        if none {
            list = list.child(text("No agent by that name.", 13., MUTE).p(px(8.)));
        }
        if ask_both {
            list = list.child(
                self.picker_row(both)
                    .id("ask-both")
                    .child(
                        div()
                            .size(px(20.))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .child(icon("split", 14., INK2)),
                    )
                    .child(names("Ask both".into(), "Two answers, no edits".into()))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.comp.both = !this.comp.both;
                        cx.stop_propagation();
                        this.close_picker(window, cx);
                    })),
            );
        }
        if hidden > 0 && !typed && !self.agents.more {
            list = list.child(
                self.picker_row(false)
                    .id("more-agents")
                    .py(px(6.))
                    .child(
                        div()
                            .w(px(20.))
                            .flex()
                            .flex_none()
                            .justify_center()
                            .child(icon("chevron-down", 11., MUTE)),
                    )
                    .child(text(format!("More ({hidden})"), 13., MUTE))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.show_more(window, cx);
                        cx.stop_propagation();
                    })),
            );
        }
        div()
            .w(px(216.))
            .flex_none()
            .h_full()
            .py(px(4.))
            .pr(px(6.))
            .border_r_1()
            .border_color(c(LINE))
            .flex()
            .flex_col()
            .gap(px(4.))
            .when(find, |d| {
                d.child(
                    crate::pages::text_box(self, &self.inputs.agent_find)
                        .h(px(30.))
                        .px(px(9.))
                        .flex_none()
                        .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                            this.picker_step(true, cx);
                            cx.stop_propagation();
                        }))
                        .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                            this.picker_step(false, cx);
                            cx.stop_propagation();
                        }))
                        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                            this.close_picker(window, cx);
                            cx.stop_propagation();
                        })),
                )
            })
            .child(list)
    }

    fn picker_row(&self, on: bool) -> Div {
        div()
            .p(px(7.))
            .rounded(rd(9.))
            .border_1()
            .border_color(gpui::transparent_black())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.))
            .cursor_pointer()
            .when(on, |d| d.bg(mellifer_ui::selected()))
            .when(!on, |d| d.hover(|s| s.bg(c(RAI))))
    }

    fn picker_click(
        &mut self,
        k: SessionKind,
        here: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.comp.shown = Some(k);
        cx.notify();
        let Some(t) = self.chat_target() else { return };
        if !here || !self.can(k).chat {
            return;
        }
        // A new chat takes the one that was clicked. One that is going on is
        // only handed over by the row on the right.
        if t.chat.is_none() {
            self.comp.both = false;
            let options = self.options_for(&t, k);
            self.set_options(k, options, cx);
            let can = self.can(k);
            if can.known && !can.models {
                self.close_picker(window, cx);
                return;
            }
        }
        self.fetch_offers(k, cx);
    }

    /// The right half: what is missing, or the models and the effort.
    fn picker_offer(&self, t: &Target, cx: &mut Context<Self>) -> Div {
        let shown = self.comp.shown.unwrap_or(t.kind);
        let place = self.place_here().to_string();
        let a = shown.agent().and_then(|a| crate::agents::find(a, &place));
        let here = a.as_ref().is_none_or(ready);
        let note = if !here {
            ""
        } else if shown == t.kind {
            "From the next message"
        } else if t.chat.is_some() {
            "Picking one hands the chat over"
        } else {
            ""
        };
        let right = div()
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
                    .gap(px(8.))
                    .child(clipped(
                        text(agent_label(shown), 14., INK).font_weight(FontWeight::SEMIBOLD),
                    ))
                    .child(div().flex_1())
                    .child(text(note, 12.5, MUTE).flex_none()),
            );
        let Some(a) = a else {
            return right.child(self.picker_models(t, shown, cx));
        };
        if !here {
            return right.child(self.how_to_get(&a, &place, Some(t.project), cx));
        }
        if !a.agent.can.chat {
            let (id, project) = (a.agent.id, t.project);
            return right.child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(12.))
                    .child(text("It runs in a terminal in this project.", 13., MUTE))
                    .child(
                        button_sm(BtnKind::Default)
                            .id("agent-terminal")
                            .cursor_pointer()
                            .child("Open it")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.open_agent(project, id, false, cx);
                            })),
                    ),
            );
        }
        right
            .child(self.picker_models(t, shown, cx))
            .children(self.picker_foot(&a, t, cx))
    }

    /// What to know about an agent before using it: no sandbox, and where to
    /// sign in.
    fn picker_foot(&self, a: &AgentHere, t: &Target, cx: &mut Context<Self>) -> Option<AnyElement> {
        let sandbox = (!a.agent.can.sandbox).then_some("No sandbox: it runs with your rights.");
        let sign = a.agent.how == How::Acp && !a.agent.sign_in.is_empty();
        if sandbox.is_none() && !sign {
            return None;
        }
        let (id, project) = (a.agent.id, t.project);
        Some(
            div()
                .flex_none()
                .mt(px(4.))
                .pt(px(8.))
                .pb(px(4.))
                .px(px(10.))
                .border_t_1()
                .border_color(c(LINE))
                .flex()
                .items_center()
                .gap(px(10.))
                .child(text(sandbox.unwrap_or_default(), 12.5, MUTE).flex_1())
                .when(sign, |d| {
                    d.child(
                        text("Sign in", 12.5, INK2)
                            .id("agent-sign-in")
                            .flex_none()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(rd(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(mellifer_ui::hover()))
                            .tooltip(tip("Opens its own sign-in in a terminal"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.open_agent(project, id, true, cx);
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    /// An agent that isn't at `place`: why, and what the user can do. Nothing
    /// here is run by us.
    pub(crate) fn how_to_get(
        &self,
        a: &AgentHere,
        place: &str,
        project: Option<mellifer_core::Id>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut d = div()
            .px(px(10.))
            .py(px(6.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(text(missing(a, place), 13.5, INK2).line_height(ts(20.)));
        let i = &a.agent;
        if !i.install.is_empty() {
            let cmd = i.install.clone();
            let whose = if place.is_empty() {
                "To install it, run this in a terminal:".to_string()
            } else {
                format!("To install it, run this on {place}:")
            };
            d = d.child(text(whose, 13., MUTE)).child(
                div()
                    .id(SharedString::from(format!("copy-install-{}", i.id)))
                    .pl(px(11.))
                    .pr(px(8.))
                    .py(px(8.))
                    .rounded(rd(8.))
                    .bg(c(WELL))
                    .border_1()
                    .border_color(c(LINE2))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .hover(|s| s.border_color(c(BORDER_STRONG)))
                    .tooltip(tip("Copy the command"))
                    .child(
                        mono_text(cmd.clone(), 12.5, INK2)
                            .flex_1()
                            .min_w_0()
                            .line_height(ts(18.)),
                    )
                    .child(icon("copy", 13., MUTE))
                    .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(cmd.clone()));
                        crate::toast::push(v, "Copied");
                        cx.notify();
                    })),
            );
        }
        let mut row = div().flex().items_center().gap(px(8.));
        if i.link.starts_with("https://") {
            let link = i.link.clone();
            row = row.child(
                button_sm(BtnKind::Default)
                    .id(SharedString::from(format!("install-page-{}", i.id)))
                    .cursor_pointer()
                    .tooltip(tip(link.clone()))
                    .child("How to install")
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        cx.open_url(&link);
                    })),
            );
        }
        row = row.child(
            button_sm(BtnKind::Ghost)
                .id(SharedString::from(format!("look-again-{}", i.id)))
                .cursor_pointer()
                .child("Look again")
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    v.ask_agents(project, true, cx);
                })),
        );
        d.child(row).into_any_element()
    }

    fn picker_models(&self, t: &Target, shown: SessionKind, cx: &mut Context<Self>) -> Div {
        let both = self.comp.both && t.chat.is_none();
        let options = self.options_for(t, shown);
        let can = self.can(shown);
        let out = div().flex_1().min_h_0().flex().flex_col();
        let offers = self.offers(shown);
        let mut list = div()
            .id("models")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.));
        let now = options.model.as_deref().unwrap_or("");
        let models = offers.map_or(&[][..], |o| &o.models);
        // A model typed with /model isn't in the list.
        let typed = (!now.is_empty() && models.iter().all(|m| m.id != now))
            .then(|| (now.to_string(), now.to_string(), "Typed by you".to_string()));
        // It is used as it is set up when it has no models to pick.
        let plain = models.is_empty().then(|| {
            let name = agent_label(shown);
            let about = format!("The model picked in {name}");
            (String::new(), "As it is set up".to_string(), about)
        });
        let rows = plain.into_iter().chain(typed).chain(
            models
                .iter()
                .map(|m| (m.id.clone(), m.name.clone(), m.about.clone())),
        );
        for (id, name, about) in rows {
            let sel = shown == t.kind && !both && id == now;
            let mut next = options.clone();
            next.model = Some(id.clone()).filter(|m| !m.is_empty());
            // Not every model has every effort.
            let efforts = models.iter().find(|m| m.id == id).map(|m| &m.efforts);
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
                    .children(shown.agent().map(agent_chip))
                    .child(names(name, about).flex_1())
                    .when(sel, |d| d.child(icon("check", 13., SAGE)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.comp.both = false;
                        this.set_options(shown, next.clone(), cx);
                        cx.stop_propagation();
                        this.close_picker(window, cx);
                    })),
            );
        }
        let out = out.child(list);
        if models.is_empty() {
            let wait = self.busy("offers");
            let name = agent_label(shown);
            let say = if wait {
                Some(format!("Asking {name} for its models…"))
            } else if can.models {
                Some(format!("{name} didn't list its models."))
            } else {
                None
            };
            return out.children(say.map(|s| text(s, 13., MUTE).px(px(10.)).py(px(8.))));
        }
        let efforts = models
            .iter()
            .find(|m| m.id == now)
            .or(models.first())
            .map_or(&[][..], |m| &m.efforts);
        if efforts.is_empty() || shown != t.kind {
            return out;
        }
        out.child(self.effort(shown, &options, efforts, cx))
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

    /// The service asks claude and codex together, so both must be here.
    pub(crate) fn can_ask_both(&self) -> bool {
        let on = crate::agents::able(self.place_here(), |c| c.chat);
        [Agent::Claude, Agent::Codex].iter().all(|a| on.contains(a))
    }
}

/// A name with a line about it.
fn names(name: String, about: String) -> Div {
    div()
        .min_w_0()
        .child(clipped(
            text(name, 14., INK).font_weight(FontWeight::MEDIUM),
        ))
        .when(!about.is_empty(), |d| {
            d.child(clipped(text(about, 12., MUTE)))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::tests::some;

    #[test]
    fn a_search_looks_through_all_and_the_list_doesnt() {
        let (on, off): (Vec<_>, Vec<_>) = some(&["claude", "codex"]).into_iter().partition(ready);
        let n = |q: &str, more| {
            let (a, b) = listed(on.clone(), off.clone(), q, more);
            (a.len(), b.len())
        };
        assert_eq!(n("", false), (2, 0));
        assert_eq!(n("", true), (2, off.len()));
        assert_eq!(n("gemini", false), (0, 1));
        assert_eq!(n("claude", false), (1, 0));
        let goo = listed(on.clone(), off.clone(), "goo", false).1;
        assert_eq!(goo[0].agent.id.as_str(), "goose");
        assert!(goo.len() > 1);
        assert!(!searches(&on, false) && searches(&on, true));
    }
}
