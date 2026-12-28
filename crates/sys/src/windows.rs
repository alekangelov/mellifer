#![allow(unsafe_code)] // std has no safe wrapper for these few Win32 calls.

use std::io;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HANDLE_FLAG_INHERIT,
    INVALID_HANDLE_VALUE, SetHandleInformation, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Console::{
    AttachConsole, CTRL_C_EVENT, FreeConsole, GenerateConsoleCtrlEvent, GetStdHandle,
    STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Power::{
    ES_CONTINUOUS, ES_SYSTEM_REQUIRED, GetSystemPowerStatus, SYSTEM_POWER_STATUS,
    SetThreadExecutionState,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateEventW, EVENT_MODIFY_STATE, OpenEventW, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, SetEvent, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, GetForegroundWindow, IsWindowVisible, SW_HIDE, SW_SHOW,
    ShowWindowAsync,
};

pub fn free_space(dir: &std::path::Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: `wide` ends in a NUL; what isn't asked for may be null.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

pub fn idle() -> Option<std::time::Duration> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut last = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `last` says its own size and outlives the call.
    let now = unsafe {
        if GetLastInputInfo(&mut last) == 0 {
            return None;
        }
        GetTickCount()
    };
    // Both start again at 0 after 49 days.
    let ms = now.wrapping_sub(last.dwTime);
    Some(std::time::Duration::from_millis(ms.into()))
}

/// Hide a window of ours, also from the taskbar.
pub fn hide_window(hwnd: isize) {
    // SAFETY: a stale handle only makes the call fail.
    unsafe { ShowWindowAsync(hwnd as _, SW_HIDE) };
}

/// Is it the window the user works in? A window that was hidden or put behind
/// another can still be the active one of its own program.
pub fn in_front(hwnd: isize) -> bool {
    // SAFETY: neither takes a pointer; a stale handle only answers no.
    unsafe { GetForegroundWindow() == hwnd as _ && IsWindowVisible(hwnd as _) != 0 }
}

/// Is it on screen or on the taskbar, not hidden?
pub fn is_shown(hwnd: isize) -> bool {
    // SAFETY: as above.
    unsafe { IsWindowVisible(hwnd as _) != 0 }
}

/// Show a window [`hide_window`] hid.
pub fn show_window(hwnd: isize) {
    // SAFETY: as above.
    unsafe { ShowWindowAsync(hwnd as _, SW_SHOW) };
}

/// Set when the app is started again while it runs.
static AGAIN: OnceLock<usize> = OnceLock::new();

/// Whether this is the first app with this `name` in the user's session. If
/// not, the first one is told (see [`started_again`]) and this one should
/// leave. One that is just ending still has the name for some seconds and
/// takes no notice: then this one waits for it.
pub fn first_instance(name: &str) -> bool {
    first_within(name, std::time::Duration::from_secs(12))
}

fn first_within(name: &str, at_most: std::time::Duration) -> bool {
    let wide: Vec<u16> = format!("Local\\mellifer-app-{name}")
        .encode_utf16()
        .chain([0])
        .collect();
    let end = std::time::Instant::now() + at_most;
    let mut told = false;
    loop {
        // SAFETY: `wide` ends in a NUL and outlives the call; the handle is
        // checked, and closed unless we keep it.
        unsafe {
            let h = CreateEventW(std::ptr::null(), 0, 0, wide.as_ptr());
            if h.is_null() {
                return true;
            }
            if GetLastError() != ERROR_ALREADY_EXISTS {
                let _ = AGAIN.set(h as usize);
                let quit = CreateEventW(std::ptr::null(), 0, 0, quit_event(name).as_ptr());
                if !quit.is_null() {
                    let _ = QUIT.set(quit as usize);
                }
                return true;
            }
            // It resets the event when it notices.
            if told && WaitForSingleObject(h, 0) != WAIT_OBJECT_0 {
                CloseHandle(h);
                return false;
            }
            // We were just started by the user, so we may pass the focus on.
            AllowSetForegroundWindow(ASFW_ANY);
            SetEvent(h);
            told = true;
            // Not held while we wait, or the name would never be free.
            CloseHandle(h);
        }
        if std::time::Instant::now() > end {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

/// Set when somebody asks the app with this `name` to end: an update, or the
/// uninstaller.
static QUIT: OnceLock<usize> = OnceLock::new();

fn quit_event(name: &str) -> Vec<u16> {
    let name = format!("Local\\mellifer-quit-{name}");
    name.encode_utf16().chain([0]).collect()
}

/// Ask the app with this `name` to end. False if none runs, or it is too old
/// to listen.
pub fn ask_to_quit(name: &str) -> bool {
    let wide = quit_event(name);
    // SAFETY: `wide` ends in a NUL; the handle is checked and closed.
    unsafe {
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, wide.as_ptr());
        if h.is_null() {
            return false;
        }
        AllowSetForegroundWindow(ASFW_ANY);
        SetEvent(h);
        CloseHandle(h);
    }
    true
}

/// Does an app with this `name` run that [`ask_to_quit`] reaches?
pub fn app_listens(name: &str) -> bool {
    let wide = quit_event(name);
    // SAFETY: as above.
    unsafe {
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, wide.as_ptr());
        if !h.is_null() {
            CloseHandle(h);
        }
        !h.is_null()
    }
}

/// Somebody asked us to end since the last call.
pub fn quit_asked() -> bool {
    // SAFETY: the handle stays open as long as the process.
    QUIT.get()
        .is_some_and(|h| unsafe { WaitForSingleObject(*h as HANDLE, 0) } == WAIT_OBJECT_0)
}

/// Ctrl-C is for the program we wait for, not for us.
pub fn leave_ctrl_c() {
    unsafe extern "system" fn taken(_: u32) -> i32 {
        1
    }
    // SAFETY: the handler touches nothing. A handler isn't inherited, unlike
    // the flag that ignores Ctrl-C.
    unsafe { SetConsoleCtrlHandler(Some(taken), 1) };
}

/// The app was started again since the last call.
pub fn started_again() -> bool {
    // SAFETY: the handle stays open as long as the process.
    AGAIN
        .get()
        .is_some_and(|h| unsafe { WaitForSingleObject(*h as HANDLE, 0) } == WAIT_OBJECT_0)
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// `CREATE_NO_WINDOW` gives the child a hidden console of its own. Not
/// `CREATE_NEW_PROCESS_GROUP`: that makes the child ignore Ctrl-C.
pub fn isolate(cmd: &mut Command) -> &mut Command {
    cmd.creation_flags(CREATE_NO_WINDOW)
}

/// First argument that turns a Mellifer binary into the interrupt helper.
pub const INTERRUPT_ARG: &str = "__interrupt";

static HELPER: OnceLock<PathBuf> = OnceLock::new();

/// The binary to run as the interrupt helper (default: this one). It must
/// call [`interrupt_helper_main`] first thing in `main`.
pub fn set_interrupt_helper(bin: PathBuf) {
    let _ = HELPER.set(bin);
}

/// Ctrl-C can only be sent to the console a process is attached to, and being
/// attached is process-wide. So a short-lived copy of ourselves attaches to
/// the target's console and sends it, and the daemon keeps its own.
pub fn interrupt(pid: u32) -> io::Result<()> {
    let bin = match HELPER.get() {
        Some(p) => p.clone(),
        None => std::env::current_exe()?,
    };
    let mut c = Command::new(bin);
    c.arg(INTERRUPT_ARG)
        .arg(pid.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = isolate(&mut c).spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub fn interrupt_group(pid: u32) -> io::Result<()> {
    interrupt(pid)
}

/// If this process was started as the interrupt helper, do that and exit.
pub fn interrupt_helper_main() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(INTERRUPT_ARG) {
        return;
    }
    let Some(pid) = args.next().and_then(|p| p.parse::<u32>().ok()) else {
        std::process::exit(2);
    };
    // SAFETY: plain calls with no pointers; they only change which console
    // this helper process is attached to.
    let sent = unsafe {
        FreeConsole();
        AttachConsole(pid) != 0
            && SetConsoleCtrlHandler(None, 1) != 0
            && GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) != 0
    };
    if sent {
        // Stay attached until the event is delivered.
        std::thread::sleep(Duration::from_millis(100));
    }
    std::process::exit(i32::from(!sent));
}

/// Undo an inherited "ignore Ctrl-C" (some shells start background programs
/// that way, and children inherit it, so runs could never be interrupted).
pub fn allow_ctrl_c() {
    // SAFETY: no handler is passed; this only clears the ignore flag.
    unsafe { SetConsoleCtrlHandler(None, 0) };
}

/// Windows children get every inheritable handle, not just their stdio. Mark
/// ours private before starting the daemon, or it would hold the terminal's
/// pipe open and `mellifer … | more` would never end.
pub fn no_inherited_stdio() {
    for h in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: the handle comes from the system and is checked first.
        unsafe {
            let h = GetStdHandle(h);
            if !h.is_null() && h != INVALID_HANDLE_VALUE {
                SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

/// A job that ends its processes when its last handle closes, which happens
/// when this process ends. The handle is kept for good.
fn job() -> io::Result<HANDLE> {
    static JOB: OnceLock<usize> = OnceLock::new();
    if let Some(j) = JOB.get() {
        return Ok(*j as HANDLE);
    }
    // SAFETY: null name and attributes are allowed; `info` outlives the call
    // and its size is passed with it.
    let j = unsafe {
        let j = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if j.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if let Err(e) = check(SetInformationJobObject(
            j,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )) {
            CloseHandle(j);
            return Err(e);
        }
        j
    };
    let kept = *JOB.get_or_init(|| j as usize);
    if kept != j as usize {
        // SAFETY: another thread won; ours is unused.
        unsafe { CloseHandle(j) };
    }
    Ok(kept as HANDLE)
}

/// End process `pid` when this process ends, even if it crashes: a tunnel
/// left behind would keep its local port. Only for ssh tunnels, not runs.
pub fn die_with_us(pid: u32) -> io::Result<()> {
    let j = job()?;
    // SAFETY: the process handle is checked and closed; `j` is never closed.
    unsafe {
        let p = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
        if p.is_null() {
            return Err(io::Error::last_os_error());
        }
        let r = check(AssignProcessToJobObject(j, p));
        CloseHandle(p);
        r
    }
}

pub fn end_group(pid: u32) {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let mut c = Command::new(PathBuf::from(root).join("System32\\taskkill.exe"));
    c.args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = isolate(&mut c).status();
}

/// The program that runs as `pid`.
pub fn program_of(pid: u32) -> Option<PathBuf> {
    let mut name = [0u16; 1024];
    let mut len = name.len() as u32;
    // SAFETY: the handle is checked and closed; `len` is the buffer's size.
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if p.is_null() {
            return None;
        }
        // An ended process keeps its name while someone has a handle to it.
        let ok = WaitForSingleObject(p, 0) != WAIT_OBJECT_0
            && QueryFullProcessImageNameW(p, 0, name.as_mut_ptr(), &raw mut len) != 0;
        CloseHandle(p);
        ok.then(|| String::from_utf16_lossy(&name[..len as usize]).into())
    }
}

pub fn born(pid: u32) -> io::Result<Option<String>> {
    use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, FILETIME};
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    let none = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut born, mut a, mut b, mut c) = (none, none, none, none);
    // SAFETY: the handle is checked and closed, and the times are ours.
    unsafe {
        let p = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        );
        if p.is_null() {
            return match GetLastError() {
                ERROR_INVALID_PARAMETER => Ok(None),
                e => Err(io::Error::from_raw_os_error(e as i32)),
            };
        }
        // One that is over stays while somebody has a handle to it.
        let over = WaitForSingleObject(p, 0) == WAIT_OBJECT_0;
        let r = check(GetProcessTimes(
            p,
            &raw mut born,
            &raw mut a,
            &raw mut b,
            &raw mut c,
        ));
        CloseHandle(p);
        if over {
            return Ok(None);
        }
        r?;
    }
    let at = u64::from(born.dwHighDateTime) << 32 | u64::from(born.dwLowDateTime);
    Ok(Some(at.to_string()))
}

/// True once it is gone.
pub fn end(pid: u32) -> io::Result<bool> {
    // SAFETY: the handle is checked and closed.
    unsafe {
        let p = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
        if p.is_null() {
            return Err(io::Error::last_os_error());
        }
        let r = check(TerminateProcess(p, 1));
        let gone = WaitForSingleObject(p, 5000) == WAIT_OBJECT_0;
        CloseHandle(p);
        r.map(|()| gone)
    }
}

pub fn hostname() -> Option<String> {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|h| !h.is_empty())
        .map(|h| h.to_lowercase())
}

/// Keeps the PC from sleeping while it exists, if it is on AC power. The
/// request belongs to a thread, so one is kept for it.
pub struct KeepAwake {
    _stop: mpsc::Sender<()>,
}

impl KeepAwake {
    /// `None` on battery.
    pub fn hold() -> Option<KeepAwake> {
        // SAFETY: `s` is a plain struct the call fills in.
        let on_ac = unsafe {
            let mut s: SYSTEM_POWER_STATUS = std::mem::zeroed();
            GetSystemPowerStatus(&raw mut s) != 0 && s.ACLineStatus != 0
        };
        if !on_ac {
            return None;
        }
        let (tx, rx) = mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("mellifer-awake".into())
            .spawn(move || {
                // SAFETY: flags only; undone on this same thread below.
                unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
                let _ = rx.recv(); // until the sender is dropped
                unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            })
            .ok()?;
        Some(KeepAwake { _stop: tx })
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn event(name: &str) -> usize {
        let wide = format!("Local\\mellifer-app-{name}\0");
        let wide: Vec<u16> = wide.encode_utf16().collect();
        // SAFETY: `wide` ends in a NUL and outlives the call.
        unsafe { CreateEventW(std::ptr::null(), 0, 0, wide.as_ptr()) as usize }
    }

    #[test]
    fn an_app_that_is_just_ending_is_waited_for() {
        let name = format!("test-{}", std::process::id());
        let h = event(&name);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            // SAFETY: ours, and closed once.
            unsafe { CloseHandle(h as HANDLE) };
        });
        assert!(first_instance(&name), "it is gone after a moment");

        // One that lives notices, and it is the only one.
        let name = format!("{name}-2");
        let h = event(&name);
        std::thread::spawn(move || {
            // SAFETY: open as long as the process.
            unsafe { WaitForSingleObject(h as HANDLE, 5000) };
        });
        let t = Instant::now();
        assert!(!first_instance(&name));
        assert!(t.elapsed() < Duration::from_secs(3));

        // One that hangs has it too, and we don't wait forever.
        let name = format!("{name}-3");
        let _h = event(&name);
        assert!(!first_within(&name, Duration::from_millis(500)));
    }
}
