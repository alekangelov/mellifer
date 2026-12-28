//! Whose program listens on a port of this computer.

use std::path::Path;

/// Who listens on a port, asked for the programs of one folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listener {
    Nobody,
    /// It runs in the folder, or was started by one that does.
    Ours,
    Other,
    /// The system doesn't say.
    Unknown,
}

/// Is `dir` the same folder as `top`, or in it?
fn within(dir: &Path, top: &Path) -> bool {
    let plain = |p: &Path| {
        let p = crate::canonicalize(p).unwrap_or(p.into());
        match crate::ONE_CASE {
            true => p.to_string_lossy().to_lowercase().into(),
            false => p,
        }
    };
    plain(dir).starts_with(plain(top))
}

/// Who listens on `port`: a program that runs in `top`, or another one?
pub fn listener(port: u16, top: &Path) -> Listener {
    let Some(mut now) = imp::listeners(port) else {
        return Listener::Unknown;
    };
    if now.is_empty() {
        return Listener::Nobody;
    }
    let parents = imp::parents();
    // Pids are given out again, and a ring must not keep us here.
    for _ in 0..32 {
        if imp::folders(&now).iter().any(|d| within(d, top)) {
            return Listener::Ours;
        }
        let up = |pid: &u32| parents.iter().find(|p| p.0 == *pid).map(|p| p.1);
        now = now.iter().filter_map(up).filter(|p| *p > 1).collect();
        if now.is_empty() {
            break;
        }
    }
    Listener::Other
}

#[cfg(target_os = "linux")]
mod imp {
    use std::fs;
    use std::path::PathBuf;

    fn pids() -> impl Iterator<Item = u32> {
        let all = fs::read_dir("/proc").into_iter().flatten().flatten();
        all.filter_map(|e| e.file_name().to_str()?.parse().ok())
    }

    pub fn listeners(port: u16) -> Option<Vec<u32>> {
        let v4 = fs::read_to_string("/proc/net/tcp").ok()?;
        let v6 = fs::read_to_string("/proc/net/tcp6").unwrap_or_default();
        let end = format!(":{port:04X}");
        let socket = |l: &str| {
            let w: Vec<&str> = l.split_whitespace().collect();
            let ours = w.len() > 9 && w[1].ends_with(&end) && w[3] == "0A";
            ours.then(|| format!("socket:[{}]", w[9]))
        };
        let all: Vec<String> = v4.lines().chain(v6.lines()).filter_map(socket).collect();
        if all.is_empty() {
            return Some(Vec::new());
        }
        let has = |pid: &u32| {
            let fds = fs::read_dir(format!("/proc/{pid}/fd"))
                .into_iter()
                .flatten();
            let mut to = fds.flatten().filter_map(|f| fs::read_link(f.path()).ok());
            to.any(|t| all.iter().any(|a| t.as_os_str() == a.as_str()))
        };
        let mut found: Vec<u32> = pids().filter(has).collect();
        if found.is_empty() {
            // Of another user: somebody is there, and it is none of ours.
            found.push(0);
        }
        Some(found)
    }

    /// Each program with the one that started it.
    pub fn parents() -> Vec<(u32, u32)> {
        let parent = |pid: u32| {
            let t = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            // The name is in brackets and can hold anything.
            let up = t.rsplit_once(')')?.1.split_whitespace().nth(1)?;
            Some((pid, up.parse().ok()?))
        };
        pids().filter_map(parent).collect()
    }

