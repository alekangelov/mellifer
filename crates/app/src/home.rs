//! Always-on homes: boxes on which another Mellifer of the user's goes on
//! while this computer is off (docs/BOXES.md). Each has a window of its own:
//! this same program, with the folder of that home as its own.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use gpui::{
    AnyElement, ClickEvent, Context, Div, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};
use mellifer_core::ends::How;
use mellifer_protocol::homes::{HomeFile, HomeParams, HomeState, HomeView, method, owner};
use mellifer_ui::{BtnKind, Tone, button_sm, c, color::*, dn, icon, pill_tone, px, rd, text};

use crate::model::Fleet;
use crate::pages::boxes::{ago, rpc, tag};
use crate::toast;
use crate::view::{MainView, clipped};

/// The box whose Mellifer this window shows. `None`: this computer's own.
pub fn here() -> Option<&'static str> {
    static HERE: OnceLock<Option<String>> = OnceLock::new();
    // Tests are never in such a window.
    let read = || HomeFile::read(&mellifer_protocol::home_dir()).map(|f| f.box_name);
    HERE.get_or_init(read).as_deref()
}

/// The folder of this computer's own service.
pub fn own_folder() -> PathBuf {
    let home = mellifer_protocol::home_dir();
    owner(&home).unwrap_or(home)
}

/// Between the box and the path. No folder here can have such a name, so
/// nothing takes it for one of this computer's.
const AT: &str = " · ";

/// A folder on `home` the way this window keeps it.
pub fn away(home: &str, path: &Path) -> PathBuf {
    format!("{home}{AT}{}", path.display()).into()
}

/// The path on the box that [`away`] was given.
pub fn there(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    let (_, there) = text.split_once(AT)?;
    there.starts_with('/').then(|| there.to_string())
}

/// Open the window of home `h`, or bring it to the front.
fn open(v: &mut MainView, h: &HomeView) {
    // It starts with the looks and keys of this one.
    for f in [crate::prefs::FILE, crate::keys::FILE] {
        let (from, to) = (mellifer_protocol::home_dir().join(f), h.folder.join(f));
        if !to.exists() {
            let _ = std::fs::copy(from, to);
        }
    }
    let started = std::env::current_exe().and_then(|exe| {
        Command::new(exe)
            .env("MELLIFER_HOME", &h.folder)
            .env_remove("MELLIFER_STARTED")
            .spawn()
    });
    match started {
        Ok(mut c) => drop(std::thread::spawn(move || c.wait())),
        Err(e) => toast::error(v, format!("The window of {} didn’t open: {e}", h.box_name)),
    }
}

fn button(id: String, label: &'static str, kind: BtnKind) -> gpui::Stateful<Div> {
    button_sm(kind)
        .id(SharedString::from(id))
        .h(px(26.))
        .flex_none()
        .cursor_pointer()
        .child(label)
}

fn open_button(h: &HomeView, kind: BtnKind, cx: &mut Context<MainView>) -> gpui::Stateful<Div> {
    let h = h.clone();
    button(format!("home-open-{}", h.box_name), "Open", kind).on_click(cx.listener(
        move |v, _: &ClickEvent, _, cx| {
            open(v, &h);
            cx.notify();
        },
    ))
}

fn ask(v: &mut MainView, name: &str, method: &str, anyway: bool) {
    let p = HomeParams {
        box_name: name.into(),
        anyway,
    };
    let p = serde_json::to_value(p).unwrap_or_default();
    rpc(v, &tag("home", name), method, p);
}

/// What it is doing, and in which colour.
pub(crate) fn words(h: &HomeView) -> (String, u32) {
    let note = h.note.clone().unwrap_or_default();
    let with = |t: &str| match note.is_empty() {
        true => t.to_string(),
        false => format!("{t}: {note}"),
    };
    match h.state {
        HomeState::Up if h.needs == 1 => ("1 needs you".into(), AMB),
        HomeState::Up if h.needs > 1 => (format!("{} need you", h.needs), AMB),
        HomeState::Up if h.working > 0 => (format!("{} at work", h.working), GOOD),
        HomeState::Up => ("on".into(), GOOD),
        HomeState::Connecting => ("connecting…".into(), DIM),
        HomeState::SettingUp if note.is_empty() => ("being set up…".into(), DIM),
        HomeState::SettingUp => (format!("{note}…"), DIM),
        // It goes on there, as far as anybody knows.
        HomeState::Away => (with("can’t be reached now"), MUTE),
        HomeState::Down => (with("not running"), RED),
        HomeState::Failed => (with("not set up"), RED),
    }
}

