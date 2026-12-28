use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;

use nix::sys::signal::{Signal, kill, killpg};
use nix::unistd::Pid;

pub fn isolate(cmd: &mut Command) -> &mut Command {
    cmd.process_group(0)
}

fn done(r: nix::Result<()>) -> io::Result<()> {
    match r {
        Ok(()) | Err(nix::Error::ESRCH) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub fn interrupt(pid: u32) -> io::Result<()> {
    done(kill(Pid::from_raw(pid as i32), Signal::SIGINT))
}

pub fn interrupt_group(pid: u32) -> io::Result<()> {
    done(killpg(Pid::from_raw(pid as i32), Signal::SIGINT))
}

pub fn end_group(pid: u32) {
    let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGKILL);
}

/// The program that runs as `pid`.
pub fn program_of(pid: u32) -> Option<std::path::PathBuf> {
    let out = Command::new("ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!name.is_empty()).then(|| name.into())
}

#[cfg(target_os = "linux")]
pub fn born(pid: u32) -> io::Result<Option<String>> {
    let gone = |e: &io::Error| {
        e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(nix::libc::ESRCH)
    };
    let stat = match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(s) => String::from_utf8_lossy(&s).into_owned(),
        // Without `/proc` nothing is there, and that says nothing.
        Err(e) if gone(&e) && std::path::Path::new("/proc/self/stat").exists() => return Ok(None),
        Err(e) => return Err(e),
    };
    // The name before it can hold anything.
    let rest = stat.rsplit_once(')').map_or("", |s| s.1);
    let w: Vec<&str> = rest.split_whitespace().collect();
    match (w.first(), w.get(19)) {
        (Some(&("Z" | "X")), _) => Ok(None),
        (_, Some(ticks)) => {
            // They count from the start of the computer.
            let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
            Ok(Some(format!("{} {ticks}", boot.trim())))
        }
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

#[cfg(not(target_os = "linux"))]
pub fn born(pid: u32) -> io::Result<Option<String>> {
    let ps = |what: &str| {
        let mut c = Command::new("ps");
        c.args(["-o", what, "-p", &pid.to_string()]);
        let out = c.env("LC_ALL", "C").env("TZ", "UTC").output()?;
        Ok::<_, io::Error>(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    // One that is over, but not cleaned up yet, is a zombie.
    match &*ps("stat=")? {
        "" => Ok(None),
        s if s.starts_with('Z') => Ok(None),
        _ => Ok(Some(ps("lstart=")?).filter(|t| !t.is_empty())),
    }
}

pub fn end(pid: u32) -> io::Result<bool> {
    done(kill(Pid::from_raw(pid as i32), Signal::SIGKILL))?;
    Ok(true)
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)] // nix has no wrapper for it.
pub fn swap(a: &std::path::Path, b: &std::path::Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &std::path::Path| {
        std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(io::Error::other)
    };
    let (a, b) = (c(a)?, c(b)?);
    // SAFETY: both strings end in a NUL and outlive the call.
    match unsafe { nix::libc::renamex_np(a.as_ptr(), b.as_ptr(), nix::libc::RENAME_SWAP) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

pub fn free_space(dir: &std::path::Path) -> Option<u64> {
    let s = nix::sys::statvfs::statvfs(dir).ok()?;
    // Its types differ from system to system.
    #[allow(clippy::useless_conversion)]
    let (n, size) = (
        u64::from(s.blocks_available()),
        u64::from(s.fragment_size()),
    );
    n.checked_mul(size)
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)] // No crate here has it.
pub fn idle() -> Option<std::time::Duration> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event: u32) -> f64;
    }
    // Of the devices themselves, and of any kind.
    // SAFETY: it takes two numbers and gives one back.
    let s = unsafe { CGEventSourceSecondsSinceLastEventType(1, u32::MAX) };
    std::time::Duration::try_from_secs_f64(s).ok()
}

#[cfg(not(target_os = "macos"))]
pub fn idle() -> Option<std::time::Duration> {
    None
}

pub fn hostname() -> Option<String> {
    nix::unistd::gethostname().ok()?.into_string().ok()
}
