//! Settings › Phone: let a phone in, pair it with a QR code, and see which
//! ones may come. The pages the phone shows come from the background service
//! (`daemon/src/phone.rs`); here is only the switch, which stays off until
//! the user turns it on.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Bounds, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Size, StatefulInteractiveElement, Styled, Window, canvas, div,
    fill, point, prelude::FluentBuilder,
};
use mellifer_protocol::method;
use mellifer_protocol::phone::{Address, PairCode, PhoneInfo, PhoneView, Way};
use mellifer_ui::{BtnKind, button, button_sm, color::*, icon, mono_text, px, raw, text};
use serde_json::{Value, json};

use super::settings::{h2, h3, lead2, offline, scard, srow, srow_with};
use crate::live::Command;
use crate::model::Reply;
use crate::view::MainView;

/// Tags of the answers in `Model::replies`: looking, and doing something.
const T_LOOK: &str = "phone.look";
const T_DO: &str = "phone.do";
/// How often it looks while the page is open: a phone pairs on its own.
const EVERY: Duration = Duration::from_millis(1000);
const TAILSCALE: &str = "https://tailscale.com/download";

#[derive(Default)]
pub struct State {
    /// What the service said last, and when.
    view: RefCell<Option<(PhoneView, Instant)>>,
    asked: Cell<Option<Instant>>,
    /// Something was done: look again as soon as it is.
    doing: Cell<bool>,
}

fn call(v: &MainView, tag: &str, method: &str, params: Value) {
    v.backend.send(Command::Rpc {
        tag: tag.into(),
        method: method.into(),
        params,
    });
}

/// Take what was answered, and ask again when it is time.
fn follow(v: &MainView) {
    let st = &v.pages.phone;
    if let Some(Reply::Ok(new)) = v.model.replies.get(T_LOOK)
        && let Ok(new) = serde_json::from_value::<PhoneView>(new.clone())
    {
        let mut view = st.view.borrow_mut();
        // The seconds a code has left count from when they were told.
        if view.as_ref().is_none_or(|(old, _)| *old != new) {
            *view = Some((new, Instant::now()));
        }
    }
    let busy = |tag| matches!(v.model.replies.get(tag), Some(Reply::Pending));
    let done = st.doing.get() && !busy(T_DO);
    let due = st.asked.get().is_none_or(|t| t.elapsed() >= EVERY);
    if (due || done) && !busy(T_LOOK) {
        st.doing.set(busy(T_DO));
        st.asked.set(Some(Instant::now()));
        call(v, T_LOOK, method::PHONE, json!({}));
    }
}

fn act(v: &mut MainView, method: &str, params: Value, cx: &mut Context<MainView>) {
    v.model.replies.insert(T_DO.into(), Reply::Pending);
    v.pages.phone.doing.set(true);
    call(v, T_DO, method, params);
    cx.notify();
}

/// A button that calls `method`.
fn does(
    id: impl Into<SharedString>,
    b: Div,
    label: &str,
    method: &'static str,
    params: Value,
    cx: &mut Context<MainView>,
) -> AnyElement {
    b.id(id.into())
        .flex_none()
        .cursor_pointer()
        .active(|d| d.opacity(0.7))
        .child(label.to_string())
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            act(this, method, params.clone(), cx);
        }))
        .into_any_element()
}

fn ago(at: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    match (now - at).max(0) {
        s if s < 90 => "just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s if s < 2 * 86_400 => format!("{} h ago", s / 3600),
        s => format!("{} days ago", s / 86_400),
    }
}

pub(super) fn section(v: &MainView, cx: &mut Context<MainView>) -> Div {
    let out = div().flex().flex_col().child(h2("Phone")).child(lead2(
        "Read your chats and answer your agents from your phone's browser.",
    ));
    if v.model.live.is_none() {
        return out.child(offline(v, cx));
    }
    follow(v);
    let view = v.pages.phone.view.borrow().clone();
    let Some((p, since)) = view else {
        return match v.model.replies.get(T_LOOK) {
            // A service from before this page.
            Some(Reply::Err(e)) => out.child(text(e.clone(), 13., RED)),
            _ => out,
        };
    };
    let failed = match v.model.replies.get(T_DO) {
        Some(Reply::Err(e)) => Some(e.clone()),
        _ => None,
    };
    let trouble = failed.or_else(|| p.trouble.clone());
    let out = out.when_some(trouble, |d, t| d.child(text(t, 13., RED).mb(px(12.))));
    match p.on {
        None => out.child(off(&p, cx)),
        Some(way) => out.child(on(&p, way, since.elapsed(), cx)),
    }
    .when(!p.phones.is_empty(), |d| {
        d.child(h3("Paired phones")).child(phones(&p.phones, cx))
    })
}

