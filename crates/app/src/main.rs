//! Mellifer desktop app. Talks to melliferd through `mellifer-protocol`;
//! `--demo` shows the prototype's screen with sample data instead.

// A window, not a console, when started from Explorer.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod agents;
mod asks;
mod away;
#[cfg(feature = "bench")]
mod bench;
mod box_files;
mod changes;
mod composer;
mod composer_ui;
mod context;
mod copies;
mod editor;
mod feed;
mod fold;
mod forms;
mod home;
mod inbox;
mod inspect;
mod keys;
mod launcher;
mod layout;
mod library;
mod library_sheets;
mod live;
mod local_links;
mod looks;
mod markdown;
mod model;
mod moods;
mod motion;
mod overlay;
mod pages;
mod panes;
mod parts;
mod picker;
mod pieces;
mod prefs;
mod projects;
mod schemes;
mod shell;
mod shells;
mod stage;
mod tabs;
mod term;
mod term_find;
mod term_links;
mod toast;
mod transfers;
mod trouble;
mod updates;
mod view;

use std::borrow::Cow;

use gpui::prelude::*;
use gpui::{
    App, AppContext, AssetSource, Bounds, SharedString, TitlebarOptions, WindowBounds,
    WindowOptions, point, px, size,
};
use gpui_component::{Root, Theme, ThemeMode, ThemeRegistry};
use mellifer_ui::{color, hsla, sans};

/// Icons and the logo, compiled in so the binary runs from anywhere.
struct Assets;

macro_rules! embedded {
    ($($name:literal),* $(,)?) => {
        &[$((concat!("icons/", $name, ".svg"), include_bytes!(concat!("../assets/icons/", $name, ".svg")) as &[u8])),*]
    };
}

const ICONS: &[(&str, &[u8])] = embedded!(
    "access",
    "arrow-up",
    "attach",
    "audit",
    "back",
    "bell",
    "bot",
    "board",
    "boxes",
    "branch",
    "check",
    "claude",
    "codex",
    "check-done",
    "checklist",
    "chevron-down",
    "chevron-right",
    "chevron-up",
    "clock",
    "close",
    "copy",
    "diff",
    "download",
    "file",
    "filter",
    "folder",
    "folder-ft",
    "github",
    "globe",
    "ignored",
    "import",
    "inbox",
    "info",
    "integrations",
    "keyboard",
    "layers",
    "linear",
    "mic",
    "more",
    "open",
    "paste",
    "pencil",
    "phone",
    "panel-right",
    "plug",
    "plus",
    "pointer",
    "puzzle",
    "reload",
    "reveal",
    "review",
    "search",
    "server",
    "sessions",
    "settings",
    "shield",
    "ship",
    "sidebar-right",
    "slack",
    "split",
    "stop",
    "split-down",
    "swarm",
    "team",
    "terminal",
    "trash",
    "usage",
    "win-max",
    "win-min",
    "win-restore",
);
const LOGO: &[u8] = include_bytes!("../assets/logo.svg");

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        if path == "logo.svg" {
            return Ok(Some(Cow::Borrowed(LOGO)));
        }
        Ok(ICONS
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, b)| Cow::Borrowed(*b)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, _)| SharedString::from(*p))
            .collect())
    }
}

/// Inter and JetBrains Mono, both under the SIL Open Font License.
const FONTS: [&[u8]; 8] = [
    include_bytes!("../assets/fonts/Inter-Italic.ttf"),
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/InterDisplay-SemiBold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf"),
];

/// gpui-component, started with our fonts. With its own choice it looks for a
/// font that can't exist, to see how a missing one looks, and Windows takes
/// more than half a second to say no.
fn components(cx: &mut App) {
    let mut ours = Theme::default();
    ours.font_family = "Inter".into();
    ours.mono_font_family = "JetBrains Mono".into();
    cx.set_global(ours);
    gpui_component::init(cx);
    let all = ThemeRegistry::global(cx);
    let (light, dark) = (
        all.default_light_theme().clone(),
        all.default_dark_theme().clone(),
    );
    let t = Theme::global_mut(cx);
    t.light_theme = light;
    t.dark_theme = dark;
}

