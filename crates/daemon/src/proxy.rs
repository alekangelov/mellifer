//! Names for forwarded ports: `http://shop.localhost:1355/` instead of
//! `http://localhost:5174/`. Browsers resolve `*.localhost` by themselves.
//!
//! A small HTTP/1.1 reverse proxy on loopback. It reads the head of each
//! request to find the project, then passes bytes along untouched, so
//! streams and websockets work. Dev servers that check who is asking see
//! `localhost:<their port>` as the host.
//!
//! Only names under `.localhost` are served: a web page whose own name points
//! at 127.0.0.1 (DNS rebinding) must not reach a dev server through this.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::timeout;

/// Where the proxy listens if it can.
pub const PORT: u16 = 1355;
/// How far above [`PORT`] to look for a free one.
const PORT_SEARCH: u16 = 50;
/// The largest request head. Cookies of every `localhost` app add up.
const MAX_HEAD: usize = 64 * 1024;
/// How long a head may take to arrive once it has started.
const HEAD_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONNECTIONS: usize = 512;
const SUFFIX: &str = ".localhost";

/// Where a name leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// The forward's port on this computer.
    pub local_port: u16,
    /// The server's port on the box.
    pub remote_port: u16,
    /// For messages: `vite on port 5173 of box hz1`.
    pub what: String,
}

/// Finds the route for a name (without `.localhost`), at the moment of each
/// request.
pub type Routes = Arc<dyn Fn(&str) -> Option<Route> + Send + Sync>;

/// Listen on `first`, or the next port that is free on both 127.0.0.1 and
/// ::1. Without IPv6, on 127.0.0.1 alone.
pub async fn bind(first: u16) -> Option<(u16, Vec<TcpListener>)> {
    for port in first..=first.saturating_add(PORT_SEARCH) {
        // Binding succeeds on Windows next to a server on every address.
        if crate::ports::answers(port).await {
            continue;
        }
        let Ok(v4) = TcpListener::bind((IpAddr::from(Ipv4Addr::LOCALHOST), port)).await else {
            continue;
        };
        match TcpListener::bind((IpAddr::from(Ipv6Addr::LOCALHOST), port)).await {
            Ok(v6) => return Some((port, vec![v4, v6])),
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => continue,
            Err(_) => return Some((port, vec![v4])),
        }
    }
    None
}

/// Serve until dropped; open connections end with it.
pub async fn serve(listeners: Vec<TcpListener>, routes: Routes) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut accepting = JoinSet::new();
    for l in listeners {
        let (routes, slots) = (routes.clone(), slots.clone());
        accepting.spawn(async move {
            let mut open = JoinSet::new();
            loop {
                let Ok(slot) = slots.clone().acquire_owned().await else {
                    return;
                };
                let client = tokio::select! {
                    c = l.accept() => c,
                    Some(_) = open.join_next() => continue,
                };
                let Ok((client, _)) = client else {
                    // Out of file handles, most likely: let some close.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let routes = routes.clone();
                open.spawn(async move {
                    let _slot = slot;
                    let _ = connection(client, &routes).await;
                });
            }
        });
    }
    while accepting.join_next().await.is_some() {}
}

// ---- requests ----

/// Bytes from the client, with what was read past the last request.
struct Input<R> {
    from: R,
    buf: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
enum NoHead {
    /// The client is done; nothing was left half-sent.
    End,
    TooLarge,
    TooSlow,
    Broken,
}

impl<R: AsyncRead + Unpin> Input<R> {
    async fn more(&mut self) -> io::Result<usize> {
        self.from.read_buf(&mut self.buf).await
    }