fn way_text(a: &Address) -> (&'static str, String) {
    match a.way {
        Way::Tailscale => (
            "Through Tailscale",
            "Encrypted, at home and away. The phone needs Tailscale too.".into(),
        ),
        Way::Lan => (
            "On the local network",
            "Not encrypted: others on this network could read what is sent, and use it to \
             control your agents."
                .into(),
        ),
        Way::Here => ("On this computer only", "For trying it out.".into()),
    }
}

fn choice(a: &Address, cx: &mut Context<MainView>) -> Div {
    let (title, about) = way_text(a);
    let kind = match a.way {
        Way::Lan => BtnKind::Default,
        _ => BtnKind::Primary,
    };
    let ip = a.ip.to_string();
    let about = div()
        .flex()
        .flex_col()
        .child(text(about, 12., MUTE))
        .child(mono_text(format!("{ip} · {}", a.name), 12., DIM));
    let id = format!("phone-on-{ip}");
    let params = json!({ "ip": ip });
    let b = does(id, button_sm(kind), "Turn on", method::PHONE_ON, params, cx);
    srow_with(title, Some(about), b)
}

fn off(p: &PhoneView, cx: &mut Context<MainView>) -> Div {
    let (lan, best): (Vec<_>, Vec<_>) = p.choices.iter().partition(|a| a.way == Way::Lan);
    let mut first: Vec<Div> = best.into_iter().map(|a| choice(a, cx)).collect();
    if first.is_empty() {
        let get = button_sm(BtnKind::Default)
            .id("phone-tailscale")
            .flex_none()
            .cursor_pointer()
            .child("Get Tailscale")
            .on_click(|_: &ClickEvent, _, cx| cx.open_url(TAILSCALE));
        first.push(srow(
            "Through Tailscale",
            Some(
                "Not connected here. With it on this computer and the phone, what is sent is \
                 encrypted, at home and away.",
            ),
            get,
        ));
    }
    div()
        .flex()
        .flex_col()
        .child(scard(first))
        .when(!lan.is_empty(), |d| {
            let rows = lan.into_iter().map(|a| choice(a, cx)).collect();
            d.child(h3("Or without Tailscale")).child(scard(rows))
        })
        .child(
            text(
                "A paired phone can read every chat, send messages, stop answers and start \
                 chats, so agents work on this computer when it asks them to. Through Tailscale \
                 it can also allow a command once, if it was shown whole. It can't change \
                 settings, boxes or what agents may always do.",
                13.,
                MUTE,
            )
            .mt(px(16.)),
        )
}

fn on(p: &PhoneView, way: Way, age: Duration, cx: &mut Context<MainView>) -> Div {
    let how = match way {
        Way::Tailscale => "Through Tailscale, encrypted.",
        Way::Lan => {
            "On the local network, not encrypted: others on it could read what is sent, and use \
             it to control your agents."
        }
        Way::Here => "On this computer only.",
    };
    let turn_off = does(
        "phone-off",
        button_sm(BtnKind::Default),
        "Turn off",
        method::PHONE_OFF,
        json!({}),
        cx,
    );
    let about = div()
        .flex()
        .flex_col()
        .child(text(how, 12., MUTE))
        .when_some(p.url.clone(), |d, u| d.child(mono_text(u, 12., DIM)));
    let left = |c: &PairCode| c.left - age.as_secs() as i64;
    let code = p.code.as_ref().filter(|c| left(c) > 0);
    div()
        .flex()
        .flex_col()
        .child(scard(vec![srow_with(
            if p.url.is_some() {
                "Phones can connect"
            } else {
                "Waiting for the network"
            },
            Some(about),
            turn_off,
        )]))
        .when(p.url.is_some(), |d| {
            d.child(match code {
                Some(c) => pairing(c, left(c), cx),
                None => div().mt(px(16.)).flex().child(does(
                    "phone-pair",
                    button(BtnKind::Primary),
                    "Pair a phone",
                    method::PHONE_PAIR,
                    json!({}),
                    cx,
                )),
            })
        })
        .child(
            text(
                "This computer has to be on and awake. If the page doesn't open on the phone, \
                 the firewall here may be blocking Mellifer.",
                13.,
                MUTE,
            )
            .mt(px(16.)),
        )
}

