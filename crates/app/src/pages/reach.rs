//! Settings › When you're away: messages to the user's phone. Setting it up is
//! one step on screen at a time, and every step has one button. What is sent
//! and heard is the background service's (`daemon/src/reach.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, AppContext, ClickEvent, Context, Div, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder,
};
use gpui_component::input::{InputEvent, InputState};
use mellifer_protocol::reach::{
    NTFY, NtfyView, OFF, PAIR, Quiet, ReachView, SET, STATUS, TELEGRAM, TEST, TelegramView, Way,
};
use mellifer_ui::{BtnKind, button, button_sm, color::*, mono_text, px, text, ts};
use serde_json::{Value, json};

use super::phone::qr;
use super::settings::{h2, h3, lead2, offline, scard, srow, srow_with};
use super::{dropdown_owned, text_box, toggle};
use crate::live::Command;
use crate::model::Reply;
use crate::view::MainView;

const T_LOOK: &str = "reach.look";
const DOING: &str = "reach";
/// The user pairs on the phone, so the page looks by itself.
const EVERY: Duration = Duration::from_millis(1000);
const BOTFATHER: &str = "https://t.me/BotFather";
const WEB: &str = "https://web.telegram.org";

#[derive(Default)]
pub struct State {
    /// What the service said last, and when.
    view: RefCell<Option<(ReachView, Instant)>>,
    asked: Cell<Option<Instant>>,
    /// It will be drawn again by itself.
    ticks: Cell<bool>,
    /// The way that is being set up.
    setup: Option<Way>,
    /// The test that was sent last.
    tested: Option<Way>,
}

pub struct Inputs {
    pub key: Entity<InputState>,
    pub server: Entity<InputState>,
    pub token: Entity<InputState>,
}

impl Inputs {
    pub fn new(window: &mut Window, cx: &mut Context<MainView>) -> Inputs {
        let key = cx.new(|cx| InputState::new(window, cx).placeholder("123456789:AAF…"));
        let server = cx.new(|cx| InputState::new(window, cx).default_value("ntfy.sh"));
        let token = cx.new(|cx| InputState::new(window, cx).placeholder("Most need none"));
        cx.subscribe_in(&key, window, |v, _, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                send_key(v, cx);
            }
        })
        .detach();
        for i in [&server, &token] {
            cx.subscribe_in(i, window, |v, _, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    send_ntfy(v, cx);
                }
            })
            .detach();
        }
        Inputs { key, server, token }
    }

    pub fn all(&self) -> impl Iterator<Item = &Entity<InputState>> {
        [&self.key, &self.server, &self.token].into_iter()
    }
}

/// Take what was answered, and ask again when it is time.
fn follow(v: &MainView, cx: &mut Context<MainView>) {
    let st = &v.pages.reach;
    // Nothing else draws the page when only the phone was touched.
    if !st.ticks.replace(true) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(EVERY).await;
            let _ = this.update(cx, |v, cx| {
                v.pages.reach.ticks.set(false);
                cx.notify();
            });
        })
        .detach();
    }
    let reply = v.model.replies.get(T_LOOK);
    if v.busy(DOING) || matches!(reply, Some(Reply::Pending)) {
        return;
    }
    if let Some(Reply::Ok(new)) = reply {
        take(st, new);
    }
    if st.asked.get().is_none_or(|t| t.elapsed() >= EVERY) {
        st.asked.set(Some(Instant::now()));
        v.backend.send(Command::Rpc {
            tag: T_LOOK.into(),
            method: STATUS.into(),
            params: json!({}),
        });
    }
}

fn take(st: &State, new: &Value) {
    let Ok(new) = serde_json::from_value::<ReachView>(new.clone()) else {
        return;
    };
    let mut view = st.view.borrow_mut();
    // The seconds a code has left count from when they were told.
    if view.as_ref().is_none_or(|(old, _)| *old != new) {
        *view = Some((new, Instant::now()));
    }
}

fn act(
    v: &mut MainView,
    method: &'static str,
    params: Value,
    then: impl FnOnce(&mut MainView, &mut Window, &mut Context<MainView>) + 'static,
    cx: &mut Context<MainView>,
) {
    if v.busy(DOING) {
        return;
    }
    // An older answer must not undo what this one says.
    v.model.replies.remove(T_LOOK);
    let go = move |v: &mut MainView, r: &Value, window: &mut Window, cx: &mut Context<_>| {
        take(&v.pages.reach, r);
        then(v, window, cx);
        cx.notify();
    };
    v.act_then(method, params, DOING, None, go, cx);
}

