//! Mellifer desktop app. Talks to melliferd through `mellifer-protocol`;
//! `--demo` shows the prototype's screen with sample data instead.

mod live;
mod model;
mod view;

use std::borrow::Cow;

use gpui::prelude::*;
use gpui::{
    App, AppContext, AssetSource, Bounds, SharedString, TitlebarOptions, WindowBounds,
    WindowOptions, px, size,
};
use gpui_component::{Root, Theme, ThemeMode};
use mellifer_ui::{SANS, color, hsla};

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
    "bot",
    "boxes",
    "branch",
    "check",
    "checklist",
    "chevron-down",
    "chevron-right",
    "chevron-up",
    "close",
    "diff",
    "file",
    "filter",
    "folder-ft",
    "folder",
    "ignored",
    "inbox",
    "info",
    "keyboard",
    "mic",
    "phone",
    "plug",
    "plus",
    "review",
    "search",
    "sessions",
    "settings",
    "ship",
    "split",
    "swarm",
    "team",
    "usage",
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

fn theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    let t = Theme::global_mut(cx);
    t.font_family = SANS.into();
    t.mono_font_family = mellifer_ui::mono().into();
    t.font_size = px(14.);
    t.colors.background = hsla(color::BG);
    t.colors.foreground = hsla(color::INK);
    t.colors.muted_foreground = hsla(color::DIM);
    t.colors.caret = hsla(color::INK);
    t.colors.selection = hsla(color::LINE2);
}

fn main() {
    let demo = std::env::args().any(|a| a == "--demo");
    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            gpui_component::init(cx);
            let fonts: Vec<SharedString> = cx
                .text_system()
                .all_font_names()
                .into_iter()
                .map(SharedString::from)
                .collect();
            mellifer_ui::init_fonts(&fonts);
            theme(cx);

            let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Mellifer".into()),
                        appears_transparent: false,
                        traffic_light_position: None,
                    }),
                    window_min_size: Some(size(px(1100.), px(640.))),
                    ..Default::default()
                },
                move |window, cx| {
                    let backend = if demo {
                        live::Backend::demo()
                    } else {
                        live::Backend::live()
                    };
                    let view = cx.new(|cx| view::MainView::new(backend, window, cx));
                    cx.new(|cx| Root::new(view, window, cx))
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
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
