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

pub fn end(pid: u32) -> io::Result<bool> {
    done(kill(Pid::from_raw(pid as i32), Signal::SIGKILL))?;
    Ok(true)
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

pub fn hostname() -> Option<String> {
    nix::unistd::gethostname().ok()?.into_string().ok()
}