/// Homes in the sidebar of the user's own window: one line each.
pub(crate) fn sidebar_rows(v: &MainView, cx: &mut Context<MainView>) -> Option<Div> {
    let homes = &v.model.fleet.as_deref()?.homes;
    if homes.is_empty() {
        return None;
    }
    let mut d = div()
        .flex()
        .flex_col()
        .pt(px(12.))
        .child(
            div()
                .px(px(8.))
                .pb(px(4.))
                .child(text("Always on", 12., DIM)),
        );
    for h in homes {
        let (say, color) = words(h);
        let h2 = h.clone();
        d = d.child(
            div()
                .id(SharedString::from(format!("home-{}", h.box_name)))
                .h(dn(28.))
                .px(px(8.))
                .rounded(rd(6.))
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .hover(|s| s.bg(mellifer_ui::hover()))
                .child(icon("server", 13., MUTE))
                .child(text(h.box_name.clone(), 13., INK).flex_none())
                .child(clipped(text(say, 12., color)).flex_1())
                .children(
                    (!h.news.is_empty())
                        .then(|| text(format!("{} new", h.news.len()), 12., INK2).flex_none()),
                )
                .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                    match h2.state {
                        HomeState::Up => open(v, &h2),
                        // What is wrong is said there.
                        _ => v.go(crate::pages::Page::Boxes, cx),
                    }
                    cx.notify();
                })),
        );
    }
    Some(d)
}

/// What the boxes page says of one home.
pub(crate) fn card(v: &MainView, h: &HomeView, now: i64, cx: &mut Context<MainView>) -> Div {
    let (say, color) = words(h);
    let name = h.box_name.clone();
    let key = tag("home", &name);
    let busy = h.state == HomeState::SettingUp || crate::pages::boxes::pending(v, &key);
    let act = |id: &str, label, m: &'static str, anyway, cx: &mut Context<MainView>| {
        let name = name.clone();
        button(format!("home-{id}-{name}"), label, BtnKind::Default)
            .when(busy, |d| d.opacity(0.5))
            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                if !busy {
                    ask(v, &name, m, anyway);
                }
                cx.notify();
            }))
    };
    let mut buttons = div().flex().gap(px(8.)).flex_none();
    if h.state == HomeState::Up {
        buttons = buttons.child(open_button(h, BtnKind::Default, cx));
    }
    if h.old && h.state == HomeState::Up {
        buttons = buttons.child(act("new", "Update", method::SET_UP, false, cx));
    }
    if matches!(h.state, HomeState::Down | HomeState::Failed) {
        buttons = buttons.child(act("again", "Set up again", method::SET_UP, false, cx));
    }
    // A box that is gone for good can't be asked to end it.
    let failed = crate::pages::boxes::failure(v, &key);
    let stuck = failed.is_some() && v.pages.boxes.home_asked.as_deref() == Some(&*name);
    let n = name.clone();
    buttons = buttons.child(match stuck {
        true => act("anyway", "Forget it here", method::REMOVE, true, cx),
        false => button(format!("home-stop-{name}"), "Stop using…", BtnKind::Ghost)
            .when(busy, |d| d.opacity(0.5))
            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                if !busy {
                    v.pages.boxes.home_ending = Some(n.clone());
                }
                cx.notify();
            })),
    });
    let mut d = div().flex().flex_col().gap(px(8.)).child(
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(icon("server", 15., MUTE))
            .child(text(name.clone(), 14., INK).flex_none())
            .child(clipped(text(say, 13., color)).flex_1())
            .child(buttons),
    );
    let mut facts = Vec::new();
    if h.schedules > 0 {
        let s = if h.schedules == 1 { "" } else { "s" };
        let next = h.next_at.map(|t| crate::library_sheets::moment(t, now));
        let next = next.map_or(String::new(), |t| format!(", next {t}"));
        facts.push(format!("{} schedule{s}{next}", h.schedules));
    }
    if let Some(at) = h.heard_at.filter(|_| h.state != HomeState::Up) {
        facts.push(format!("last heard {}", ago(at, now)));
    }
    if !facts.is_empty() {
        d = d.child(text(facts.join(" · "), 13., MUTE));
    }
    if let Some(why) = &h.lasting {
        d = d.child(text(why.clone(), 13., AMB));
    }
    if stuck {
        d = d.child(text(
            format!(
                "{name} didn’t answer, so Mellifer goes on there with its schedules. To end it \
                 yourself, type on the box: ~/.mellifer/home/bin/melliferd always-on remove"
            ),
            13.,
            MUTE,
        ));
    }
    if v.pages.boxes.home_ending.as_deref() == Some(&*name) {
        d = d.child(ending(&name, cx));
    }
    d = d.children(failed.map(crate::pages::boxes::err_text));
    if h.news.is_empty() {
        return d;
    }
    let h2 = h.clone();
    d = d.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .pt(px(4.))
            .child(text("Since you last looked", 13., MUTE))
            .child(
                button(format!("home-seen-{name}"), "Seen", BtnKind::Ghost).on_click(cx.listener(
                    move |v, _: &ClickEvent, _, cx| {
                        ask(v, &h2.box_name, method::SEEN, false);
                        cx.notify();
                    },
                )),
            ),
    );
    for n in h.news.iter().take(NEWS) {
        let (how, color) = match n.how {
            How::Asks => ("asks", AMB),
            How::Failed => ("failed", RED),
            How::Stopped => ("stopped", MUTE),
            How::Done => ("done", GOOD),
        };
        d = d.child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(text(how, 12.5, color).w(px(54.)).flex_none())
                .child(clipped(text(n.title.clone(), 13., INK)).max_w(px(320.)))
                .child(clipped(text(first_line(&n.text), 13., MUTE)).flex_1())
                .child(text(ago(n.at, now), 12.5, DIM).flex_none()),
        );
    }
    d.when(h.news.len() > NEWS, |d| {
        d.child(text(format!("and {} more", h.news.len() - NEWS), 13., DIM))
    })
}

