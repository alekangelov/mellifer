//! Files on their way to or from a box: what was dropped on a chat or a
//! terminal there, and downloads. The daemon carries them; this starts them,
//! shows how far they are, and does what should follow.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{
    ClickEvent, Context, Div, InteractiveElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, relative,
};
use mellifer_core::{Id, SessionKind};
use mellifer_protocol::files::{Transfer, on_box};
use mellifer_protocol::method;
use mellifer_ui::{c, color::*, icon, mono_text, px, rd, text};
use serde_json::{Value, json};

use crate::box_files::{call, shown};
use crate::composer::Attached;
use crate::view::MainView;

/// Each takes a connection, and a box refuses too many at once.
const AT_ONCE: usize = 2;
const LOOK: Duration = Duration::from_millis(120);
/// How long a finished download offers to show itself.
const DONE_FOR: Duration = Duration::from_secs(8);

/// What happens when it is there.
#[derive(Debug, Clone, PartialEq)]
enum Then {
    /// It goes with the message being written in this chat.
    Attach { chat: Option<String>, pane: u64 },
    /// Its path is typed into this terminal.
    Type { term: String },
    /// It came here.
    Keep,
}

struct One {
    n: u64,
    name: String,
    /// The box it goes to or comes from.
    on: String,
    then: Then,
    started: bool,
    now: Transfer,
}

#[derive(Default)]
pub struct Transfers {
    list: Vec<One>,
    n: u64,
}

impl Transfers {
    fn at(&mut self, n: u64) -> Option<&mut One> {
        self.list.iter_mut().find(|o| o.n == n)
    }

    fn running(&self) -> usize {
        let on = |o: &&One| o.started && !o.now.ended();
        self.list.iter().filter(on).count()
    }

    fn for_chat<'a>(&'a self, key: Option<&'a String>) -> impl Iterator<Item = &'a One> {
        let mine =
            move |o: &&One| matches!(&o.then, Then::Attach { chat, .. } if chat.as_ref() == key);
        self.list.iter().filter(mine)
    }

    /// A file that the message in `key`'s box still waits for.
    pub fn holds_up<'a>(&'a self, key: Option<&'a String>) -> Option<&'a str> {
        self.for_chat(key).map(|o| &o.name[..]).next()
    }
}

fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{} MB", b >> 20),
        b => format!("{} KB", b.div_ceil(1024)),
    }
}

/// How far it is, in a few words.
fn progress(o: &One) -> String {
    let t = &o.now;
    match () {
        () if !o.started => "waits its turn".into(),
        () if t.waiting => format!("{} is away, goes on when it’s back", o.on),
        () if t.total == 0 => "starting…".into(),
        () => {
            let at = (t.done as f64 / t.total as f64 * 100.) as u64;
            format!("{at}% of {}", size(t.total))
        }
    }
}