fn send_key(v: &mut MainView, cx: &mut Context<MainView>) {
    let key = v.inputs.reach.key.read(cx).value().trim().to_string();
    if key.is_empty() {
        return;
    }
    let clear = |v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>| {
        v.pages.reach.setup = None;
        let i = v.inputs.reach.key.clone();
        i.update(cx, |s, cx| s.set_value("", window, cx));
    };
    act(v, TELEGRAM, json!({ "key": key }), clear, cx);
}

fn send_ntfy(v: &mut MainView, cx: &mut Context<MainView>) {
    let i = &v.inputs.reach;
    let of = |s: &Entity<InputState>| s.read(cx).value().trim().to_string();
    let p = json!({"server": of(&i.server), "token": of(&i.token)});
    let clear = |v: &mut MainView, window: &mut Window, cx: &mut Context<MainView>| {
        v.pages.reach.setup = None;
        let i = v.inputs.reach.token.clone();
        i.update(cx, |s, cx| s.set_value("", window, cx));
    };
    act(v, NTFY, p, clear, cx);
}

/// A button that does `f`.
fn does(
    id: impl Into<SharedString>,
    b: Div,
    label: &str,
    cx: &mut Context<MainView>,
    f: impl Fn(&mut MainView, &mut Context<MainView>) + 'static,
) -> AnyElement {
    b.id(id.into())
        .flex_none()
        .cursor_pointer()
        .active(|d| d.opacity(0.7))
        .child(label.to_string())
        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
            f(v, cx);
            cx.notify();
        }))
        .into_any_element()
}

/// A button that calls `method`.
fn calls(
    id: &'static str,
    b: Div,
    label: &str,
    method: &'static str,
    params: Value,
    cx: &mut Context<MainView>,
) -> AnyElement {
    does(id, b, label, cx, move |v, cx| {
        act(v, method, params.clone(), |_, _, _| {}, cx);
    })
}

fn switch(id: &'static str, on: bool, to: Value, cx: &mut Context<MainView>) -> AnyElement {
    div()
        .id(id)
        .flex_none()
        .cursor_pointer()
        .child(toggle(on))
        .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
            act(v, SET, to.clone(), |_, _, _| {}, cx);
        }))
        .into_any_element()
}

pub(super) fn section(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let out = div()
        .flex()
        .flex_col()
        .child(h2("When you're away"))
        .child(lead2(
            "Your phone tells you when an agent is done or needs you.",
        ));
    if v.model.live.is_none() {
        return out.child(offline(v, cx));
    }
    follow(v, cx);
    let view = v.pages.reach.view.borrow().clone();
    let Some((r, since)) = view else {
        return match v.model.replies.get(T_LOOK) {
            // A service from before this page.
            Some(Reply::Err(e)) => out.child(text(e.clone(), 13., RED)),
            _ => out,
        };
    };
    let paired = r.telegram.as_ref().is_some_and(|t| t.user.is_some());
    let any = paired || r.ntfy.is_some();
    // One thing at a time: the step, and nothing around it.
    if let Some(t) = r.telegram.as_ref().filter(|_| !paired) {
        return out.child(pair(t, since.elapsed(), cx));
    }
    match v.pages.reach.setup {
        Some(Way::Telegram) if r.telegram.is_none() => return out.child(bot(v, cx)),
        Some(Way::Ntfy) if r.ntfy.is_none() => return out.child(server(v, cx)),
        _ => {}
    }
    let offers = offers(&r, cx);
    out.when_some(r.telegram.as_ref(), |d, t| d.child(telegram(v, t, cx)))
        .when_some(r.ntfy.as_ref(), |d, n| d.child(ntfy(v, n, cx)))
        .when(any, |d| d.child(when(v, &r, cx)))
        .when(any && !offers.is_empty(), |d| d.child(h3("Another way")))
        .when(!offers.is_empty(), |d| d.child(scard(offers)))
        .when(!any, |d| {
            d.child(note(
                "Nothing is sent until you set one up. Both services can read what they carry, \
                 so a message says which project it is and what happened, and not what was said. \
                 No account with Mellifer, and no open port on this computer.",
            ))
        })
}

fn note(t: &str) -> Div {
    text(t.to_string(), 13., MUTE)
        .line_height(ts(20.))
        .mt(px(16.))
}

