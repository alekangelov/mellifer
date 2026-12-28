//! What goes over the wire and into the log: a kind, a length, the bytes.

use std::io::{self, Read, Write};

/// The first line of every answer. Whatever a login script prints comes
/// before it and is skipped.
pub const HELLO: &[u8] = b"\nmellifer-box 1\n";

/// Bytes the command wrote to stdout (or its terminal).
pub const OUT: u8 = b'o';
/// Bytes the command wrote to stderr.
pub const ERR: u8 = b'e';
/// The command ended: its exit code, `i32`.
pub const EXIT: u8 = b'x';
/// From the box, not in the log: the log position of what follows and how
/// many input bytes the holder has, two `u64`.
pub const HERE: u8 = b'h';
/// Not in the log: the holder is gone without an [`EXIT`].
pub const GONE: u8 = b'z';
/// With [`GONE`]: this box never started it, and never will.
pub const NEVER: &[u8] = b"never here";
/// With [`GONE`]: it ran to its end, or was not to begin any more.
pub const OVER: &[u8] = b"over";
/// Not in the log: an answer to [`PING`].
pub const PONG: u8 = b'p';

/// To the box: a `u64` position in the input, then bytes for stdin.
pub const INPUT: u8 = b'i';
/// Stdin ends here: a `u64` position.
pub const END: u8 = b'd';
/// Columns and rows, two `u16`.
pub const SIZE: u8 = b's';
/// Hang up: a terminal's shell ends, as when its window is closed.
pub const HANG: u8 = b'k';
pub const PING: u8 = b'?';
/// The end was read: nothing needs the log any more.
pub const DONE: u8 = b'q';

/// Bytes before the payload.
pub const HEAD: u64 = 5;
/// No frame is larger, so a broken stream can't ask for all memory.
pub const MAX: usize = 1 << 20;

pub fn write(w: &mut impl Write, kind: u8, data: &[u8]) -> io::Result<()> {
    debug_assert!(data.len() <= MAX);
    let mut b = Vec::with_capacity(data.len() + HEAD as usize);
    b.push(kind);
    b.extend_from_slice(&(data.len() as u32).to_le_bytes());
    b.extend_from_slice(data);
    w.write_all(&b)
}

/// The next frame; `None` at a clean end.
pub fn read(r: &mut impl Read) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0; HEAD as usize];
    let mut n = 0;
    while n < head.len() {
        match r.read(&mut head[n..]) {
            Ok(0) if n == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > MAX {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a frame"));
    }
    let mut data = vec![0; len];
    r.read_exact(&mut data)?;
    Ok(Some((head[0], data)))
}

/// Skip to after [`HELLO`]. `Ok(false)`, with what came instead in `other`,
/// when the stream ends first.
pub fn find_hello(r: &mut impl Read, other: &mut Vec<u8>) -> io::Result<bool> {
    let mut b = [0];
    // The first line may have nothing before it.
    other.push(b'\n');
    while !other.ends_with(HELLO) {
        if other.len() > MAX || r.read(&mut b)? == 0 {
            return Ok(false);
        }
        other.push(b[0]);
    }
    Ok(true)
}

/// The `n`th little-endian `u64` of `b`.
pub fn u64_at(b: &[u8], n: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        b.get(n * 8..n * 8 + 8)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_come_back_whole() {
        let mut b = Vec::new();
        write(&mut b, OUT, b"hello").unwrap();
        write(&mut b, EXIT, &0i32.to_le_bytes()).unwrap();
        let mut r = &b[..];
        assert_eq!(read(&mut r).unwrap().unwrap(), (OUT, b"hello".to_vec()));
        assert_eq!(read(&mut r).unwrap().unwrap().0, EXIT);
        assert!(read(&mut r).unwrap().is_none());
        assert!(read(&mut &b[..7]).is_err(), "cut in the middle");
        assert!(read(&mut &[b'o', 255, 255, 255, 255][..]).is_err());
    }

    #[test]
    fn what_a_login_script_prints_is_skipped() {
        let mut said = b"Welcome!\nlast login\n".to_vec();
        said.extend_from_slice(&HELLO[1..]);
        said.extend_from_slice(b"rest");
        let mut r = &said[..];
        assert!(find_hello(&mut r, &mut Vec::new()).unwrap());
        assert_eq!(r, b"rest");
        assert!(find_hello(&mut &HELLO[1..], &mut Vec::new()).unwrap());
        assert!(!find_hello(&mut &b"no such file"[..], &mut Vec::new()).unwrap());
    }
}
