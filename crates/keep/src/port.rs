//! A free port for the servers that run in a chat's own copy.

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener, TcpStream};
use std::time::Duration;

const HERE: [IpAddr; 2] = [
    IpAddr::V4(Ipv4Addr::LOCALHOST),
    IpAddr::V6(Ipv6Addr::LOCALHOST),
];

/// The system gives it to nobody. Windows keeps whole ranges for itself
/// (`netsh int ipv4 show excludedportrange tcp`), others from one start to
/// the next.
pub fn is_reserved(port: u16) -> bool {
    let bound = HERE.map(|a| TcpListener::bind((a, port)));
    bound
        .iter()
        .any(|r| matches!(r, Err(e) if e.kind() == ErrorKind::PermissionDenied))
}

/// Whether a server can listen on `port`. Only this computer's own addresses
/// are tried: for the others Windows' firewall would ask the user.
pub fn is_free(port: u16) -> bool {
    let taken = HERE.iter().any(|a| {
        let r = TcpListener::bind((*a, port)).map_err(|e| e.kind());
        // Without IPv6 it is another error.
        matches!(r, Err(ErrorKind::AddrInUse | ErrorKind::PermissionDenied))
    });
    // On Windows that works beside a server that listens on every address.
    let answers = |a: IpAddr| {
        TcpStream::connect_timeout(&(a, port).into(), Duration::from_millis(250)).is_ok()
    };
    !taken
        && std::thread::scope(|s| {
            let all = HERE.map(|a| s.spawn(move || answers(a)));
            all.into_iter().all(|t| !t.join().unwrap_or(true))
        })
}

/// The first of `all` that is free.
pub fn first_free(all: &[u16]) -> Option<u16> {
    all.iter().copied().find(|p| is_free(*p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_somebody_listens_on_is_not_free() {
        for on in ["127.0.0.1:0", "0.0.0.0:0", "[::1]:0", "[::]:0"] {
            // Not every computer has IPv6.
            let Ok(l) = TcpListener::bind(on) else {
                continue;
            };
            let port = l.local_addr().unwrap().port();
            assert!(!is_free(port), "{on}");
            assert_eq!(first_free(&[port]), None);
        }
        // A Mac needs a moment, and another program may be faster.
        let free = (0..50).any(|_| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            drop(l);
            std::thread::sleep(Duration::from_millis(20));
            is_free(port) && !is_reserved(port)
        });
        assert!(free);
    }

    #[cfg(windows)]
    #[test]
    fn what_windows_keeps_for_itself_is_not_free() {
        let out = std::process::Command::new("netsh")
            .args(["int", "ipv4", "show", "excludedportrange", "protocol=tcp"])
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&out.stdout).into_owned();
        let first = |l: &str| {
            let n: Vec<u16> = l.split_whitespace().map_while(|w| w.parse().ok()).collect();
            // Those with a `*` were set aside by hand, for a program to use.
            (n.len() == 2 && !l.contains('*')).then(|| n[0])
        };
        for port in out.lines().filter_map(first) {
            assert!(is_reserved(port) && !is_free(port), "{port}");
        }
    }
}
