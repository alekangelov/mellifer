//! Each chat's own copy has a port of its own, which its terminals, its setup
//! and its agent get as `PORT`: two servers that respect it don't get in each
//! other's way. The project's folder gets none.
//!
//! No other copy has the same, here or on a box, so that the port of a copy
//! on a box can be forwarded under the same number.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

use mellifer_core::Id;
use mellifer_core::ports::project_of;
use mellifer_core::session::ChatCopy;
use mellifer_keep::port;
use mellifer_protocol::copies::Port;
use mellifer_sys::listen::{Listener, listener};

use crate::{Daemon, Result, acts, ports};

/// Where to begin to look. Another Mellifer may use the same box.
fn start(mine: &str) -> u16 {
    let mut h = DefaultHasher::new();
    mine.hash(&mut h);
    h.finish() as u16
}

/// Ports nobody else gets meanwhile, for a copy that is about to be made for
/// `key`. One of them is noted with [`settle`].
pub(crate) fn offer(d: &Daemon, key: &str) -> Result<Vec<u16>> {
    d.db(|s| {
        let at = start(&s.review_home()?);
        s.offer_ports(key, at)
    })
}

/// The copy made for `key` has `port` from now on.
pub(crate) fn settle(d: &Daemon, key: &str, copy: &str, port: Option<u16>) -> Result<()> {
    d.db(|s| s.settle_port(key, copy, port))
}

/// Who listens on the port of a copy on this computer.
async fn who(port: u16, c: &ChatCopy) -> Listener {
    // The project can be a folder of the copy, and the server run beside it.
    let mut above = Path::new(&c.path).ancestors();
    let top = above.find(|d| d.join(".git").exists());
    let top = top.unwrap_or(Path::new(&c.path)).to_path_buf();
    let look = acts::blocking(move || Ok(listener(port, &top)));
    look.await.unwrap_or(Listener::Unknown)
}

/// Whether another program than one of the copy at `path` has the port on the
/// box. One whose folder nobody knows is taken for the copy's.
fn is_others(d: &Daemon, name: &str, port: u16, path: &str) -> bool {
    let dir = ports::seen(d, name, port).1;
    dir.is_some_and(|d| project_of(&d, [("", path)]).as_deref() != Some(""))
}

/// Before something is started in a copy: it gets a port if it has none, and
/// another one if the system has taken it away or another program has it. Its
/// own server keeps it.
pub(crate) async fn check(d: &Daemon, id: Id) -> Result<()> {
    let s = d.db(|s| s.session(id))?;
    let Some(c) = s.copy.filter(ChatCopy::is_ready) else {
        return Ok(());
    };
    let on = d.db(|x| x.project(s.project_id))?.box_name;
    // Under a name that no copy has: the old one stays until then.
    let key = format!("next-{}", c.id);
    let new = match (on, s.port) {
        (Some(b), Some(p)) if is_others(d, &b, p, &c.path) => {
            let open = ports::seen(d, &b, p).0;
            offer(d, &key)?.into_iter().find(|p| !open.contains(p))
        }
        (Some(_), _) => return Ok(()),
        (None, old) => {
            if let Some(p) = old {
                let gone = acts::blocking(move || Ok(port::is_reserved(p))).await;
                if !gone.unwrap_or_default() && who(p, &c).await != Listener::Other {
                    return Ok(());
                }
            }
            let all = offer(d, &key)?;
            let free = acts::blocking(move || Ok(port::first_free(&all)));
            free.await.unwrap_or_default()
        }
    };
    settle(d, &key, &c.id, new)?;
    d.wake();
    Ok(())
}

/// The port of the copy that chat `id` works in, and where a browser finds
/// what listens there.
pub(crate) async fn view(d: &Daemon, id: Id) -> Result<Port> {
    let (s, p) = d.db(|s| {
        let x = s.session(id)?;
        let p = s.project(x.project_id)?;
        Ok((x, p))
    })?;
    let Some(port) = s.port else {
        return Ok(Port::default());
    };
    let here = || format!("http://localhost:{port}");
    let copy = s.copy.unwrap_or_default();
    let other = match &p.box_name {
        None => who(port, &copy).await == Listener::Other,
        Some(b) => is_others(d, b, port, &copy.path),
    };
    let url = match p.box_name {
        _ if other => None,
        None => ports::answers(port).await.then(here),
        Some(b) => {
            let all = ports::forwards(d);
            let f = all
                .iter()
                .find(|f| f.box_name == b && f.remote_port == port);
            match f {
                Some(f) => Some(f.address()),
                None => ports::is_shared(d, &b, port).await.then(here),
            }
        }
    };
    Ok(Port {
        port: Some(port),
        url,
        other,
    })
}