/// gpui-component's colours, from the user's theme. Again when it changes.
fn theme(cx: &mut App) {
    let light = mellifer_ui::theme::is_light();
    let mode = if light {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    };
    Theme::change(mode, None, cx);
    let t = Theme::global_mut(cx);
    t.font_family = sans().into();
    t.mono_font_family = mellifer_ui::mono().into();
    t.font_size = mellifer_ui::px(14.);
    t.colors.background = hsla(color::BG);
    t.colors.foreground = hsla(color::INK);
    t.colors.muted_foreground = hsla(color::DIM);
    t.colors.caret = hsla(color::INK);
    t.colors.selection = hsla(color::LINE2);
    t.colors.link = hsla(color::SAGE);
    t.colors.link_hover = hsla(color::INK);
    // Tables in answers, and the colour picker.
    t.colors.table = hsla(color::BG);
    t.colors.table_hover = hsla(color::HOVER);
    t.colors.popover = hsla(color::POP);
    t.colors.popover_foreground = hsla(color::INK);
    // The file editor (editor.rs) on the main card's colours.
    let mut code = (*t.highlight_theme).clone();
    code.style.editor_background = Some(hsla(color::PAN));
    code.style.editor_gutter_background = Some(hsla(color::PAN));
    code.style.editor_foreground = Some(hsla(color::INK2));
    code.style.editor_active_line = Some(hsla(color::RAI));
    code.style.editor_line_number = Some(hsla(color::BORDER_HOLD));
    code.style.editor_active_line_number = Some(hsla(color::INK2));
    t.highlight_theme = std::sync::Arc::new(code);
    // Text views and scrollbars keep their own copy of the theme.
    Theme::sync_base(cx);
}

/// How far the start got, in milliseconds, with `MELLIFER_STAGES` set.
fn stage(what: &str) {
    use std::sync::OnceLock;
    static FROM: OnceLock<Option<std::time::Instant>> = OnceLock::new();
    let from =
        FROM.get_or_init(|| std::env::var_os("MELLIFER_STAGES").map(|_| std::time::Instant::now()));
    if let Some(from) = from {
        eprintln!("{:7.1} ms  {what}", from.elapsed().as_secs_f64() * 1e3);
    }
}

/// For `mellifer-bench`: when the first frame was on screen, and when the first
/// one was that shows what the service knows, in nanoseconds since 1970.
fn report_start(
    file: std::path::PathBuf,
    view: gpui::Entity<view::MainView>,
    ready: bool,
    window: &mut gpui::Window,
) {
    // Runs when the frame before it has been shown.
    window.on_next_frame(move |window, cx| {
        use std::io::Write;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let now = now.unwrap_or_default().as_nanos();
        let first = !file.exists();
        if (first || ready)
            && let Ok(mut f) = std::fs::File::options()
                .create(true)
                .append(true)
                .open(&file)
        {
            // The first frame may show it already.
            for (what, is) in [("window", first), ("ready", ready)] {
                if is {
                    stage(what);
                    let _ = writeln!(f, "{what} {now}");
                }
            }
        }
        if !ready {
            let ready = view.read(cx).model.live.is_some();
            report_start(file, view, ready, window);
        }
    });
}

/// What every window of ours needs: parts, fonts and colours.
fn prepare(cx: &mut App) {
    components(cx);
    stage("components");
    // Not every computer has them, and their stand-ins look nothing alike.
    if let Err(e) = cx
        .text_system()
        .add_fonts(FONTS.map(std::borrow::Cow::Borrowed).to_vec())
    {
        eprintln!("could not load the app's fonts: {e:#}");
    }
    stage("fonts loaded");
    let fonts: Vec<SharedString> = cx
        .text_system()
        .all_font_names()
        .into_iter()
        .map(SharedString::from)
        .collect();
    mellifer_ui::init_fonts(&fonts);
    stage("font names");
    theme(cx);
    stage("theme");
}

