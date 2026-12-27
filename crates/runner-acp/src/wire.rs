//! Lines in and out. An agent can write anything: a line without an end,
//! megabytes of it, bytes that are no text.

use std::sync::Arc;

use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
};
use tokio::sync::mpsc;

/// A picture in an answer is a few megabytes. Nothing sensible is more.
pub const MAX_LINE: usize = 32 * 1024 * 1024;
const MAX_STDERR: usize = 64 * 1024;

/// Reads lines of at most `max` bytes; longer ones are left out.
pub struct Lines<R> {
    from: R,
    line: Vec<u8>,
    max: usize,
    too_long: bool,
}

impl<R: AsyncBufRead + Unpin> Lines<R> {
    pub fn new(from: R, max: usize) -> Self {
        Self {
            from,
            line: Vec::new(),
            max,
            too_long: false,
        }
    }

    /// The next line that isn't empty. Nothing is lost when this is dropped
    /// before it is done.
    pub async fn next(&mut self) -> std::io::Result<Option<String>> {
        loop {
            let bytes = self.from.fill_buf().await?;
            if bytes.is_empty() {
                let last = self.take();
                return Ok(last);
            }
            let end = bytes.iter().position(|b| *b == b'\n');
            let n = end.unwrap_or(bytes.len());
            if self.line.len() + n > self.max {
                self.too_long = true;
                self.line = Vec::new();
            }
            if !self.too_long {
                self.line.extend_from_slice(&bytes[..n]);
            }
            self.from.consume(end.map_or(n, |n| n + 1));
            if end.is_some()
                && let Some(l) = self.take()
            {
                return Ok(Some(l));
            }
        }
    }

    fn take(&mut self) -> Option<String> {
        let line = std::mem::take(&mut self.line);
        if std::mem::take(&mut self.too_long) {
            return None;
        }
        let s = String::from_utf8_lossy(&line);
        let s = s.trim();
        (!s.is_empty()).then(|| s.to_string())
    }
}

/// The end of what a program wrote to its stderr.
pub async fn tail(mut from: impl AsyncRead + Unpin) -> String {
    let mut all = Vec::new();
    let mut buf = [0u8; 8192];
    while let Ok(n) = from.read(&mut buf).await {
        if n == 0 {
            break;
        }
        all.extend_from_slice(&buf[..n]);
        if all.len() > 2 * MAX_STDERR {
            all.drain(..all.len() - MAX_STDERR);
        }
    }
    String::from_utf8_lossy(&all).into_owned()
}

/// Called with every line before the agent gets it.
#[derive(Clone)]
pub struct OnSend(pub Arc<dyn Fn(&str) + Send + Sync>);

impl std::fmt::Debug for OnSend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OnSend")
    }
}

/// Writes lines in order, without ever holding up who reads: an agent that
/// waits for us to read must not make us wait for it. The pipe is closed
/// when the sender is gone.
pub fn writer(mut to: impl AsyncWrite + Unpin + Send + 'static) -> mpsc::UnboundedSender<String> {
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(mut line) = rx.recv().await {
            line.push('\n');
            if to.write_all(line.as_bytes()).await.is_err() || to.flush().await.is_err() {
                break;
            }
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn long_and_broken_lines_do_no_harm() {
        let mut text = b"one\r\n\n  \n".to_vec();
        text.extend(vec![b'x'; 5000]);
        text.extend(b"\n\xff\xfetwo\nend");
        let r = tokio::io::BufReader::with_capacity(16, &text[..]);
        let mut l = Lines::new(r, 1000);
        assert_eq!(l.next().await.unwrap().as_deref(), Some("one"));
        assert_eq!(
            l.next().await.unwrap().as_deref(),
            Some("\u{fffd}\u{fffd}two")
        );
        assert_eq!(l.next().await.unwrap().as_deref(), Some("end"));
        assert_eq!(l.next().await.unwrap(), None);
    }

    #[tokio::test]
    async fn the_end_of_stderr_is_kept() {
        let text = [vec![b'a'; 500_000], b"last".to_vec()].concat();
        let t = tail(&text[..]).await;
        assert!(t.ends_with("last") && t.len() <= 2 * MAX_STDERR);
    }
}
