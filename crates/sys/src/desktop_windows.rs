#![allow(unsafe_code)] // COM and the registry have no safe wrappers.

use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::sync::Mutex;

use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager, ToastTemplateType};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
use windows::Win32::UI::Shell::{
    ITaskbarList3, SetCurrentProcessExplicitAppUserModelID, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon, HICON, ICONINFO};
use windows::core::{HSTRING, IInspectable, PCWSTR};

pub const NOTIFIES: bool = true;

/// Windows lists our notifications, and the user's choices about them, under
/// this name.
const APP_ID: &str = crate::product::WINDOWS_ID;
const GROUP: &str = "mellifer";

/// The notifications whose clicks we still want to hear of: a dropped one has
/// no handler any more.
static SHOWN: Mutex<VecDeque<(String, ToastNotification)>> = Mutex::new(VecDeque::new());
const KEEP: usize = 30;
static CLICKED: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn set(name: &str, value: &str) -> io::Result<()> {
    let key = HSTRING::from(format!(r"Software\Classes\AppUserModelId\{APP_ID}"));
    let (name, value) = (HSTRING::from(name), HSTRING::from(value));
    let bytes = (value.len() + 1) * 2;
    // SAFETY: all three are NUL-terminated and outlive the call; `bytes`
    // counts the NUL.
    let r = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            REG_SZ.0,
            Some(value.as_ptr().cast()),
            bytes as u32,
        )
    };
    r.ok().map_err(Into::into)
}

/// Tell Windows our name and picture. Without this an app that wasn't
/// installed by a package can't notify.
pub fn register_notifications(name: &str, picture: &Path) -> io::Result<()> {
    set("DisplayName", name)?;
    set("IconUri", &picture.to_string_lossy())
}

/// Say which app this process is, before it has a window. The taskbar then
/// pins the start menu's entry, which outlives a version, and not this file.
pub fn name_process() {
    // SAFETY: a plain call with a NUL-terminated string.
    let _ = unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(APP_ID)) };
}

/// Windows takes at most 64 characters.
fn tag(key: &str) -> HSTRING {
    HSTRING::from(key.chars().take(64).collect::<String>())
}

/// Show a notification. It replaces the last one with the same `key`, and a
/// click on it comes back from [`notification_clicked`].
pub fn notify(key: &str, title: &str, text: &str) -> io::Result<()> {
    let show = || -> windows::core::Result<()> {
        let xml: XmlDocument =
            ToastNotificationManager::GetTemplateContent(ToastTemplateType::ToastText02)?;
        let lines = xml.GetElementsByTagName(&HSTRING::from("text"))?;
        for (i, t) in [title, text].into_iter().enumerate() {
            // A text node: nothing in it is taken for markup.
            let node = xml.CreateTextNode(&HSTRING::from(t))?;
            lines.Item(i as u32)?.AppendChild(&node)?;
        }
        let toast = ToastNotification::CreateToastNotification(&xml)?;
        toast.SetTag(&tag(key))?;
        toast.SetGroup(&HSTRING::from(GROUP))?;
        let k = key.to_string();
        toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
            move |_, _| {
                lock(&CLICKED).push_back(k.clone());
                Ok(())
            },
        ))?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?
            .Show(&toast)?;
        let mut shown = lock(&SHOWN);
        shown.retain(|(k, _)| k != key);
        shown.push_back((key.to_string(), toast));
        if shown.len() > KEEP {
            shown.pop_front();
        }
        Ok(())
    };
    show().map_err(Into::into)
}

/// Take a notification back: the user has seen what it was about.
pub fn take_back(key: &str) {
    let mut shown = lock(&SHOWN);
    let had = shown.len();
    shown.retain(|(k, _)| k != key);
    if shown.len() == had {
        return;
    }
    drop(shown);
    let _ = ToastNotificationManager::History().and_then(|h| {
        h.RemoveGroupedTagWithId(&tag(key), &HSTRING::from(GROUP), &HSTRING::from(APP_ID))
    });
}

/// The key of a notification that was clicked since the last call.
pub fn notification_clicked() -> Option<String> {
    lock(&CLICKED).pop_front()
}

/// An icon from `size`×`size` RGBA pixels. The caller destroys it.
fn icon(rgba: &[u8], size: u32) -> io::Result<HICON> {
    if rgba.len() != (size * size * 4) as usize {
        return Err(io::Error::other("not the size it says"));
    }
    let bgra: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|[r, g, b, a]| [*b, *g, *r, *a])
        .collect();
    let mask = vec![0u8; (size * size.div_ceil(16) * 2) as usize];
    let n = size as i32;
    // SAFETY: both buffers hold the whole bitmap and outlive the calls, which
    // copy them; the bitmaps are deleted after the icon has its own.
    unsafe {
        let color = CreateBitmap(n, n, 1, 32, Some(bgra.as_ptr().cast()));
        let mask = CreateBitmap(n, n, 1, 1, Some(mask.as_ptr().cast()));
        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: true.into(),
            hbmMask: mask,
            hbmColor: color,
            ..Default::default()
        });
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon.map_err(Into::into)
    }
}

/// Put a small picture (RGBA, `size` pixels each way) on the window's taskbar
/// button, or take it off. `says` is for screen readers. Call it on the
/// window's thread, and again when the button is new: after the window was
/// hidden, or the taskbar restarted.
pub fn badge(hwnd: isize, picture: Option<(&[u8], u32)>, says: &str) -> io::Result<()> {
    let icon = picture.map(|(p, size)| icon(p, size)).transpose()?;
    let says = HSTRING::from(says);
    // SAFETY: plain COM calls; a stale window only makes them fail, and the
    // taskbar keeps its own copy of the icon.
    unsafe {
        let r = CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            .and_then(|t| {
                t.HrInit()?;
                t.SetOverlayIcon(
                    HWND(hwnd as *mut _),
                    icon.unwrap_or_default(),
                    PCWSTR(says.as_ptr()),
                )
            });
        if let Some(i) = icon {
            let _ = DestroyIcon(i);
        }
        r.map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_need_all_their_pixels() {
        assert!(icon(&[0; 16], 32).is_err());
        let i = icon(&[255; 32 * 32 * 4], 32).unwrap();
        // SAFETY: made above and used nowhere else.
        unsafe { DestroyIcon(i) }.unwrap();
    }

    #[test]
    fn keys_fit_in_a_tag() {
        assert_eq!(tag("chat:7").to_string(), "chat:7");
        assert_eq!(tag(&"é".repeat(100)).to_string().chars().count(), 64);
    }

    #[test]
    fn nothing_was_clicked_or_shown() {
        // Neither asks Windows for anything.
        take_back("chat:0");
        assert_eq!(notification_clicked(), None);
    }
}