fn main() {
    stage("main");
    let args: Vec<String> = std::env::args().collect();
    let demo = args.iter().any(|a| a == "--demo");
    // `--page <name>` and `--overlay help|palette` open the app on a given
    // view, for screenshots and for jumping straight to a page.
    let arg = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1).cloned())
    };
    let start_page = arg("--page").and_then(|p| pages::Page::from_name(&p));
    let start_overlay = arg("--overlay");
    // For screen checks: wind the page's animation clock forward.
    let start_tab = arg("--tab").and_then(|t| {
        ["conversation", "terminal", "browser", "history"]
            .iter()
            .position(|n| n.eq_ignore_ascii_case(&t))
    });
    // `--split 3` opens three more panes, each with another view.
    let start_panes: usize = arg("--split").and_then(|n| n.parse().ok()).unwrap_or(0);
    // `--session <name>` opens one of the demo's sessions.
    let start_session = arg("--session");
    // `--attach <path>` puts a file in the message box, or drops it on the
    // terminal with `--tab terminal`.
    let start_file = arg("--attach").map(std::path::PathBuf::from);
    let start_at: f32 = arg("--at").and_then(|t| t.parse().ok()).unwrap_or(0.);
    let place = || mellifer_update::Place::here();
    if let Some(why) = arg(mellifer_update::finish::TROUBLE).filter(|_| !demo) {
        return trouble::run(why);
    }
    // An update that was cut off is put right first. That starts the app again.
    if !demo && mellifer_update::finish::cut_off(&place()) {
        let away = args.iter().any(|a| a == "--away");
        let how = if away { "--away" } else { "--open" };
        match mellifer_update::finish::hand_over(&place(), &["recover", how]) {
            Ok(()) => return,
            Err(e) => eprintln!("mellifer: {e}"),
        }
    }
    // Closing the window leaves the app running, so starting it again brings
    // that window back. One app for each Mellifer home.
    #[cfg(windows)]
    if !demo {
        let name = mellifer_update::app_name(&mellifer_protocol::home_dir());
        if !mellifer_sys::first_instance(&name) {
            return;
        }
    }
    #[cfg(windows)]
    mellifer_sys::desktop::name_process();
    // After an update that nobody asked for just now: ready, but not in the way.
    let away = !demo && args.iter().any(|a| a == "--away");
    // It asks the service while Windows still sets up the graphics.
    let backend = if demo {
        live::Backend::demo()
    } else {
        live::Backend::live()
    };
    let platform = mellifer_ui::glass::platform(gpui_platform::current_platform(false));
    let app = gpui::Application::with_platform(platform).with_assets(Assets);
    stage("platform");
    #[cfg(target_os = "macos")]
    app.on_reopen(shell::reopen);
    app.run(move |cx: &mut App| {
        stage("running");
        prepare(cx);
        let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // No native title bar: the app draws its own (shell.rs),
                // and on macOS the traffic lights sit at the top of the
                // icon rail.
                titlebar: Some(TitlebarOptions {
                    title: Some(match home::here().filter(|_| !demo) {
                        Some(b) => format!("Mellifer on {b}").into(),
                        None => "Mellifer".into(),
                    }),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(9.), px(12.))),
                }),
                window_min_size: Some(size(px(1100.), px(640.))),
                show: !(away && cfg!(windows)),
                #[cfg(feature = "bench")]
                inactive_frame_interval: None,
                #[cfg(feature = "bench")]
                focus: false,
                ..Default::default()
            },
            move |window, cx| {
                stage("window opened");
                let view = cx.new(|cx| {
                    let mut v = view::MainView::new(backend, window, cx);
                    stage("view");
                    if !demo {
                        shell::stay_open(window, cx);
                        away::start(&mut v, window, cx);
                        // The user's own window looks for new versions.
                        if home::here().is_none() {
                            updates::start(&mut v, window, cx);
                        }
                        if away && cfg!(not(windows)) {
                            shell::put_away(window, cx);
                        }
                    }
                    if let Some(p) = start_page {
                        v.go(p, cx);
                    }
                    if let Some(t) = start_tab {
                        v.set_tab(t, cx);
                    }
                    v.start_split(start_panes, window, cx);
                    let step = pages::FRAME.as_secs_f32();
                    for _ in 0..(start_at / step) as u32 {
                        pages::tick(&mut v, step);
                    }
                    if let Some(s) = start_session {
                        v.select(s, cx);
                    }
                    if let Some(f) = start_file {
                        // Where it goes isn't known before there is a session,
                        // and a shell takes a moment to start.
                        cx.spawn_in(window, async move |v, cx| {
                            let wait = std::time::Duration::from_secs(2);
                            for _ in 0..15 {
                                cx.background_executor().timer(wait).await;
                                let there = v.read_with(cx, |v, _| v.model.session.is_some());
                                if there.unwrap_or(true) {
                                    break;
                                }
                            }
                            cx.background_executor().timer(wait).await;
                            let _ = v.update_in(cx, |v, window, cx| {
                                tabs::take_files(v, vec![f], window, cx)
                            });
                        })
                        .detach();
                    }
                    if let Some(o) = start_overlay.as_deref() {
                        v.open_overlay(o, window, cx);
                    }
                    v
                });
                if let Some(file) = std::env::var_os("MELLIFER_STARTED") {
                    // Known before the first frame is laid out, so it is in it.
                    let ready = view.read(cx).model.live.is_some();
                    report_start(file.into(), view.clone(), ready, window);
                }
                #[cfg(feature = "bench")]
                view.update(cx, |_, cx| bench::start(window, cx));
                let stage = cx.new(|cx| stage::Stage::new(view, cx));
                cx.new(|cx| Root::new(stage, window, cx))
            },
        )
        .detach_and_log_err(cx);
        if !cfg!(feature = "bench") && !away {
            cx.activate(true);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_loads() {
        for (p, _) in ICONS {
            assert!(Assets.load(p).unwrap().is_some());
        }
        assert!(Assets.load("logo.svg").unwrap().is_some());
        assert!(Assets.load("icons/nope.svg").unwrap().is_none());
    }
}