const NEWS: usize = 6;

fn first_line(t: &str) -> String {
    t.lines().next().unwrap_or("").to_string()
}

fn ending(name: &str, cx: &mut Context<MainView>) -> Div {
    let n = name.to_string();
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            text(
                format!(
                    "Schedules and goals on {name} stop. Its chats and work stay in \
                     ~/.mellifer/home and your folders there."
                ),
                13.,
                INK2,
            )
            .flex_1(),
        )
        .child(
            button("home-end-no".into(), "Keep it", BtnKind::Ghost).on_click(cx.listener(
                |v, _: &ClickEvent, _, cx| {
                    v.pages.boxes.home_ending = None;
                    cx.notify();
                },
            )),
        )
        .child(
            button("home-end-yes".into(), "Stop using it", BtnKind::Default).on_click(cx.listener(
                move |v, _: &ClickEvent, _, cx| {
                    v.pages.boxes.home_ending = None;
                    v.pages.boxes.home_asked = Some(n.clone());
                    ask(v, &n, method::REMOVE, false);
                    cx.notify();
                },
            )),
        )
}

/// The homes there are, above the table of boxes.
pub(crate) fn panel(v: &MainView, fleet: &Fleet, cx: &mut Context<MainView>) -> Option<Div> {
    if fleet.homes.is_empty() {
        return None;
    }
    let now = jiff::Timestamp::now().as_second();
    let mut d = div()
        .flex_none()
        .bg(c(RAI))
        .rounded(rd(14.))
        .border_1()
        .border_color(c(LINE))
        .py(px(16.))
        .px(px(18.))
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(
            div()
                .flex()
                .flex_col()
                .child(crate::pages::boxes::h4("Always on"))
                .child(text(
                    "Mellifer goes on there while this computer is off. Its projects, schedules \
                     and messages to your phone are its own.",
                    13.,
                    MUTE,
                )),
        );
    for h in &fleet.homes {
        d = d.child(
            div()
                .border_t_1()
                .border_color(c(LINE))
                .pt(px(12.))
                .child(card(v, h, now, cx)),
        );
    }
    Some(d)
}

/// For a box that isn't one yet: make it one.
pub(crate) fn offer(v: &MainView, name: &str, cx: &mut Context<MainView>) -> Div {
    let key = tag("home", name);
    let n = name.to_string();
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(
            text(
                "Schedules and goals can go on there while this computer is off.",
                13.,
                DIM,
            )
            .min_w_0(),
        )
        .child(
            button(
                format!("home-start-{name}"),
                "Keep Mellifer on there",
                BtnKind::Default,
            )
            .when(crate::pages::boxes::pending(v, &key), |d| d.opacity(0.5))
            .on_click(cx.listener(move |v, _: &ClickEvent, _, cx| {
                ask(v, &n, method::SET_UP, false);
                cx.notify();
            })),
        )
        .children(crate::pages::boxes::failure(v, &key).map(crate::pages::boxes::err_text))
}

/// Beside the logo in the title bar of a home's window.
pub(crate) fn badge() -> Option<AnyElement> {
    let name = here()?;
    Some(
        div()
            .flex_none()
            .pl(px(10.))
            .child(pill_tone(format!("on {name}"), Tone::Mute))
            .into_any_element(),
    )
}

/// The boxes page of a home's window.
pub(crate) fn no_boxes(name: &str) -> String {
    format!(
        "This window shows the Mellifer that is always on on {name}. You connect and rent boxes in \
         the window of your own computer."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_of_the_box_is_never_one_of_ours() {
        let p = away("c", "/home/me/shop".as_ref());
        assert_eq!(there(&p).as_deref(), Some("/home/me/shop"));
        assert!(p.is_relative() && !p.exists());
        let p = away("hz1", Path::new("C:\\Users\\me"));
        assert_eq!(there(&p), None, "a box has no such folder");
        assert!(p.is_relative());
        assert_eq!(there("/home/me/shop".as_ref()), None);
    }
}