    /// The next request's head, with its empty line. Waits for it to start as
    /// long as the connection is open.
    async fn head(&mut self) -> Result<Vec<u8>, NoHead> {
        if self.buf.is_empty() {
            match self.more().await {
                Ok(0) => return Err(NoHead::End),
                Ok(_) => {}
                Err(_) => return Err(NoHead::Broken),
            }
        }
        let rest = async {
            let mut seen = 0usize;
            loop {
                let from = seen.saturating_sub(3);
                if let Some(i) = self.buf[from..].windows(4).position(|w| w == b"\r\n\r\n") {
                    let end = from + i + 4;
                    if end > MAX_HEAD {
                        return Err(NoHead::TooLarge);
                    }
                    let tail = self.buf.split_off(end);
                    return Ok(std::mem::replace(&mut self.buf, tail));
                }
                seen = self.buf.len();
                if seen > MAX_HEAD {
                    return Err(NoHead::TooLarge);
                }
                if !matches!(self.more().await, Ok(1..)) {
                    return Err(NoHead::Broken);
                }
            }
        };
        timeout(HEAD_TIMEOUT, rest)
            .await
            .unwrap_or(Err(NoHead::TooSlow))
    }

    /// Pass `n` bytes on, as they come.
    async fn pass(&mut self, mut n: u64, to: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
        while n > 0 {
            if self.buf.is_empty() && self.more().await? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let k = usize::try_from(n).map_or(self.buf.len(), |n| n.min(self.buf.len()));
            to.write_all(&self.buf[..k]).await?;
            self.buf.drain(..k);
            n -= k as u64;
        }
        Ok(())
    }

    /// Pass a chunked body on, up to its last line.
    async fn pass_chunks(&mut self, to: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
        loop {
            let line = self.pass_line(to).await?;
            let size = line.split(|b| *b == b';').next().unwrap_or_default();
            let size = std::str::from_utf8(size).unwrap_or_default().trim();
            if size.starts_with('+') {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let size = u32::from_str_radix(size, 16)
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
            if size == 0 {
                // Trailers, then an empty line.
                while !self.pass_line(to).await?.is_empty() {}
                return Ok(());
            }
            self.pass(u64::from(size) + 2, to).await?;
        }
    }

    /// Pass one line on and return it, without its line break.
    async fn pass_line(&mut self, to: &mut (impl AsyncWrite + Unpin)) -> io::Result<Vec<u8>> {
        let end = loop {
            if let Some(i) = self.buf.windows(2).position(|w| w == b"\r\n") {
                break i;
            }
            if self.buf.len() > 8 * 1024 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if self.more().await? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        };
        to.write_all(&self.buf[..end + 2]).await?;
        let line = self.buf[..end].to_vec();
        self.buf.drain(..end + 2);
        Ok(line)
    }
}

/// How much belongs to a request after its head.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Body {
    None,
    Length(u64),
    Chunked,
    /// A websocket: everything from here on.
    Upgrade,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Request<'a> {
    pub first_line: &'a [u8],
    pub headers: Vec<(&'a [u8], &'a [u8])>,
    pub host: String,
    pub body: Body,
}

/// Read a head strictly: where two programs could disagree about what a
/// request means, it is refused.
pub(crate) fn parse(head: &[u8]) -> Result<Request<'_>, &'static str> {
    let text = head.strip_suffix(b"\r\n\r\n").ok_or("it has no end")?;
    let mut lines = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.windows(2).position(|w| w == b"\r\n") {
        lines.push(&rest[..i]);
        rest = &rest[i + 2..];
    }
    lines.push(rest);
    if lines
        .iter()
        .any(|l| l.iter().any(|b| matches!(b, b'\r' | b'\n' | 0)))
    {
        return Err("it has a stray line break");
    }
    let first_line = lines[0];
    let mut words = first_line.split(|b| *b == b' ');
    let (_, target, version) = (words.next(), words.next(), words.next());
    if words.next().is_some() || !version.is_some_and(|v| v.starts_with(b"HTTP/1.")) {
        return Err("only HTTP/1.1 works here");
    }
    if !target.is_some_and(|t| t.starts_with(b"/") || t == b"*") {
        return Err("its address must be a path");
    }
    let mut headers = Vec::new();
    for l in &lines[1..] {
        let i = l.iter().position(|b| *b == b':').ok_or("a header is cut")?;
        let (name, value) = (&l[..i], l[i + 1..].trim_ascii());
        if name.is_empty() || name.iter().any(|b| b.is_ascii_whitespace()) {
            return Err("a header has a bad name");
        }
        headers.push((name, value));
    }
    let all = |name: &str| {
        headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case(name.as_bytes()))
            .map(|(_, v)| *v)
            .collect::<Vec<_>>()
    };
    let host = match all("host")[..] {
        [h] => std::str::from_utf8(h)
            .map_err(|_| "its host is not a name")?
            .to_ascii_lowercase(),
        _ => return Err("it needs one Host header"),
    };
    let upgrades = !all("upgrade").is_empty()
        && all("connection").iter().any(|v| {
            v.split(|b| *b == b',')
                .any(|t| t.trim_ascii().eq_ignore_ascii_case(b"upgrade"))
        });
    let body = match (&all("transfer-encoding")[..], &all("content-length")[..]) {
        ([], []) if upgrades => Body::Upgrade,
        ([], []) => Body::None,
        ([t], []) if t.eq_ignore_ascii_case(b"chunked") => Body::Chunked,
        ([], [n]) if !n.is_empty() && n.iter().all(u8::is_ascii_digit) => std::str::from_utf8(n)
            .ok()
            .and_then(|n| n.parse().ok())
            .map(Body::Length)
            .ok_or("its length is not a number")?,
        _ => return Err("its length is unclear"),
    };
    Ok(Request {
        first_line,
        headers,
        host,
        body,
    })
}

