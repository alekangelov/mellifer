//! The window when a change of versions was cut off and neither version can be
//! started: what is wrong, what to do, and trying again. It asks no service
//! and reads no chats, for the database may not be where it belongs.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    App, AppContext, Bounds, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement, Styled, TaskExt, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, px as raw, size,
};
use mellifer_ui::{BtnKind, button_sm, c, color::*, px, sans, text, ts};
use mellifer_update::{NAME, Place};

struct Trouble {
    why: String,
    home: PathBuf,
}

pub fn run(why: String) {
    let home = mellifer_protocol::home_dir();
    #[cfg(windows)]
    {
        // The app itself must be able to start while this is open.
        let name = format!("{}-trouble", mellifer_update::app_name(&home));
        if !mellifer_sys::first_instance(&name) {
            return;
        }
        mellifer_sys::desktop::name_process();
    }
    let platform = mellifer_ui::glass::platform(gpui_platform::current_platform(false));
    let app = gpui::Application::with_platform(platform).with_assets(crate::Assets);
    app.run(move |cx: &mut App| {
        crate::prepare(cx);
        let bounds = Bounds::centered(None, size(raw(520.), raw(300.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(NAME.into()),
                ..Default::default()
            }),
            is_resizable: false,
            ..Default::default()
        };
        cx.open_window(options, |window, cx| {
            window.on_window_should_close(cx, |_, cx| {
                cx.quit();
                true
            });
            cx.new(|cx| {
                watch(window, cx);
                Trouble { why, home }
            })
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

/// It goes by itself when somebody else has put it right.
fn watch(window: &mut Window, cx: &mut Context<Trouble>) {
    cx.spawn_in(window, async move |this, cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let alive = this.update_in(cx, |_, window, cx| {
                #[cfg(windows)]
                if mellifer_sys::started_again() {
                    crate::shell::show(window);
                }
                let _ = window;
                if Place::here().state().pending.is_none() {
                    cx.quit();
                }
            });
            if alive.is_err() {
                break;
            }
        }
    })
    .detach();
}

/// As if the user had started Mellifer once more.
fn again(cx: &mut App) {
    let mut c = std::process::Command::new(Place::here().opener());
    match c.spawn() {
        Ok(_) => cx.quit(),
        Err(e) => eprintln!("mellifer: {e}"),
    }
}

impl Render for Trouble {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let home = self.home.clone();
        let where_ = format!(
            "Your chats are in {} and nothing in there was deleted.",
            mellifer_sys::tilde(&home)
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(28.))
            .bg(c(BG))
            .font_family(sans())
            .child(
                text(format!("{NAME} can’t open yet"), 17., INK).font_weight(FontWeight::SEMIBOLD),
            )
            .child(text(self.why.clone(), 13., INK).line_height(ts(20.)))
            .child(text(where_, 12., MUTE).line_height(ts(18.)))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        button_sm(BtnKind::Primary)
                            .child("Try again")
                            .id("again")
                            .cursor_pointer()
                            .on_click(|_: &ClickEvent, _, cx| again(cx)),
                    )
                    .child(
                        button_sm(BtnKind::Default)
                            .child("Show the folder")
                            .id("folder")
                            .cursor_pointer()
                            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                cx.reveal_path(&home.join("mellifer.db"));
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        button_sm(BtnKind::Ghost)
                            .child("Quit")
                            .id("quit")
                            .cursor_pointer()
                            .on_click(|_: &ClickEvent, _, cx| cx.quit()),
                    ),
            )
    }
}
