//! Where lines were in an older tree.

use super::{File, Kind, State};

/// The line in the older tree that is `start` of `path` in the newer one.
/// `changes` is the diff between them. `None` when any of the `count` lines
/// from there changed, or nobody knows.
pub fn line_before(changes: &[File], path: &str, start: u32, count: u32) -> Option<u32> {
    // A file with nothing in it, or none: it has only one place.
    if count == 0 {
        return Some(start);
    }
    let Some(f) = changes.iter().find(|f| f.path == path) else {
        return Some(start);
    };
    if f.left_out > 0 || f.binary || matches!(f.state, State::New | State::Deleted) {
        return None;
    }
    let mut before = i64::from(start);
    for h in &f.hunks {
        // The line of the newer tree that comes next.
        let mut next = h.new_start.max(1);
        for l in &h.lines {
            match l.kind {
                Kind::Removed if next <= start => before += 1,
                Kind::Removed if next < start + count => return None,
                Kind::Added if next < start => before -= 1,
                Kind::Added if next < start + count => return None,
                _ => {}
            }
            next += u32::from(l.kind != Kind::Removed);
        }
    }
    u32::try_from(before).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::parse;

    #[test]
    fn a_line_is_followed_back() {
        let diff = ":100644 100644 1 2 M\ta\n\ndiff --git a/a b/a\n--- a/a\n+++ b/a\n\
                    @@ -1,4 +1,5 @@\n a\n-b\n+B\n+C\n c\n d\n\
                    @@ -20,3 +21,2 @@\n x\n-y\n z\n";
        let f = parse(diff.as_bytes(), true);
        let at = |start, count| line_before(&f, "a", start, count);
        // Line 4 is `c`; the hunk's lines are b, then B and C.
        assert_eq!((at(1, 1), at(4, 3), at(10, 5)), (Some(1), Some(3), Some(9)));
        assert_eq!((at(1, 2), at(3, 2), at(20, 3)), (None, None, None));
        // `z`, after the line that is gone.
        assert_eq!((at(22, 1), at(30, 3)), (Some(22), Some(30)));
        assert_eq!(line_before(&f, "other", 7, 3), Some(7));
        assert_eq!(line_before(&f, "new", 0, 0), Some(0));
    }
}
