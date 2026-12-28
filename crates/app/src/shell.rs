//! The window itself: Mellifer's own title bar on Windows and Linux (macOS
//! has its traffic lights), and staying open. Closing the window puts it away;
//! only Quit ends the app. On Windows it goes to the notification area, on
//! macOS to the Dock, on Linux it is minimised.

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, WindowControlArea, div, img,
    prelude::FluentBuilder,
};
use mellifer_ui::{c, color::*, icon, px};

use crate::pages::drag_space;
use crate::view::MainView;

pub const TITLE_BAR_H: f32 = 40.;
/// macOS draws its window buttons over the icon rail instead.
pub const TITLE_BAR: bool = !cfg!(target_os = "macos");

fn control(
    id: &'static str,
    glyph: &'static str,
    area: WindowControlArea,
    f: fn(&mut Window, &mut App),
) -> impl IntoElement {
    let close = area == WindowControlArea::Close;
    div()
        .id(id)
        .w(px(46.))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .hover(move |s| s.bg(c(if close { 0xC42B1C } else { HI })))
        .child(icon(glyph, 14., INK2))
        // Windows acts on the area itself, which also gives snap layouts.
        .map(|d| {
            if cfg!(windows) {
                d.window_control_area(area)
            } else {
                d.on_click(move |_: &ClickEvent, window, cx| f(window, cx))
            }
        })
}

/// The part of the bar that moves the window.
pub fn drag_area() -> Div {
    drag_space().when(cfg!(windows), |d| {
        d.window_control_area(WindowControlArea::Drag)
    })
}

/// The bar across the top of every page, with the page's own `row` in it.
pub fn title_bar(row: Option<AnyElement>, window: &Window) -> Div {
    let bar = div()
        .h(px(TITLE_BAR_H))
        .w_full()
        .flex_none()
        .flex()
        .items_center()
        .border_b_1()
        .border_color(c(LINE))
        .child(
            div()
                .w(px(crate::view::RAIL_W))
                .flex()
                .justify_center()
                .child(img("logo.svg").size(px(18.))),
        )
        .children(crate::home::badge())
        .child(row.unwrap_or_else(|| drag_area().into_any_element()));
    bar.child(control(
        "win-min",
        "win-min",
        WindowControlArea::Min,
        |w, _| w.minimize_window(),
    ))
    .child(control(
        "win-max",
        if window.is_maximized() {
            "win-restore"
        } else {
            "win-max"
        },
        WindowControlArea::Max,
        |w, _| w.zoom_window(),
    ))
    .child(control(
        "win-close",
        "close",
        WindowControlArea::Close,
        put_away,
    ))
}

/// The window's close button: put the window away, or quit if the user wants
/// that.
fn close(view: &gpui::WeakEntity<MainView>, window: &mut Window, cx: &mut App) {
    if !crate::prefs::CLOSE.is("quit") {
        return put_away(window, cx);
    }
    let may = view.update(cx, |v, cx| crate::editor::may_quit(v, window, cx));
    if may.unwrap_or(true) {
        quit(cx);
    }
}