    /// The folders they run in.
    pub fn folders(pids: &[u32]) -> Vec<PathBuf> {
        let dir = |p: &u32| fs::read_link(format!("/proc/{p}/cwd")).ok();
        pids.iter().filter_map(dir).collect()
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
mod imp {
    use std::path::PathBuf;
    use std::process::Command;

    fn said(program: &str, args: &[&str]) -> Option<String> {
        let out = Command::new(program).args(args).output().ok()?;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn listeners(port: u16) -> Option<Vec<u32>> {
        let on = format!("-iTCP:{port}");
        let t = said("/usr/sbin/lsof", &["-nP", &on, "-sTCP:LISTEN", "-Fp"])?;
        let pid = |l: &str| l.strip_prefix('p')?.parse().ok();
        Some(t.lines().filter_map(pid).collect())
    }

    pub fn parents() -> Vec<(u32, u32)> {
        let t = said("/bin/ps", &["-axo", "pid=,ppid="]).unwrap_or_default();
        let one = |l: &str| {
            let mut w = l.split_whitespace().map(str::parse);
            Some((w.next()?.ok()?, w.next()?.ok()?))
        };
        t.lines().filter_map(one).collect()
    }

    pub fn folders(pids: &[u32]) -> Vec<PathBuf> {
        let all: Vec<String> = pids.iter().map(u32::to_string).collect();
        let args = ["-a", "-p", &all.join(","), "-d", "cwd", "-Fn"];
        let t = said("/usr/sbin/lsof", &args).unwrap_or_default();
        let dir = |l: &str| Some(l.strip_prefix('n')?.into());
        t.lines().filter_map(dir).collect()
    }
}

#[cfg(windows)]
#[allow(unsafe_code)] // std has no safe wrapper for these few Win32 calls.
mod imp {
    use std::ffi::{OsString, c_void};
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;

    use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, HANDLE};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
        TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_BASIC_INFORMATION, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };

    pub(super) use crate::memory::parents;

    /// The rows of the list of listeners.
    fn rows<T: Copy>(family: u16) -> Option<Vec<T>> {
        let mut size = 0u32;
        let mut buf: Vec<u32> = Vec::new();
        // It can grow between two calls.
        for _ in 0..8 {
            // SAFETY: `size` is that of the buffer; the first call has none.
            let r = unsafe {
                let to = match buf.is_empty() {
                    true => std::ptr::null_mut(),
                    false => buf.as_mut_ptr().cast(),
                };
                let what = TCP_TABLE_OWNER_PID_LISTENER;
                GetExtendedTcpTable(to, &mut size, 0, family.into(), what, 0)
            };
            match r {
                0 if !buf.is_empty() => {
                    // A count, and as many rows, which are made of numbers of
                    // four bytes and of bytes.
                    let each = std::mem::size_of::<T>() / 4;
                    let count = buf[0] as usize;
                    let row = |r: &[u32]| {
                        // SAFETY: the slice is as long as the row, which is
                        // plain numbers and needs no more than their place.
                        unsafe { r.as_ptr().cast::<T>().read_unaligned() }
                    };
                    return Some(buf[1..].chunks_exact(each).take(count).map(row).collect());
                }
                0 | ERROR_INSUFFICIENT_BUFFER => {
                    size += 1024;
                    buf = vec![0; size as usize / 4 + 1];
                }
                _ => return None,
            }
        }
        None
    }

    pub fn listeners(port: u16) -> Option<Vec<u32>> {
        let is = |p: u32| u16::from_be(p as u16) == port;
        let v4 = rows::<MIB_TCPROW_OWNER_PID>(AF_INET)?.into_iter();
        let v6 = rows::<MIB_TCP6ROW_OWNER_PID>(AF_INET6).unwrap_or_default();
        let v6 = v6.into_iter().map(|r| (r.dwLocalPort, r.dwOwningPid));
        let all = v4.map(|r| (r.dwLocalPort, r.dwOwningPid)).chain(v6);
        Some(all.filter(|r| is(r.0)).map(|r| r.1).collect())
    }

    /// Read a value from the memory of `p`.
    fn read<T: Copy + Default>(p: HANDLE, at: usize) -> Option<T> {
        let mut v = T::default();
        let size = std::mem::size_of::<T>();
        // SAFETY: at most the size of `v` is written to it; only plain numbers
        // are asked for.
        let ok = unsafe {
            let to = (&raw mut v).cast::<c_void>();
            ReadProcessMemory(p, at as *const c_void, to, size, std::ptr::null_mut())
        };
        (ok != 0).then_some(v)
    }

    /// Windows tells it nobody. It is where each program itself looks it up,
    /// the same since Windows Vista.
    fn folder(p: HANDLE) -> Option<PathBuf> {
        // SAFETY: plain numbers and a pointer, for which zero is a value; the
        // size given is that of the struct written to.
        let peb = unsafe {
            let mut i: PROCESS_BASIC_INFORMATION = std::mem::zeroed();
            let size = std::mem::size_of::<PROCESS_BASIC_INFORMATION>() as u32;
            let to = (&raw mut i).cast();
            let what = ProcessBasicInformation;
            let r = NtQueryInformationProcess(p, what, to, size, std::ptr::null_mut());
            (r >= 0 && !i.PebBaseAddress.is_null()).then_some(i.PebBaseAddress as usize)?
        };
        let start: usize = read(p, peb + 0x20)?;
        let len: u16 = read(p, start + 0x38)?;
        let text: usize = read(p, start + 0x40)?;
        let mut name = vec![0u16; usize::from(len) / 2];
        // SAFETY: at most the size of the buffer is written to it.
        let ok = unsafe {
            let to = name.as_mut_ptr().cast();
            let size = name.len() * 2;
            ReadProcessMemory(p, text as *const c_void, to, size, std::ptr::null_mut())
        };
        (ok != 0 && !name.is_empty()).then(|| OsString::from_wide(&name).into())
    }

    pub fn folders(pids: &[u32]) -> Vec<PathBuf> {
        let one = |pid: &u32| {
            let how = PROCESS_QUERY_INFORMATION | PROCESS_VM_READ;
            // SAFETY: the handle is checked and closed.
            unsafe {
                let p = OpenProcess(how, 0, *pid);
                if p.is_null() {
                    return None;
                }
                let dir = folder(p);
                CloseHandle(p);
                dir
            }
        };
        pids.iter().filter_map(one).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn whose_a_port_is() {
        let here = std::env::current_dir().unwrap();
        let other = tempfile::tempdir().unwrap();
        for on in ["127.0.0.1:0", "0.0.0.0:0", "[::1]:0"] {
            // Not every computer has IPv6.
            let Ok(l) = TcpListener::bind(on) else {
                continue;
            };
            let port = l.local_addr().unwrap().port();
            assert_eq!(listener(port, &here), Listener::Ours, "{on}");
            assert_eq!(listener(port, here.parent().unwrap()), Listener::Ours);
            assert_eq!(listener(port, other.path()), Listener::Other, "{on}");
            drop(l);
        }
        // Another program may be faster.
        let nobody = (0..20).any(|_| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            drop(l);
            listener(port, &here) == Listener::Nobody
        });
        assert!(nobody);
    }

    #[test]
    fn who_started_whom() {
        let all = imp::parents();
        let up = all.iter().find(|p| p.0 == std::process::id());
        assert!(up.is_some_and(|p| p.1 > 0), "{up:?}");
    }
}