fn pairing(c: &PairCode, left: i64, cx: &mut Context<MainView>) -> Div {
    let address = c.url.split("/pair").next().unwrap_or(&c.url).to_string();
    let step = |n: &str, t: Div| {
        div()
            .flex()
            .gap(px(10.))
            .child(text(n.to_string(), 13., DIM).w(px(12.)).flex_none())
            .child(t.flex_1().min_w_0())
    };
    let new = does(
        "phone-pair-new",
        button_sm(BtnKind::Ghost),
        "New code",
        method::PHONE_PAIR,
        json!({}),
        cx,
    );
    let side = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            text("Pair a phone", 15., INK)
                .font_weight(FontWeight::SEMIBOLD)
                .mb(px(4.)),
        )
        .child(step(
            "1",
            text("Scan this with the phone's camera and tap Pair.", 13., INK2),
        ))
        .child(step(
            "2",
            text(
                "Choose Add to Home Screen in its browser. On an iPhone it then opens like an \
                 app; on Android it is a bookmark, because this page has no certificate.",
                13.,
                INK2,
            ),
        ))
        .child(
            div()
                .mt(px(8.))
                .flex()
                .flex_col()
                .child(text("No camera? Open this and type the code:", 12., MUTE))
                .child(mono_text(address, 12., MUTE))
                .child(
                    mono_text(c.code.clone(), 28., INK)
                        .font_weight(FontWeight::MEDIUM)
                        .mt(px(4.)),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    text(
                        format!("Works once, for {}:{:02}", left / 60, left % 60),
                        12.,
                        MUTE,
                    )
                    .font_features(super::tnum()),
                )
                .child(new),
        );
    scard(vec![
        div()
            .flex()
            .items_center()
            .gap(px(28.))
            .py(px(20.))
            .px(px(4.))
            .child(qr(&c.url, 208.))
            .child(side),
    ])
    .mt(px(16.))
}

/// `what` as a QR code. Black on white in every theme, with the white edge
/// cameras need, and its squares on whole pixels of the screen.
pub(super) fn qr(what: &str, size: f32) -> impl IntoElement {
    let dots = squares(what);
    canvas(
        |_, _, _| (),
        move |b: Bounds<gpui::Pixels>, _, window: &mut Window, _| {
            window.paint_quad(fill(b, raw(0xFFFFFF)).corner_radii(px(10.)));
            let Some((n, dots)) = &dots else { return };
            let scale = window.scale_factor();
            let one = (f32::from(b.size.width) * scale / (*n as f32 + 8.)).floor() / scale;
            let snap = |x: f32| (x * scale).round() / scale;
            let edge = (f32::from(b.size.width) - one * *n as f32) / 2.;
            let (x0, y0) = (
                snap(f32::from(b.origin.x) + edge),
                snap(f32::from(b.origin.y) + edge),
            );
            for (ix, _) in dots.iter().enumerate().filter(|(_, on)| **on) {
                let at = point(
                    gpui::px(x0 + (ix % n) as f32 * one),
                    gpui::px(y0 + (ix / n) as f32 * one),
                );
                let size = Size::new(gpui::px(one), gpui::px(one));
                window.paint_quad(fill(Bounds::new(at, size), raw(0x000000)));
            }
        },
    )
    .size(px(size))
    .flex_none()
}

/// How many squares a side has, and which are black.
fn squares(what: &str) -> Option<(usize, Vec<bool>)> {
    let code = qrcode::QrCode::new(what).ok()?;
    let dark = |c: qrcode::Color| c == qrcode::Color::Dark;
    let n = code.width();
    Some((n, code.into_colors().into_iter().map(dark).collect()))
}

fn phones(all: &[PhoneInfo], cx: &mut Context<MainView>) -> Div {
    scard(
        all.iter()
            .map(|p| {
                let remove = does(
                    format!("phone-remove-{}", p.id),
                    button_sm(BtnKind::Default),
                    "Remove",
                    method::PHONE_REMOVE,
                    json!({ "id": p.id }),
                    cx,
                );
                let about = format!(
                    "Last seen {}. Paired {}.",
                    ago(p.last_seen),
                    ago(p.added_at)
                );
                let right = div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(icon("phone", 16., MUTE))
                    .child(remove);
                srow(p.name.clone(), Some(&about), right)
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_holds_the_whole_address() {
        let (n, dots) = squares("http://100.101.102.103:7345/pair?c=7KQ2M9XD").unwrap();
        assert_eq!(dots.len(), n * n);
        // The three corners cameras look for.
        for (x, y) in [(0, 0), (n - 7, 0), (0, n - 7)] {
            for i in 0..7 {
                assert!(dots[y * n + x + i] && dots[(y + i) * n + x]);
            }
            assert!(!dots[(y + 1) * n + x + 1]);
        }
        // Squares of at least 5 pixels in the space it is drawn in.
        assert!(n + 8 <= 41, "{n}");
    }

    #[test]
    fn only_tailscale_is_called_encrypted() {
        let a = |way| Address {
            ip: "10.0.0.2".parse().unwrap(),
            way,
            name: "Ethernet".into(),
        };
        assert!(way_text(&a(Way::Tailscale)).1.starts_with("Encrypted"));
        assert!(way_text(&a(Way::Lan)).1.starts_with("Not encrypted"));
    }
}
