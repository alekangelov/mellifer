//! What Windows wants to know of an installed app: the entry in the start
//! menu, the one in the list of installed apps, and a few questions. All of it
//! is the user's own (`HKEY_CURRENT_USER`), so nothing needs an administrator.
#![allow(unsafe_code)] // COM and the registry have no safe wrappers.

use std::io;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RRF_RT_REG_SZ, RegDeleteTreeW, RegGetValueW,
    RegSetKeyValueW,
};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    IDNO, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_SETFOREGROUND,
    MB_YESNO, MB_YESNOCANCEL, MESSAGEBOX_STYLE, MessageBoxW,
};
use windows::core::{HSTRING, Interface};

/// Make or replace the shortcut `link`, which starts `target` as the app
/// `app_id`.
pub fn shortcut(link: &Path, target: &Path, app_id: &str, about: &str) -> io::Result<()> {
    let make = || -> windows::core::Result<()> {
        // SAFETY: plain COM calls on this thread; every string outlives the
        // call it is passed to.
        unsafe {
            // Already set up on this thread is fine too.
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            l.SetPath(&HSTRING::from(target))?;
            l.SetDescription(&HSTRING::from(about))?;
            let p: IPropertyStore = l.cast()?;
            p.SetValue(&PKEY_AppUserModel_ID, &PROPVARIANT::from(app_id))?;
            p.Commit()?;
            l.cast::<IPersistFile>()?.Save(&HSTRING::from(link), true)
        }
    };
    make().map_err(Into::into)
}

/// The user's own start menu.
pub fn start_menu() -> Option<PathBuf> {
    let d = std::env::var_os("APPDATA")?;
    Some(Path::new(&d).join(r"Microsoft\Windows\Start Menu\Programs"))
}

pub enum Value<'a> {
    Text(&'a str),
    Number(u32),
}

/// Set a value under `HKEY_CURRENT_USER`.
pub fn set(key: &str, name: &str, value: &Value) -> io::Result<()> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let put = |kind: u32, data: *const core::ffi::c_void, bytes: usize| {
        // SAFETY: the strings end in a NUL and outlive the call; `bytes` is
        // the size of what `data` shows.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &key,
                &name,
                kind,
                Some(data),
                bytes as u32,
            )
        }
    };
    let r = match value {
        Value::Text(t) => {
            let t = HSTRING::from(*t);
            put(REG_SZ.0, t.as_ptr().cast(), (t.len() + 1) * 2)
        }
        Value::Number(n) => put(REG_DWORD.0, (&raw const *n).cast(), 4),
    };
    r.ok().map_err(Into::into)
}

/// A text under `HKEY_CURRENT_USER`, if it is there.
pub fn get(key: &str, name: &str) -> Option<String> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let mut buf = [0u16; 1024];
    let mut size = size_of_val(&buf) as u32;
    // SAFETY: `size` is the buffer's, and the call ends the text with a NUL.
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&raw mut size),
        )
    };
    r.is_ok().then(|| {
        let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n])
    })
}

/// Take a key with all in it away. Fine if it isn't there.
pub fn forget(key: &str) -> io::Result<()> {
    // SAFETY: the string ends in a NUL and outlives the call.
    let r = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)) };
    if r == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    r.ok().map_err(Into::into)
}

/// From now on, libraries come from Windows' own folder only. The installer
/// runs where downloads are, and anybody can have put something beside it.
pub fn only_system_libraries() {
    use windows_sys::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
    };
    // SAFETY: a plain call without pointers.
    unsafe {
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

/// Delete `file`, a program that still runs, when the user signs in next.
pub fn delete_later(file: &Path) {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let cmd = system_folder().join("cmd.exe");
    let line = format!("\"{}\" /d /c del /q \"{}\"", cmd.display(), file.display());
    let key = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
    let _ = set(key, &name, &Value::Text(&line));
}

fn system_folder() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Path::new(&root).join("System32")
}

/// The user's own number, as `S-1-5-21-…`.
fn my_sid() -> io::Result<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // Aligned as the struct at its beginning wants it.
    let mut buf = [0u64; 32];
    let mut token: HANDLE = std::ptr::null_mut();
    let mut size = 0;
    // SAFETY: the token is closed once; `buf` is as large as is said and
    // outlives the pointer into it.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            &raw mut size,
        );
        let e = io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(e);
        }
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let mut text = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &raw mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let n = (0..).take_while(|i| *text.add(*i) != 0).count();
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
        LocalFree(text.cast());
        Ok(s)
    }
}