pub(crate) fn put_away(window: &mut Window, cx: &mut App) {
    #[cfg(windows)]
    {
        let _ = cx;
        // Without the tray icon there would be no way back to it.
        match hwnd(window) {
            Some(h) if tray::ready() => mellifer_sys::hide_window(h),
            _ => window.minimize_window(),
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = window;
        cx.hide();
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = cx;
        window.minimize_window();
    }
}

#[cfg(windows)]
fn hwnd(window: &Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// Is the window put away, and not just behind another?
pub fn is_away(window: &Window) -> bool {
    #[cfg(windows)]
    if let Some(h) = hwnd(window) {
        return !mellifer_sys::is_shown(h);
    }
    let _ = window;
    false
}

/// End the app. Whoever calls has asked `editor::may_quit`.
pub fn quit(cx: &mut App) {
    #[cfg(windows)]
    tray::remove();
    cx.quit();
}

/// Does the user work in this window right now?
pub fn in_front(window: &Window) -> bool {
    #[cfg(windows)]
    if let Some(h) = hwnd(window) {
        return mellifer_sys::in_front(h);
    }
    window.is_window_active()
}

/// Bring the window back.
pub(crate) fn show(window: &mut Window) {
    #[cfg(windows)]
    if let Some(h) = hwnd(window) {
        mellifer_sys::show_window(h);
    }
    window.activate_window();
}

/// Put `n`, the number of things that need the user, on the taskbar button and
/// the icon in the notification area; 0 takes it off.
pub fn show_count(n: usize, window: &Window) {
    #[cfg(windows)]
    {
        let picture = (n > 0).then(|| tray::badge(n));
        let says = if n > 0 {
            format!("{n} waiting for you")
        } else {
            String::new()
        };
        if let Some(h) = hwnd(window) {
            let picture = picture.as_deref().map(|p| (p, 32));
            if let Err(e) = mellifer_sys::desktop::badge(h, picture, &says) {
                eprintln!("mellifer: no taskbar badge: {e}");
            }
        }
        tray::count(n, &says);
    }
    #[cfg(not(windows))]
    let _ = (n, window);
}

/// Keep the app open when its window is closed.
pub fn stay_open(window: &mut Window, cx: &mut Context<MainView>) {
    let view = cx.weak_entity();
    window.on_window_should_close(cx, move |window, cx| {
        close(&view, window, cx);
        false
    });
    #[cfg(windows)]
    tray::start(window, cx);
}

#[cfg(windows)]
mod tray {
    use std::cell::RefCell;
    use std::time::Duration;

    use gpui::{Context, Window};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem};
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    use crate::view::MainView;

    /// 32×32 RGBA of assets/logo.svg on black.
    const LOGO: &[u8] = include_bytes!("../assets/tray.rgba");

    thread_local! {
        /// Dropping it takes the icon away.
        static ICON: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
    }

    pub fn ready() -> bool {
        ICON.with_borrow(Option::is_some)
    }

    pub fn remove() {
        ICON.set(None);
    }

    /// 0 to 9, then `+`: five bits a row, from the top.
    const GLYPHS: [[u8; 7]; 11] = [
        [14, 17, 17, 17, 17, 17, 14],
        [4, 12, 4, 4, 4, 4, 14],
        [14, 17, 1, 2, 4, 8, 31],
        [14, 17, 1, 6, 1, 17, 14],
        [2, 6, 10, 18, 31, 2, 2],
        [31, 16, 30, 1, 1, 17, 14],
        [6, 8, 16, 30, 17, 17, 14],
        [31, 1, 2, 4, 4, 4, 4],
        [14, 17, 17, 14, 17, 17, 14],
        [14, 17, 17, 15, 1, 2, 12],
        [0, 4, 4, 31, 4, 4, 0],
    ];

    /// 32×32 RGBA: `n` in black on a disc in the user's accent.
    pub fn badge(n: usize) -> Vec<u8> {
        let col = mellifer_ui::c(mellifer_ui::color::SAGE);
        let col = [col.r, col.g, col.b].map(|v| (v * 255.) as u8);
        let mut out = vec![0; 32 * 32 * 4];
        for y in 0..32 {
            for x in 0..32 {
                let (dx, dy) = (x as f32 - 15.5, y as f32 - 15.5);
                let edge = (16. - (dx * dx + dy * dy).sqrt()).clamp(0., 1.);
                let at = (y * 32 + x) * 4;
                out[at..at + 3].copy_from_slice(&col);
                out[at + 3] = (edge * 255.) as u8;
            }
        }
        let (glyphs, big): (&[usize], usize) = match n {
            0..=9 => (&[n], 3),
            _ => (&[9, 10], 2),
        };
        let wide = glyphs.len() * 6 * big - big;
        let (left, top) = ((32 - wide) / 2, (32 - 7 * big) / 2);
        for (i, g) in glyphs.iter().enumerate() {
            for y in 0..7 * big {
                for x in 0..5 * big {
                    if GLYPHS[*g][y / big] >> (4 - x / big) & 1 == 1 {
                        let at = ((top + y) * 32 + left + i * 6 * big + x) * 4;
                        out[at..at + 3].fill(0);
                    }
                }
            }
        }
        out
    }

    /// The logo with a dot in its corner while something waits.
    pub fn count(n: usize, says: &str) {
        let mut all = LOGO.to_vec();
        if n > 0 {
            let dot = badge(8);
            for y in 0..14 {
                for x in 0..14 {
                    // The disc at a smaller size, from its top left quarter.
                    let (dx, dy) = (x as f32 - 6.5, y as f32 - 6.5);
                    let far = (dx * dx + dy * dy).sqrt();
                    let at = ((y + 18) * 32 + x + 18) * 4;
                    if far < 5.5 {
                        all[at..at + 3].copy_from_slice(&dot[..3]);
                        all[at + 3] = 255;
                    } else if far < 7. {
                        all[at..at + 4].copy_from_slice(&[0, 0, 0, 255]);
                    }
                }
            }
        }
        ICON.with_borrow(|i| {
            let Some(i) = i else { return };
            let tip = if n > 0 {
                format!("Mellifer: {says}")
            } else {
                "Mellifer".into()
            };
            let _ = i.set_tooltip(Some(tip));
            if let Ok(icon) = Icon::from_rgba(all, 32, 32) {
                let _ = i.set_icon(Some(icon));
            }
        });
    }

    fn build() -> anyhow::Result<TrayIcon> {
        let menu = Menu::new();
        menu.append(&MenuItem::with_id("open", "Open Mellifer", true, None))?;
        menu.append(&MenuItem::with_id("quit", "Quit Mellifer", true, None))?;
        Ok(TrayIconBuilder::new()
            .with_tooltip("Mellifer")
            .with_icon(Icon::from_rgba(LOGO.to_vec(), 32, 32)?)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?)
    }

    pub fn start(window: &mut Window, cx: &mut Context<MainView>) {
        match build() {
            Ok(t) => ICON.set(Some(t)),
            Err(e) => eprintln!("mellifer: no notification area icon: {e}"),
        }
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                // Starting Mellifer again shows this window.
                let mut open = mellifer_sys::started_again();
                // The installer and the uninstaller ask for it.
                let mut quit = mellifer_sys::quit_asked();
                while let Ok(e) = TrayIconEvent::receiver().try_recv() {
                    open |= matches!(
                        e,
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        }
                    );
                }
                while let Ok(e) = MenuEvent::receiver().try_recv() {
                    match e.id.0.as_str() {
                        "open" => open = true,
                        "quit" => quit = true,
                        _ => {}
                    }
                }
                let alive = this.update_in(cx, |this, window, cx| {
                    if quit && !crate::editor::may_quit(this, window, cx) {
                        super::show(window);
                    } else if quit {
                        ICON.set(None);
                        cx.quit();
                    } else if open {
                        super::show(window);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn the_icon_is_32_by_32() {
            assert_eq!(super::LOGO.len(), 32 * 32 * 4);
        }

        #[test]
        fn a_badge_has_a_number_in_its_middle() {
            for n in [1, 9, 10, 400] {
                let b = super::badge(n);
                assert_eq!(b.len(), 32 * 32 * 4);
                assert_eq!(b[3], 0, "the corner is clear");
                let ink = b.chunks(4).filter(|p| p[..] == [0, 0, 0, 255]).count();
                assert!(ink > 50, "{n}: {ink}");
            }
            assert_eq!(super::badge(10), super::badge(400));
        }
    }
}

/// macOS: a click on the Dock icon brings the window back.
#[cfg(target_os = "macos")]
pub fn reopen(cx: &mut App) {
    for w in cx.windows() {
        let _ = w.update(cx, |_, window, _| show(window));
    }
}
