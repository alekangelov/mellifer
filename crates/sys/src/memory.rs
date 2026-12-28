//! How much memory is left, and how much a program uses with everything it
//! started.

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Memory {
    /// Bytes that programs could still get without the computer slowing down.
    pub free: u64,
    pub total: u64,
}

/// `None`: the system doesn't say.
pub fn memory() -> Option<Memory> {
    imp::memory().filter(|m| m.total > 0)
}

/// Bytes that each of these programs holds, with its children and theirs.
/// One that is gone holds nothing.
pub fn held_by(pids: &[u32]) -> Vec<u64> {
    let all = match pids {
        [] => Vec::new(),
        _ => imp::processes(),
    };
    pids.iter().map(|p| tree(&all, *p)).collect()
}

/// Each running program with the one that started it.
#[cfg(windows)]
pub(crate) use imp::parents;

/// One running program: its pid, its parent's, and its bytes.
type One = (u32, u32, u64);

fn tree(all: &[One], root: u32) -> u64 {
    let mut under: HashMap<u32, Vec<&One>> = HashMap::new();
    for p in all.iter().filter(|p| p.0 != p.1) {
        under.entry(p.1).or_default().push(p);
    }
    let own = all.iter().find(|p| p.0 == root).map_or(0, |p| p.2);
    let (mut sum, mut next) = (own, vec![root]);
    // Pids are given again: a ring must not keep us here.
    for _ in 0..all.len() {
        let Some(at) = next.pop() else { break };
        for p in under.remove(&at).unwrap_or_default() {
            sum += p.2;
            next.push(p.0);
        }
    }
    sum
}

#[cfg(unix)]
mod imp {
    use super::{Memory, One};
    use std::process::Command;

    fn said(program: &str, args: &[&str]) -> Option<String> {
        let out = Command::new(program).args(args).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        out.status.success().then_some(text)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn memory() -> Option<Memory> {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        let of = |name: &str| -> Option<u64> {
            let l = text.lines().find_map(|l| l.strip_prefix(name))?;
            let kb: u64 = l.split_whitespace().next()?.parse().ok()?;
            Some(kb * 1024)
        };
        Some(Memory {
            free: of("MemAvailable:")?,
            total: of("MemTotal:")?,
        })
    }

    #[cfg(target_os = "macos")]
    pub fn memory() -> Option<Memory> {
        let total = said("/usr/sbin/sysctl", &["-n", "hw.memsize"])?;
        let text = said("/usr/bin/vm_stat", &[])?;
        let size: u64 = text
            .split("page size of ")
            .nth(1)?
            .split_whitespace()
            .next()?
            .parse()
            .ok()?;
        // What is free, and what is given up as soon as somebody wants it.
        let pages = [
            "Pages free:",
            "Pages inactive:",
            "Pages speculative:",
            "Pages purgeable:",
        ]
        .iter()
        .filter_map(|n| text.lines().find_map(|l| l.strip_prefix(n)))
        .filter_map(|l| l.trim().trim_end_matches('.').parse::<u64>().ok())
        .sum::<u64>();
        Some(Memory {
            free: pages * size,
            total: total.trim().parse().ok()?,
        })
    }

    pub fn processes() -> Vec<One> {
        let text = said("ps", &["-axo", "pid=,ppid=,rss="]).unwrap_or_default();
        text.lines()
            .filter_map(|l| {
                let mut n = l.split_whitespace().map(|w| w.parse::<u64>());
                let mut next = || n.next()?.ok();
                Some((next()? as u32, next()? as u32, next()? * 1024))
            })
            .collect()
    }
}

#[cfg(windows)]
#[allow(unsafe_code)] // std has no safe wrapper for these few Win32 calls.
mod imp {
    use super::{Memory, One};
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    pub fn memory() -> Option<Memory> {
        // SAFETY: plain numbers, for which zero is a value; the length is set.
        let m = unsafe {
            let mut m: MEMORYSTATUSEX = std::mem::zeroed();
            m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            (GlobalMemoryStatusEx(&mut m) != 0).then_some(m)?
        };
        Some(Memory {
            free: m.ullAvailPhys,
            total: m.ullTotalPhys,
        })
    }

    fn bytes(pid: u32) -> u64 {
        // SAFETY: the handle is checked and closed; the size given is that of
        // the struct written to.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return 0;
            }
            let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            let ok = K32GetProcessMemoryInfo(h, &mut c, size);
            CloseHandle(h);
            if ok == 0 { 0 } else { c.PagefileUsage as u64 }
        }
    }

    pub fn processes() -> Vec<One> {
        let own = |(pid, up)| (pid, up, bytes(pid));
        parents().into_iter().map(own).collect()
    }

    pub fn parents() -> Vec<(u32, u32)> {
        let mut all = Vec::new();
        // SAFETY: the snapshot is checked and closed, and the struct knows its
        // own size, as the call wants.
        unsafe {
            let s = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if s == INVALID_HANDLE_VALUE {
                return all;
            }
            let mut p: PROCESSENTRY32W = std::mem::zeroed();
            p.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(s, &mut p);
            while more != 0 {
                all.push((p.th32ProcessID, p.th32ParentProcessID));
                more = Process32NextW(s, &mut p);
            }
            CloseHandle(s);
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_computer_says_what_is_left() {
        let m = memory().unwrap();
        assert!(m.free > 0 && m.free < m.total, "{m:?}");
        let held = held_by(&[std::process::id(), u32::MAX - 1]);
        assert!(held[0] > 100_000, "{held:?}");
        assert_eq!(held[1], 0);
    }

    #[test]
    fn children_count_and_rings_end() {
        let all = [(1, 0, 5), (2, 1, 7), (3, 2, 11), (4, 9, 100), (0, 0, 1)];
        assert_eq!(tree(&all, 1), 23);
        assert_eq!(tree(&all, 2), 18);
        let ring = [(1, 2, 5), (2, 1, 7)];
        assert!(tree(&ring, 1) >= 12);
    }
}
