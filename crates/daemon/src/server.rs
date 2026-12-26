//! The Unix-socket JSON-RPC server. One JSON object per line.

use std::path::Path;

use mellifer_protocol::{INVALID_REQUEST, PARSE_ERROR, Request, Response, RpcError};
use serde_json::Value;
#[cfg(unix)]
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};

#[cfg(windows)]
use mellifer_sys::{UnixListener, UnixStream};

use crate::{Daemon, Error, Result, api};

/// Bind the socket, refusing if another daemon answers on it and removing a
/// stale one. The socket is made private to the user (0600); on Windows it is
/// in the user's profile, which other users can't open.
pub fn bind(path: &Path) -> Result<UnixListener> {
    // Not `exists()`: on Windows that can't look through a socket file.
    if std::fs::symlink_metadata(path).is_ok() {
        if mellifer_sys::UnixStream::connect(path).is_ok() {
            return Err(Error::Invalid(format!(
                "melliferd is already running on {}",
                path.display()
            )));
        }
        std::fs::remove_file(path)?;
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        set_mode(dir, 0o700)?;
    }
    let l = UnixListener::bind(path)?;
    #[cfg(unix)]
    set_mode(path, 0o600)?;
    Ok(l)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// tokio has no Unix sockets on Windows, so accepting and each connection get
/// a thread. There are only ever a few: the app and the odd CLI call.
#[cfg(windows)]
pub async fn accept_loop(d: Daemon, l: UnixListener) {
    let rt = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        let stop = d.shutdown_requested();
        while !*stop.borrow() {
            match l.accept() {
                Ok((s, _)) => {
                    let (d, rt) = (d.clone(), rt.clone());
                    std::thread::spawn(move || serve_conn(&d, &rt, s));
                }
                Err(e) => {
                    eprintln!("melliferd: accept failed: {e}");
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
    });
    std::future::pending::<()>().await
}

#[cfg(windows)]
fn serve_conn(d: &Daemon, rt: &tokio::runtime::Handle, s: UnixStream) {
    use std::io::{BufRead, Write};
    let Ok(mut w) = s.try_clone() else { return };
    for line in std::io::BufReader::new(s).lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Some(resp) = rt.block_on(handle_line(d, &line)) else {
            continue;
        };
        let Ok(mut out) = serde_json::to_string(&resp) else {
            break;
        };
        out.push('\n');
        if w.write_all(out.as_bytes()).is_err() {
            break;
        }
    }
}

#[cfg(unix)]
pub async fn accept_loop(d: Daemon, l: UnixListener) {
    loop {
        match l.accept().await {
            Ok((s, _)) => {
                tokio::spawn(serve_conn(d.clone(), s));
            }
            Err(e) => {
                eprintln!("melliferd: accept failed: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

/// Handle one raw line; `None` for a notification (no id) that needs no reply.
pub async fn handle_line(d: &Daemon, line: &str) -> Option<Response> {
    let req: Request = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(e) => {
            return Some(Response::err(
                Value::Null,
                RpcError::new(PARSE_ERROR, format!("parse error: {e}")),
            ));
        }
    };
    if req.jsonrpc != "2.0" {
        return Some(Response::err(
            req.id.unwrap_or(Value::Null),
            RpcError::new(INVALID_REQUEST, "jsonrpc must be \"2.0\""),
        ));
    }
    let id = req.id.clone();
    let resp = api::handle_async(d, &req.method, req.params).await;
    id.map(|id| match resp {
        Ok(v) => Response::ok(id, v),
        Err(e) => Response::err(id, e),
    })
}

#[cfg(unix)]
async fn serve_conn(d: Daemon, s: UnixStream) {
    let (r, mut w) = s.into_split();
    let mut lines = BufReader::new(r).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        let Some(resp) = handle_line(&d, &line).await else {
            continue;
        };
        let Ok(mut out) = serde_json::to_string(&resp) else {
            break;
        };
        out.push('\n');
        if w.write_all(out.as_bytes()).await.is_err() {
            break;
        }
    }
}