fn offers(r: &ReachView, cx: &mut Context<MainView>) -> Vec<Div> {
    let mut b = |id: &'static str, kind, w| {
        does(id, button_sm(kind), "Set up", cx, move |v, _| {
            v.pages.reach.setup = Some(w);
        })
    };
    let mut out = Vec::new();
    if r.telegram.is_none() {
        out.push(srow(
            "Telegram",
            Some(
                "You can answer: reply to go on with a chat, tap to allow a command or stop. Takes \
                 about three minutes.",
            ),
            b("reach-telegram", BtnKind::Primary, Way::Telegram),
        ));
    }
    if r.ntfy.is_none() {
        out.push(srow(
            "ntfy",
            Some("Notifications only, through a small free app. No account."),
            b("reach-ntfy", BtnKind::Default, Way::Ntfy),
        ));
    }
    out
}

// ---- setting up ----

fn step(n: usize, title: &str, body: Div) -> Div {
    div()
        .flex()
        .gap(px(14.))
        .py(px(16.))
        .child(
            div()
                .size(px(22.))
                .flex_none()
                .rounded_full()
                .border_1()
                .border_color(mellifer_ui::c(LINE2))
                .flex()
                .items_center()
                .justify_center()
                .child(text(n.to_string(), 12., INK2)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(text(title.to_string(), 14., INK).font_weight(FontWeight::SEMIBOLD))
                .child(body),
        )
}

fn says(t: &str) -> Div {
    text(t.to_string(), 13., INK2).line_height(ts(20.))
}

fn col() -> Div {
    div().flex().flex_col().gap(px(10.))
}

/// A picture to scan beside what to do with it.
fn beside(what: &str, size: f32, side: Div) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(20.))
        .child(qr(what, size))
        .child(side.flex_1().min_w_0())
}

fn opens(id: &'static str, label: &'static str, url: &'static str) -> AnyElement {
    button_sm(BtnKind::Default)
        .id(id)
        .flex_none()
        .cursor_pointer()
        .child(label)
        .on_click(|_: &ClickEvent, _, cx| cx.open_url(url))
        .into_any_element()
}

fn cancel(cx: &mut Context<MainView>) -> AnyElement {
    does(
        "reach-cancel",
        button(BtnKind::Ghost),
        "Cancel",
        cx,
        |v, _| v.pages.reach.setup = None,
    )
}

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(px(8.))
}

fn bot(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let busy = v.busy(DOING);
    let make = col()
        .child(says(
            "Open BotFather in Telegram and send it /newbot. It asks for a name, for example \
             \"My agents\", and for one that ends in bot, for example al_agents_bot.",
        ))
        .child(row().child(opens("reach-father", "Open BotFather", BOTFATHER)));
    let paste = col()
        .child(says(
            "BotFather's last message holds the bot's key, a long line with a colon in it. Copy \
             it and paste it here.",
        ))
        .child(text_box(v, &v.inputs.reach.key))
        .child(
            row()
                .child(does(
                    "reach-key",
                    button(BtnKind::Primary).when(busy, |b| b.opacity(0.6)),
                    if busy {
                        "Asking Telegram…"
                    } else {
                        "Continue"
                    },
                    cx,
                    send_key,
                ))
                .child(cancel(cx)),
        );
    div()
        .flex()
        .flex_col()
        .child(scard(vec![
            step(1, "Make a bot of your own", make),
            step(2, "Paste its key", paste),
        ]))
        .child(
            div()
                .mt(px(16.))
                .flex()
                .items_center()
                .gap(px(16.))
                .child(
                    text(
                        "No Telegram on this computer? Sign in there for a moment.",
                        13.,
                        MUTE,
                    )
                    .flex_1()
                    .min_w_0(),
                )
                .child(opens("reach-web", "Telegram in the browser", WEB)),
        )
}