/// The name in a `Host` header, `shop` of `shop.localhost:1355`. `None` for
/// anything that isn't one name under `.localhost`.
fn name_in(host: &str) -> Option<&str> {
    let name = match host.rsplit_once(':') {
        Some((n, port)) if port.bytes().all(|b| b.is_ascii_digit()) => n,
        Some(_) => return None,
        None => host,
    };
    let name = name.strip_suffix('.').unwrap_or(name);
    let name = name.strip_suffix(SUFFIX)?;
    let ok = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    ok.then_some(name)
}

/// The head as the dev server gets it.
///
/// `Host`, and `Origin` when it is the same site, name the server's own
/// `localhost` port. `X-Forwarded-Host` has the name the browser used, except
/// next to a changed `Origin`: Next.js and Rails take it for the host, compare
/// the two and refuse the request.
fn rewrite(r: &Request, remote_port: u16) -> Vec<u8> {
    let own = format!("http://{}", r.host);
    let own_origin = |n: &[u8], v: &[u8]| {
        n.eq_ignore_ascii_case(b"origin") && v.eq_ignore_ascii_case(own.as_bytes())
    };
    let mut out = Vec::with_capacity(1024);
    let mut line = |n: &[u8], v: &[u8]| {
        out.extend_from_slice(n);
        out.extend_from_slice(b": ");
        out.extend_from_slice(v);
        out.extend_from_slice(b"\r\n");
    };
    let local = format!("localhost:{remote_port}");
    let mut changed_origin = false;
    for (n, v) in &r.headers {
        if n.eq_ignore_ascii_case(b"host") {
            line(n, local.as_bytes());
        } else if own_origin(n, v) {
            changed_origin = true;
            line(n, format!("http://{local}").as_bytes());
        } else if !n.eq_ignore_ascii_case(b"x-forwarded-host") {
            line(n, v);
        }
    }
    if !changed_origin {
        line(b"X-Forwarded-Host", r.host.as_bytes());
    }
    let mut head = r.first_line.to_vec();
    head.extend_from_slice(b"\r\n");
    head.extend_from_slice(&out);
    head.extend_from_slice(b"\r\n");
    head
}

// ---- connections ----

/// Answer with a plain-text page and hang up.
async fn refuse(
    from: &mut (impl AsyncRead + Unpin),
    to: &mut (impl AsyncWrite + Unpin),
    status: &str,
    why: &str,
) -> io::Result<()> {
    let page = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\n\
         X-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{why}\n",
        why.len() + 1
    );
    to.write_all(page.as_bytes()).await?;
    to.shutdown().await?;
    // Closing with unread input resets the connection, and the browser would
    // lose the page.
    let mut sink = [0u8; 4096];
    let drain = async { while matches!(from.read(&mut sink).await, Ok(1..)) {} };
    let _ = timeout(Duration::from_millis(500), drain).await;
    Ok(())
}