/// `path` as one word for the shell in a terminal, and never a line break.
fn typed(path: &str, powershell: bool) -> Option<String> {
    if path.contains(char::is_control) {
        return None;
    }
    if !powershell {
        return Some(mellifer_core::remote::shell_quote(path));
    }
    // PowerShell also ends a string at a curly quote.
    let quotes = ['\'', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'];
    let twice = |c: char| std::iter::repeat_n(c, if quotes.contains(&c) { 2 } else { 1 });
    Some(format!(
        "'{}'",
        path.chars().flat_map(twice).collect::<String>()
    ))
}

fn name_of(p: &Path) -> String {
    let name = p.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

fn begin(
    v: &mut MainView,
    method: &'static str,
    params: Value,
    name: String,
    on: String,
    then: Then,
    cx: &mut Context<MainView>,
) {
    v.transfers.n += 1;
    let n = v.transfers.n;
    v.transfers.list.push(One {
        n,
        name,
        on,
        then,
        started: false,
        now: Transfer::default(),
    });
    cx.notify();
    cx.spawn(async move |this, cx| {
        // Its turn, or it was taken away while it waited.
        loop {
            let go = this.update(cx, |this, cx| {
                let free = this.transfers.running() < AT_ONCE;
                let o = this.transfers.at(n)?;
                o.started = free;
                cx.notify();
                Some(free)
            });
            match go {
                Ok(Some(true)) => break,
                Ok(Some(false)) => cx.background_executor().timer(LOOK).await,
                _ => return,
            }
        }
        let mut r: Result<Transfer, String> = cx
            .background_executor()
            .spawn(async move { call(method, params) })
            .await;
        loop {
            let on = this.update(cx, |this, cx| {
                cx.notify();
                match r {
                    Ok(t) if this.transfers.at(n).is_none() => {
                        stop(t.id, cx);
                        None
                    }
                    Ok(t) if !t.ended() => {
                        let ask = json!({"id": t.id, "seen": t.step});
                        this.transfers.at(n)?.now = t;
                        Some(ask)
                    }
                    Ok(t) => {
                        ended(this, n, t, cx);
                        None
                    }
                    Err(e) => {
                        failed(this, n, &e);
                        None
                    }
                }
            });
            let Ok(Some(ask)) = on else { break };
            cx.background_executor().timer(LOOK).await;
            r = cx
                .background_executor()
                .spawn(async move { call(method::FILE_TRANSFER, ask) })
                .await;
        }
        // A finished download can still be shown for a moment.
        cx.background_executor().timer(DONE_FOR).await;
        let _ = this.update(cx, |this, cx| {
            this.transfers.list.retain(|o| o.n != n);
            cx.notify();
        });
    })
    .detach();
}

fn stop(id: u64, cx: &mut Context<MainView>) {
    let job = async move { call::<Value>(method::FILE_CANCEL, json!({"id": id})) };
    cx.background_executor().spawn(job).detach();
}

fn failed(v: &mut MainView, n: u64, why: &str) {
    let Some(i) = v.transfers.list.iter().position(|o| o.n == n) else {
        return;
    };
    let o = v.transfers.list.remove(i);
    // The daemon names the file in some of its answers.
    let why = why.strip_prefix(&format!("{}: ", o.name)).unwrap_or(why);
    let what = match o.then {
        Then::Keep => "wasn’t downloaded",
        _ => "wasn’t sent",
    };
    crate::toast::error(v, format!("{} {what}: {why}", shown(&o.name)));
}

fn ended(v: &mut MainView, n: u64, t: Transfer, cx: &mut Context<MainView>) {
    let Some(path) = t.path.clone() else {
        return failed(v, n, t.error.as_deref().unwrap_or("it ended early"));
    };
    let Some(o) = v.transfers.at(n) else { return };
    if o.then == Then::Keep {
        o.now = t;
        return;
    }
    let (then, on, name) = (o.then.clone(), o.on.clone(), o.name.clone());
    v.transfers.list.retain(|o| o.n != n);
    match then {
        Then::Attach { chat, pane } => {
            let a = Attached {
                path: on_box(&on, &path).into(),
                name,
                image: false,
            };
            // Its pane may be gone; the draft is still there.
            let put = |v: &mut MainView| v.add_attached(chat.clone(), a.clone());
            if v.in_pane(pane, put).is_none() {
                put(v);
            }
        }
        Then::Type { term } => {
            let word = typed(&path, false).map(|w| format!("{w} "));
            match (v.stabs.terms.get(&term), word) {
                (Some(p), Some(w)) if p.is_live() && !p.exited() => p.paste(&w),
                _ => crate::toast::push(v, format!("{name} is on {on}, but its terminal is gone")),
            }
        }
        Then::Keep => {}
    }
    cx.notify();
}

/// Attach a file to the message for a chat on the box `on`. What fits into the
/// message goes in it; anything else is sent to the box first.
pub fn attach(v: &mut MainView, on: String, path: PathBuf, cx: &mut Context<MainView>) {
    let (chat, pane) = (v.model.selected.clone(), v.panes.cur);
    let codex = v
        .chat_target()
        .is_some_and(|t| t.kind == SessionKind::Codex);
    let stamp = v.stamp("image");
    v.comp.reading += 1;
    cx.notify();
    let p = path.clone();
    let job = cx.background_executor().spawn(async move {
        let pdf = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
        if !p.is_file() {
            return Err(Some("only files can be sent, not folders"));
        }
        if codex && pdf {
            return Err(None);
        }
        crate::composer::read_file(&p, &stamp).map_err(|_| None)
    });
    cx.spawn(async move |this, cx| {
        let r = job.await;
        let _ = this.update(cx, |this, cx| {
            let put = |v: &mut MainView| {
                v.comp.reading = v.comp.reading.saturating_sub(1);
                if let Ok(a) = &r {
                    v.add_attached(chat.clone(), a.clone());
                }
            };
            if this.in_pane(pane, put).is_none() {
                put(this);
            }
            cx.notify();
            let name = name_of(&path);
            match r {
                Ok(_) => {}
                Err(Some(why)) => {
                    let m = format!("{}: {why}", shown(&name));
                    crate::toast::error(this, m);
                }
                Err(None) => {
                    let ask = json!({"box_name": on, "path": path});
                    let then = Then::Attach { chat, pane };
                    begin(this, method::FILE_SEND, ask, name, on, then, cx);
                }
            }
        });
    })
    .detach();
}

/// Files were dropped on the terminal `term`. On a box they are sent there
/// first. Their paths are typed, for the user to do something with.
pub fn drop_on_terminal(
    v: &mut MainView,
    term: &str,
    on: Option<String>,
    paths: &[PathBuf],
    window: &mut Window,
    cx: &mut Context<MainView>,
) {
    let Some(p) = v.stabs.terms.get(term) else {
        return;
    };
    if !p.is_live() || p.exited() {
        return;
    }
    if let Some(h) = p.focus.clone() {
        window.focus(&h, cx);
    }
    let Some(on) = on else {
        let words = paths
            .iter()
            .filter_map(|p| typed(&p.to_string_lossy(), cfg!(windows)));
        let words: String = words.map(|w| w + " ").collect();
        p.paste(&words);
        return cx.notify();
    };
    for path in paths {
        let ask = json!({"box_name": on, "path": path});
        let then = Then::Type { term: term.into() };
        let name = name_of(path);
        begin(v, method::FILE_SEND, ask, name, on.clone(), then, cx);
    }
}

/// Where browsers put things.
fn downloads() -> Option<PathBuf> {
    let home = mellifer_sys::user_home()?;
    let d = home.join("Downloads");
    Some(if d.is_dir() { d } else { home })
}

/// Bring a file of a project on the box `on` to this computer.
pub fn download(v: &mut MainView, project: Id, on: String, path: &str, cx: &mut Context<MainView>) {
    let Some(to) = downloads() else {
        return crate::toast::error(v, "There is no folder for downloads");
    };
    let name = path.rsplit('/').next().unwrap_or(path).to_string();
    let ask = json!({"project_id": project, "path": path, "to": to});
    begin(v, method::FILE_FETCH, ask, name, on, Then::Keep, cx);
}

fn card(o: &One, cx: &mut Context<MainView>) -> Stateful<Div> {
    let (n, id) = (o.n, o.now.id);
    let part = match o.now.total {
        0 => 0.,
        t => (o.now.done as f64 / t as f64).clamp(0., 1.) as f32,
    };
    let done = o.now.path.clone().filter(|_| o.then == Then::Keep);
    let went = done.is_some();
    div()
        .id(("transfer", n as usize))
        .relative()
        .flex_none()
        .h(px(30.))
        .pl(px(10.))
        .pr(px(6.))
        .overflow_hidden()
        .rounded(rd(8.))
        .bg(c(RAI))
        .border_1()
        .border_color(c(LINE2))
        .occlude()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(icon(if went { "check" } else { "file" }, 12., MUTE))
        .child(
            mono_text(shown(&o.name), 12.5, INK2)
                .max_w(px(220.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis(),
        )
        .child(
            text(
                if went {
                    "Downloaded".into()
                } else {
                    progress(o)
                },
                12.,
                DIM,
            )
            .whitespace_nowrap(),
        )
        .when_some(done, |d, path| {
            d.child(
                div()
                    .id("show")
                    .h(px(22.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(rd(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(LINE2)))
                    .child(text("Show", 12.5, INK))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.reveal_path(Path::new(&path));
                        this.transfers.list.retain(|o| o.n != n);
                        cx.stop_propagation();
                        cx.notify();
                    })),
            )
        })
        .child(
            div()
                .id("stop")
                .size(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(rd(5.))
                .cursor_pointer()
                .hover(|s| s.bg(c(LINE2)))
                .child(icon("close", 10., DIM))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.transfers.list.retain(|o| o.n != n);
                    // One that isn't known yet is stopped when its answer comes.
                    if id != 0 && !went {
                        stop(id, cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                })),
        )
        .when(!went, |d| {
            d.child(
                div()
                    .absolute()
                    // Clear of the round corners, which don't clip it.
                    .left(px(9.))
                    .right(px(9.))
                    .bottom_0()
                    .h(px(2.))
                    .child(
                        div()
                            .h_full()
                            .w(relative(part))
                            .rounded_full()
                            .bg(c(if o.now.waiting { AMB } else { SAGE })),
                    ),
            )
        })
}

/// What the message being written still waits for.
pub fn for_message(v: &MainView, cx: &mut Context<MainView>) -> Vec<Stateful<Div>> {
    let key = v.model.selected.as_ref();
    v.transfers.for_chat(key).map(|o| card(o, cx)).collect()
}

/// Over the terminal `term`: what is on its way there.
pub fn over_terminal(v: &MainView, term: &str, cx: &mut Context<MainView>) -> Option<Div> {
    let mine = |o: &&One| matches!(&o.then, Then::Type { term: t } if t == term);
    let all: Vec<_> = v.transfers.list.iter().filter(mine).collect();
    (!all.is_empty()).then(|| {
        div()
            .absolute()
            .bottom(px(12.))
            .right(px(14.))
            .flex()
            .flex_col()
            .items_end()
            .gap(px(6.))
            .children(all.into_iter().map(|o| card(o, cx)))
    })
}

/// Downloads, over the window's corner and above its toasts.
pub fn render(v: &MainView, cx: &mut Context<MainView>) -> Option<Div> {
    let mine = |o: &&One| o.then == Then::Keep;
    let all: Vec<_> = v.transfers.list.iter().filter(mine).collect();
    (!all.is_empty()).then(|| {
        div()
            .absolute()
            .bottom(px(84.))
            .right(px(16.))
            .flex()
            .flex_col()
            .items_end()
            .gap(px(6.))
            .children(all.into_iter().map(|o| card(o, cx)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_path_is_one_word_and_no_enter() {
        let t = |p, ps| typed(p, ps).unwrap();
        assert_eq!(t("/a b/it's", false), r"'/a b/it'\''s'");
        assert_eq!(t("C:\\it's $x", true), "'C:\\it''s $x'");
        assert_eq!(t("a\u{2019}b", true), "'a\u{2019}\u{2019}b'");
        assert_eq!(typed("a\nrm -rf x", false), None);
        assert_eq!(typed("a\rb", true), None);
    }

    fn one(n: u64, then: Then) -> One {
        One {
            n,
            name: "a.zip".into(),
            on: "dev".into(),
            then,
            started: true,
            now: Transfer::default(),
        }
    }

    #[test]
    fn says_how_far_it_is() {
        let mut o = one(1, Then::Keep);
        assert_eq!(progress(&o), "starting…");
        (o.now.done, o.now.total) = (21 << 20, 50 << 20);
        assert_eq!(progress(&o), "42% of 50 MB");
        o.now.waiting = true;
        assert!(progress(&o).starts_with("dev is away"));
        o.started = false;
        assert_eq!(progress(&o), "waits its turn");
        assert_eq!((size(1), size(3 << 29)), ("1 KB".into(), "1.5 GB".into()));
    }

    #[test]
    fn a_message_waits_only_for_its_own_files() {
        let chat = |k: &str| Then::Attach {
            chat: Some(k.into()),
            pane: 0,
        };
        let mut t = Transfers {
            list: vec![one(1, chat("chat:1")), one(2, Then::Keep)],
            n: 2,
        };
        let (a, b) = ("chat:1".to_string(), "chat:2".to_string());
        assert_eq!(t.holds_up(Some(&a)), Some("a.zip"));
        assert_eq!((t.holds_up(Some(&b)), t.holds_up(None)), (None, None));
        assert_eq!(t.running(), 2);
        t.at(2).unwrap().now.path = Some("x".into());
        assert_eq!(t.running(), 1);
    }
}