fn pair(t: &TelegramView, age: Duration, cx: &mut Context<MainView>) -> Div {
    let left = t.code.as_ref().map_or(0, |c| c.left - age.as_secs() as i64);
    let code = t.code.as_ref().filter(|_| left > 0);
    let new = |kind, cx: &mut Context<MainView>| {
        calls("reach-code", button(kind), "New code", PAIR, json!({}), cx)
    };
    let give_up = calls(
        "reach-stop",
        button(BtnKind::Ghost),
        "Cancel",
        OFF,
        json!({"way": Way::Telegram}),
        cx,
    );
    let body = match code {
        Some(c) => {
            let side = col()
                .child(says(
                    "Scan this with your phone's camera. Telegram opens; tap Start there.",
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(text(
                            format!("No camera? Send this to @{}:", t.bot),
                            12.,
                            MUTE,
                        ))
                        .child(mono_text(c.code.clone(), 24., INK).font_weight(FontWeight::MEDIUM)),
                )
                .child(
                    text(
                        format!("Works once, for {}:{:02}", left / 60, left % 60),
                        12.,
                        MUTE,
                    )
                    .font_features(super::tnum()),
                )
                .child(row().child(new(BtnKind::Default, cx)).child(give_up));
            beside(&c.url, 184., side)
        }
        None => col()
            .child(says("The code is too old."))
            .child(row().child(new(BtnKind::Primary, cx)).child(give_up)),
    };
    div()
        .flex()
        .flex_col()
        .child(scard(vec![step(3, "Connect your phone", body)]))
        .children(t.trouble.clone().map(|e| trouble(&e)))
        .child(note(
            "The bot listens to this one Telegram account and to nobody else.",
        ))
}

fn server(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let of = |label: &str, i: &Entity<InputState>| {
        div()
            .flex_1()
            .min_w(px(200.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(text(label.to_string(), 12., MUTE))
            .child(text_box(v, i))
    };
    let i = &v.inputs.reach;
    let body = col()
        .pt(px(16.))
        .pb(px(16.))
        .child(says(
            "Leave this as it is, unless you run an ntfy server of your own.",
        ))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(12.))
                .child(of("Server", &i.server))
                .child(of("Access token", &i.token)),
        )
        .child(
            row()
                .child(does(
                    "reach-server",
                    button(BtnKind::Primary),
                    "Turn on",
                    cx,
                    send_ntfy,
                ))
                .child(cancel(cx)),
        );
    scard(vec![body])
}

// ---- switched on ----

fn trouble(e: &str) -> Div {
    text(e.to_string(), 13., RED)
        .line_height(ts(20.))
        .mt(px(12.))
}

fn test(v: &MainView, w: Way, cx: &mut Context<MainView>) -> AnyElement {
    let label = match v.pages.reach.tested == Some(w) {
        true => "Sent. Once more",
        false => "Send a test",
    };
    let id = format!("reach-test-{}", w.as_str());
    does(id, button_sm(BtnKind::Primary), label, cx, move |v, cx| {
        v.pages.reach.tested = None;
        let done = move |v: &mut MainView, _: &mut Window, _: &mut Context<MainView>| {
            v.pages.reach.tested = Some(w);
        };
        act(v, TEST, json!({ "way": w }), done, cx);
    })
}

fn waiting(n: u32) -> String {
    match n {
        0 => String::new(),
        1 => " One message waits to be sent.".into(),
        n => format!(" {n} messages wait to be sent."),
    }
}

fn telegram(v: &MainView, t: &TelegramView, cx: &mut Context<MainView>) -> Div {
    let who = t.user.clone().unwrap_or_default();
    let about = format!("@{} writes to {who}.{}", t.bot, waiting(t.waiting));
    let off = calls(
        "reach-off-telegram",
        button_sm(BtnKind::Default).text_color(mellifer_ui::c(RED)),
        "Cut it off",
        OFF,
        json!({"way": Way::Telegram}),
        cx,
    );
    div()
        .flex()
        .flex_col()
        .child(h3("Telegram").mt(px(0.)))
        .child(scard(vec![
            srow("On", Some(&about), test(v, Way::Telegram, cx)),
            srow(
                "Send what was said, too",
                Some(
                    "Messages then hold the agents' words, the names of chats and whole commands. \
                     Telegram keeps them and can read them. Lines that look like a password are \
                     left out.",
                ),
                switch(
                    "reach-content-telegram",
                    t.content,
                    json!({"way": Way::Telegram, "content": !t.content}),
                    cx,
                ),
            ),
            srow(
                "Allow commands from there",
                Some(
                    "One at a time, and only one that you were shown whole. Off: you can still say \
                     no.",
                ),
                switch(
                    "reach-commands",
                    t.commands,
                    json!({"commands": !t.commands}),
                    cx,
                ),
            ),
        ]))
        .children(t.trouble.clone().map(|e| trouble(&e)))
        .child(h3("If your phone or the bot's key is stolen"))
        .child(scard(vec![srow_with(
            "Cut it off",
            Some(
                col().gap(px(6.)).pt(px(2.)).children(
                    [
                        "Whoever has your unlocked phone can read these messages, write to \
                             your chats, stop answers, and allow a command once if you left that \
                             on. An agent they write to works on this computer.",
                        "Whoever has only the key can write to you as the bot and see what you \
                             send it. They can't answer for you.",
                        "Then send /revoke to BotFather: it makes the old key useless.",
                        "Not at this computer? End the phone's session in Telegram on another \
                             device, under Settings, Devices.",
                    ]
                    .map(|t| text(t, 12., MUTE).line_height(ts(18.))),
                ),
            ),
            off,
        )]))
}

fn ntfy(v: &MainView, n: &NtfyView, cx: &mut Context<MainView>) -> Div {
    let host = n.server.split("://").last().unwrap_or("").to_string();
    let own = host != "ntfy.sh";
    let plain = n.server.starts_with("http://");
    let link = format!(
        "ntfy://{host}/{}{}",
        n.topic,
        if plain { "?secure=false" } else { "" }
    );
    let side = col()
        .child(says("1. Install the app \"ntfy\" on your phone."))
        .child(says(if own {
            "2. In it, tap +, choose another server, and type these two."
        } else {
            "2. In it, tap + and type this topic. On Android you can scan the code instead."
        }))
        .when(own, |d| d.child(mono_text(n.server.clone(), 13., INK)))
        .child(mono_text(n.topic.clone(), 15., INK).font_weight(FontWeight::MEDIUM));
    let off = calls(
        "reach-off-ntfy",
        button_sm(BtnKind::Default),
        "Turn off",
        OFF,
        json!({"way": Way::Ntfy}),
        cx,
    );
    let about = format!("Through {host}.{}", waiting(n.waiting));
    div()
        .flex()
        .flex_col()
        .child(h3("ntfy"))
        .child(scard(vec![
            srow(
                "On",
                Some(&about),
                row().child(off).child(test(v, Way::Ntfy, cx)),
            ),
            beside(&link, 132., side).py(px(16.)),
            srow(
                "Send what was said, too",
                Some(
                    "Notifications then hold the agents' words, the names of chats and whole \
                     commands. The server can read them. Lines that look like a password are left \
                     out.",
                ),
                switch(
                    "reach-content-ntfy",
                    n.content,
                    json!({"way": Way::Ntfy, "content": !n.content}),
                    cx,
                ),
            ),
        ]))
        .children(n.trouble.clone().map(|e| trouble(&e)))
        .child(note(
            "Whoever knows the topic can read your notifications and send you false ones, but not \
             answer or control an agent. Turn it off and on for a new topic. A tap opens the chat \
             if Settings, Phone is on.",
        ))
}

fn when(v: &MainView, r: &ReachView, cx: &mut Context<MainView>) -> Div {
    let q = r.quiet;
    let hours: Vec<SharedString> = (0..24).map(|h| format!("{h:02}:00").into()).collect();
    let pick = |from: bool| {
        Rc::new(move |v: &mut MainView, h: usize| {
            let h = h as u16 * 60;
            let q = if from {
                Quiet { from: h, ..q }
            } else {
                Quiet { to: h, ..q }
            };
            // A menu can't wait for an answer. This one is read as a look.
            v.backend.send(Command::Rpc {
                tag: T_LOOK.into(),
                method: SET.into(),
                params: json!({ "quiet": q }),
            });
        })
    };
    let mut hour = |id: &'static str, at: u16, from: bool| {
        let on = usize::from(at / 60) % 24;
        dropdown_owned(id, hours.clone(), on, (84., 28.), v, cx, pick(from))
    };
    let (from, to) = (
        hour("reach-from", q.from, true),
        hour("reach-to", q.to, false),
    );
    let quiet = row()
        .flex_none()
        .when(q.on, |d| {
            d.child(from).child(text("to", 13., MUTE)).child(to)
        })
        .child(switch(
            "reach-quiet",
            q.on,
            json!({"quiet": Quiet { on: !q.on, ..q }}),
            cx,
        ));
    let mut rows = Vec::new();
    if r.knows_away {
        rows.push(srow(
            "Only when I'm away",
            Some(
                "It waits until nobody has touched this computer for two minutes. What you have \
                 looked at by then isn't sent.",
            ),
            switch(
                "reach-away",
                r.only_away,
                json!({"only_away": !r.only_away}),
                cx,
            ),
        ));
    }
    rows.push(srow(
        "Also when an answer is done",
        Some("Off: only questions, errors, limits and goals."),
        switch("reach-done", r.done, json!({"done": !r.done}), cx),
    ));
    rows.push(srow(
        "Quiet hours",
        Some("What happens then is told together when they end."),
        quiet,
    ));
    div().flex().flex_col().child(h3("When")).child(scard(rows))
}