async fn connection(client: TcpStream, routes: &Routes) -> io::Result<()> {
    client.set_nodelay(true)?;
    let (from, mut to) = client.into_split();
    let mut input = Input {
        from,
        buf: Vec::new(),
    };
    let head = match input.head().await {
        Ok(h) => h,
        Err(NoHead::TooLarge) => {
            let why =
                "The request's headers are too large. Clearing the cookies of this site may help.";
            return refuse(
                &mut input.from,
                &mut to,
                "431 Request Header Fields Too Large",
                why,
            )
            .await;
        }
        Err(_) => return Ok(()),
    };
    let r = match parse(&head) {
        Ok(r) => r,
        Err(why) => {
            let why = format!("Mellifer can't read this request: {why}.");
            return refuse(&mut input.from, &mut to, "400 Bad Request", &why).await;
        }
    };
    let Some(name) = name_in(&r.host) else {
        let why = "Mellifer only answers here for names like shop.localhost.";
        return refuse(&mut input.from, &mut to, "403 Forbidden", why).await;
    };
    const DOWN: &str = "502 Bad Gateway";
    let Some(route) = routes(name) else {
        let why = format!(
            "Nothing is running as {name}{SUFFIX} right now.\n\n\
             Start its dev server on the box and reload this page."
        );
        return refuse(&mut input.from, &mut to, DOWN, &why).await;
    };
    let server = TcpStream::connect((Ipv4Addr::LOCALHOST, route.local_port));
    let Ok(Ok(server)) = timeout(CONNECT_TIMEOUT, server).await else {
        let why = format!(
            "The connection to {} is down. Mellifer is connecting again; reload in a moment.",
            route.what
        );
        return refuse(&mut input.from, &mut to, DOWN, &why).await;
    };
    server.set_nodelay(true)?;
    let (mut answers, mut server) = server.into_split();

    let mut answered = false;
    {
        let requests = requests(&mut input, &mut server, &head, name, &route, routes);
        let responses = async {
            let mut buf = vec![0u8; 32 * 1024];
            loop {
                let n = answers.read(&mut buf).await?;
                if n == 0 {
                    return io::Result::Ok(());
                }
                answered = true;
                to.write_all(&buf[..n]).await?;
            }
        };
        tokio::pin!(requests, responses);
        tokio::select! {
            sent = &mut requests => match sent {
                // The client has sent everything; the answer may still be coming.
                Ok(true) => { let _ = responses.await; }
                Ok(false) => return Ok(()),
                // One side is gone. If it was the server, see what it said.
                Err(_) => { let _ = timeout(Duration::from_secs(1), responses).await; }
            },
            _ = &mut responses => {}
        }
    }
    if !answered {
        let why = format!(
            "{} closed the connection without an answer. It may be starting, or have stopped.",
            route.what
        );
        return refuse(&mut input.from, &mut to, DOWN, &why).await;
    }
    to.shutdown().await
}