/// Make the folder `dir`, which only this user, administrators and the system
/// can see and change. An error if it is there, or if the drive keeps no
/// rights.
pub fn own_folder(dir: &Path) -> io::Result<()> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateDirectoryW, GetVolumeInformationW, GetVolumePathNameW,
    };
    use windows_sys::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;

    let at = HSTRING::from(dir);
    let who = ["SY", "BA", &my_sid()?].map(|w| format!("(A;OICI;FA;;;{w})"));
    let rights = HSTRING::from(format!("D:P{}", who.concat()));
    let (mut volume, mut flags) = ([0u16; 512], 0);
    let none = std::ptr::null_mut();
    // SAFETY: every string ends in a NUL and outlives the call; sizes are the
    // buffers'; the descriptor is freed once, after its last use.
    unsafe {
        if GetVolumePathNameW(at.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) == 0
            || GetVolumeInformationW(
                volume.as_ptr(),
                none,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &raw mut flags,
                none,
                0,
            ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        if flags & FILE_PERSISTENT_ACLS == 0 {
            return Err(io::Error::other("this drive keeps no rights"));
        }
        let mut sd = std::ptr::null_mut();
        let r = ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rights.as_ptr(),
            SDDL_REVISION_1,
            &raw mut sd,
            std::ptr::null_mut(),
        );
        if r == 0 {
            return Err(io::Error::last_os_error());
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let made = CreateDirectoryW(at.as_ptr(), &raw const sa);
        let e = io::Error::last_os_error();
        LocalFree(sd);
        if made == 0 { Err(e) } else { Ok(()) }
    }
}

fn message(title: &str, text: &str, how: MESSAGEBOX_STYLE) -> i32 {
    // SAFETY: both strings outlive the call, which returns when it is closed.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(title),
            how | MB_SETFOREGROUND,
        )
        .0
    }
}

pub fn say(title: &str, text: &str, bad: bool) {
    let icon = if bad {
        MB_ICONERROR
    } else {
        MB_ICONINFORMATION
    };
    message(title, text, MB_OK | icon);
}

pub fn yes(title: &str, text: &str) -> bool {
    message(title, text, MB_YESNO | MB_ICONQUESTION) == IDYES.0
}

/// Yes, no, or `None` for neither.
pub fn choose(title: &str, text: &str) -> Option<bool> {
    match message(title, text, MB_YESNOCANCEL | MB_ICONQUESTION) {
        x if x == IDYES.0 => Some(true),
        x if x == IDNO.0 => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_come_and_go() {
        let key = format!(r"Software\mellifer-test-setup-{}", std::process::id());
        assert_eq!(get(&key, "a"), None);
        forget(&key).unwrap();
        set(&key, "a", &Value::Text("ä b")).unwrap();
        set(&key, "n", &Value::Number(7)).unwrap();
        assert_eq!(get(&key, "a").as_deref(), Some("ä b"));
        assert_eq!(get(&key, "n"), None, "not a text");
        forget(&key).unwrap();
        assert_eq!(get(&key, "a"), None);
    }

    #[test]
    fn a_folder_of_ones_own_lets_nobody_else_in() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("own");
        own_folder(&d).unwrap();
        assert!(own_folder(&d).is_err(), "it is there");
        std::fs::write(d.join("a.txt"), "x").unwrap();
        let rights = |p: &Path| {
            let c = std::process::Command::new(system_folder().join("icacls.exe"))
                .arg(p)
                .arg("/save")
                .arg(t.path().join("acl"))
                .output();
            assert!(c.unwrap().status.success());
            let b = std::fs::read(t.path().join("acl")).unwrap();
            let b: Vec<u16> = b
                .as_chunks()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            String::from_utf16_lossy(&b)
        };
        for p in [d.clone(), d.join("a.txt")] {
            let said = rights(&p);
            assert_eq!(said.matches("(A;").count(), 3, "{said}");
            // Windows writes its built-in administrator, number 500, as LA.
            let me = my_sid().unwrap();
            let short = me.ends_with("-500") && said.contains(";;;LA)");
            assert!(said.contains(&me) || short, "{said}");
        }
    }

    #[test]
    fn a_shortcut_is_made_and_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("It’s a test.lnk");
        for _ in 0..2 {
            shortcut(&link, &std::env::current_exe().unwrap(), "Test.App", "x").unwrap();
        }
        assert!(std::fs::metadata(&link).unwrap().len() > 100);
    }
}