/// Send the client's requests on, the first one's `head` already read. True
/// when the client has no more to send, false when it's time to hang up.
async fn requests(
    input: &mut Input<impl AsyncRead + Unpin>,
    server: &mut (impl AsyncWrite + Unpin),
    head: &[u8],
    name: &str,
    route: &Route,
    routes: &Routes,
) -> io::Result<bool> {
    let mut next = head.to_vec();
    loop {
        let Ok(r) = parse(&next) else {
            return Ok(false);
        };
        server.write_all(&rewrite(&r, route.remote_port)).await?;
        match r.body {
            Body::None => {}
            Body::Length(n) => input.pass(n, server).await?,
            Body::Chunked => input.pass_chunks(server).await?,
            Body::Upgrade => {
                server.write_all(&input.buf).await?;
                input.buf.clear();
                tokio::io::copy(&mut input.from, server).await?;
                server.shutdown().await?;
                return Ok(true);
            }
        }
        next = match input.head().await {
            Ok(h) => h,
            Err(NoHead::End) => {
                server.shutdown().await?;
                return Ok(true);
            }
            Err(_) => return Ok(false),
        };
        // The name may lead elsewhere by now (a newer server of the project).
        // Hang up: browsers ask again on a new connection.
        let same = parse(&next).is_ok_and(|r| name_in(&r.host) == Some(name))
            && routes(name).is_some_and(|r| r.local_port == route.local_port);
        if !same {
            return Ok(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(s: &str) -> Vec<u8> {
        s.replace('\n', "\r\n").into_bytes()
    }

    #[test]
    fn only_localhost_names() {
        for (host, want) in [
            ("shop.localhost:1355", Some("shop")),
            ("shop.localhost", Some("shop")),
            ("shop.localhost.:1355", Some("shop")),
            ("3000-shop.localhost:1355", Some("3000-shop")),
            ("localhost:1355", None),
            (".localhost", None),
            ("127.0.0.1:1355", None),
            ("[::1]:1355", None),
            ("evil.example:1355", None),
            ("shop.localhost.evil.example", None),
            ("evil.example:1355.localhost", None),
            ("a.shop.localhost", None),
            ("shop.localhost:x", None),
            ("", None),
        ] {
            assert_eq!(name_in(host), want, "{host}");
        }
    }

    #[test]
    fn host_and_own_origin_are_rewritten() {
        let h = head(
            "GET /a?b HTTP/1.1\nHost: shop.localhost:1355\nCookie: a=1\nX-Forwarded-Host: x\n\n",
        );
        let out = rewrite(&parse(&h).unwrap(), 3000);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            String::from_utf8(head(
                "GET /a?b HTTP/1.1\nHost: localhost:3000\nCookie: a=1\nX-Forwarded-Host: shop.localhost:1355\n\n"
            ))
            .unwrap()
        );
        let h = head(
            "POST / HTTP/1.1\nhost: shop.localhost:1355\nOrigin: http://shop.localhost:1355\n\n",
        );
        let out = String::from_utf8(rewrite(&parse(&h).unwrap(), 3000)).unwrap();
        assert!(out.contains("Origin: http://localhost:3000\r\n"), "{out}");
        assert!(!out.contains("shop.localhost"), "{out}");
        // Someone else's page stays someone else's page.
        let h = head("POST / HTTP/1.1\nHost: shop.localhost:1355\nOrigin: http://evil.example\n\n");
        let out = String::from_utf8(rewrite(&parse(&h).unwrap(), 3000)).unwrap();
        assert!(out.contains("Origin: http://evil.example\r\n"), "{out}");
    }

    #[test]
    fn unclear_requests_are_refused() {
        for bad in [
            "GET / HTTP/1.1\n\n",
            "GET / HTTP/1.1\nHost: a.localhost\nHost: b.localhost\n\n",
            "GET http://x/ HTTP/1.1\nHost: a.localhost\n\n",
            "GET / HTTP/2\nHost: a.localhost\n\n",
            "GET / HTTP/1.1\nHost: a.localhost\n folded\n\n",
            "GET / HTTP/1.1\nHost : a.localhost\n\n",
            "POST / HTTP/1.1\nHost: a.localhost\nContent-Length: 1\nContent-Length: 2\n\n",
            "POST / HTTP/1.1\nHost: a.localhost\nContent-Length: +1\n\n",
            "POST / HTTP/1.1\nHost: a.localhost\nContent-Length: 1\nTransfer-Encoding: chunked\n\n",
            "POST / HTTP/1.1\nHost: a.localhost\nTransfer-Encoding: gzip, chunked\n\n",
        ] {
            assert!(parse(&head(bad)).is_err(), "{bad}");
        }
        assert!(parse(b"GET / HTTP/1.1\r\nHost: a.localhost\nX: y\r\n\r\n").is_err());
        let ws = "GET /ws HTTP/1.1\nHost: a.localhost\nConnection: keep-alive, Upgrade\nUpgrade: websocket\n\n";
        assert_eq!(parse(&head(ws)).unwrap().body, Body::Upgrade);
    }

    // ---- against servers in this process ----

    /// The proxy with one route, `shop`, to a server that treats each
    /// connection with `f`.
    async fn setup<F, Fut>(f: F) -> (u16, JoinSet<()>)
    where
        F: Fn(TcpStream) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local_port = server.local_addr().unwrap().port();
        let mut tasks = JoinSet::new();
        tasks.spawn(async move {
            while let Ok((c, _)) = server.accept().await {
                tokio::spawn(f(c));
            }
        });
        let port = start(&mut tasks, local_port).await;
        (port, tasks)
    }

    async fn start(tasks: &mut JoinSet<()>, local_port: u16) -> u16 {
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = proxy.local_addr().unwrap().port();
        let routes: Routes = Arc::new(move |n| {
            (n == "shop").then(|| Route {
                local_port,
                remote_port: 3000,
                what: "vite on port 3000 of box hz1".into(),
            })
        });
        tasks.spawn(serve(vec![proxy], routes));
        port
    }

    async fn read_head(c: &mut TcpStream) -> String {
        let mut h = Vec::new();
        while !h.ends_with(b"\r\n\r\n") {
            match c.read_u8().await {
                Ok(b) => h.push(b),
                Err(_) => break,
            }
        }
        String::from_utf8(h).unwrap()
    }

    async fn ask(port: u16, request: &str) -> String {
        let mut c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        c.write_all(&head(request)).await.unwrap();
        let mut out = String::new();
        timeout(Duration::from_secs(5), c.read_to_string(&mut out))
            .await
            .expect("the proxy hangs up")
            .unwrap();
        out
    }

    #[tokio::test]
    async fn several_requests_on_one_connection() {
        let (port, _tasks) = setup(|mut c| async move {
            loop {
                let h = read_head(&mut c).await;
                if h.is_empty() {
                    return;
                }
                assert!(h.contains("Host: localhost:3000\r\n"), "{h}");
                let mut body = Vec::new();
                if h.contains("chunked") {
                    while !body.ends_with(b"0\r\n\r\n") {
                        body.push(c.read_u8().await.unwrap());
                    }
                } else if h.contains("Content-Length: 5") {
                    body = vec![0; 5];
                    c.read_exact(&mut body).await.unwrap();
                }
                let line = h.lines().next().unwrap().to_string();
                let out = format!("{line} {}", body.len());
                let r = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{out}",
                    out.len()
                );
                c.write_all(r.as_bytes()).await.unwrap();
            }
        })
        .await;
        let mut c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        for (ask, body, want) in [
            ("GET /1", "\n", "GET /1 HTTP/1.1 0"),
            (
                "POST /2",
                "Content-Length: 5\n\nhello",
                "POST /2 HTTP/1.1 5",
            ),
            (
                "POST /3",
                "Transfer-Encoding: chunked\n\n3\nabc\n0\n\n",
                "POST /3 HTTP/1.1 13",
            ),
            ("GET /4", "\n", "GET /4 HTTP/1.1 0"),
        ] {
            let r = format!("{ask} HTTP/1.1\nHost: shop.localhost:1355\n{body}");
            c.write_all(&head(&r)).await.unwrap();
            assert!(read_head(&mut c).await.starts_with("HTTP/1.1 200"));
            let mut b = vec![0; want.len()];
            c.read_exact(&mut b).await.unwrap();
            assert_eq!(String::from_utf8(b).unwrap(), want);
        }
    }

    #[tokio::test]
    async fn a_websocket_talks_both_ways() {
        let (port, _tasks) = setup(|mut c| async move {
            let h = read_head(&mut c).await;
            assert!(h.contains("Upgrade: websocket"), "{h}");
            assert!(h.contains("Origin: http://localhost:3000\r\n"), "{h}");
            c.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                .await
                .unwrap();
            // Speaks first, then echoes; bytes that would confuse a parser.
            c.write_all(b"\x81\x02hi").await.unwrap();
            let mut b = [0u8; 6];
            while c.read_exact(&mut b).await.is_ok() {
                c.write_all(&b).await.unwrap();
            }
        })
        .await;
        let mut c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let ask = "GET /hmr HTTP/1.1\nHost: shop.localhost:1355\nOrigin: http://shop.localhost:1355\nConnection: Upgrade\nUpgrade: websocket\n\n";
        c.write_all(&head(ask)).await.unwrap();
        assert!(read_head(&mut c).await.starts_with("HTTP/1.1 101"));
        let mut hi = [0u8; 4];
        c.read_exact(&mut hi).await.unwrap();
        assert_eq!(&hi, b"\x81\x02hi");
        for _ in 0..3 {
            c.write_all(b"\r\n\r\n\0\xff").await.unwrap();
            let mut b = [0u8; 6];
            c.read_exact(&mut b).await.unwrap();
            assert_eq!(&b, b"\r\n\r\n\0\xff");
        }
    }

    #[tokio::test]
    async fn a_stream_arrives_as_it_is_written_and_ends_with_the_client() {
        let (ended, mut end) = tokio::sync::mpsc::channel::<()>(1);
        let (port, _tasks) = setup(move |mut c| {
            let ended = ended.clone();
            async move {
                read_head(&mut c).await;
                c.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
                    .await
                    .unwrap();
                // Never ends by itself.
                while c.write_all(b"data: 1\n\n").await.is_ok() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                let _ = ended.send(()).await;
            }
        })
        .await;
        let mut c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        c.write_all(&head("GET /sse HTTP/1.1\nHost: shop.localhost\n\n"))
            .await
            .unwrap();
        read_head(&mut c).await;
        for _ in 0..5 {
            let mut b = [0u8; 9];
            timeout(Duration::from_secs(5), c.read_exact(&mut b))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(&b, b"data: 1\n\n");
        }
        drop(c);
        timeout(Duration::from_secs(5), end.recv())
            .await
            .expect("the server hears that the browser left");
    }

    #[tokio::test]
    async fn problems_are_said_in_plain_text() {
        let (port, mut tasks) = setup(|c| async move { drop(c) }).await;
        let out = ask(port, "GET / HTTP/1.1\nHost: evil.example\n\n").await;
        assert!(out.starts_with("HTTP/1.1 403"), "{out}");
        let out = ask(port, "GET / HTTP/1.1\nHost: other.localhost\n\n").await;
        assert!(out.starts_with("HTTP/1.1 502"), "{out}");
        assert!(out.contains("Nothing is running as other.localhost"));
        assert!(out.contains("text/plain"));
        // A server that hangs up at once, as ssh does when nothing listens.
        let out = ask(port, "GET / HTTP/1.1\nHost: shop.localhost\n\n").await;
        assert!(out.starts_with("HTTP/1.1 502"), "{out}");
        assert!(out.contains("vite on port 3000 of box hz1"), "{out}");
        // No forward at all. The port is held, or another test could get it.
        let held = tokio::net::TcpSocket::new_v4().unwrap();
        held.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let p = held.local_addr().unwrap().port();
        let port = start(&mut tasks, p).await;
        let out = ask(port, "GET / HTTP/1.1\nHost: shop.localhost\n\n").await;
        assert!(out.contains("is down"), "{out}");
        // Endless headers.
        let big = format!(
            "GET / HTTP/1.1\nHost: shop.localhost\nCookie: {}\n\n",
            "x".repeat(MAX_HEAD)
        );
        assert!(ask(port, &big).await.starts_with("HTTP/1.1 431"));
    }

    #[tokio::test]
    async fn takes_the_next_free_port() {
        let (a, first) = bind(23_355).await.unwrap();
        let (b, _second) = bind(a).await.unwrap();
        assert!(b > a);
        for l in &first {
            assert!(l.local_addr().unwrap().ip().is_loopback());
        }
    }
}
