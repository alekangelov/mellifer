//! Which part of a change is meant, and files put together from two versions.
//!
//! Always by line numbers and with the bytes of the files themselves: what a
//! screen shows as text has lost its line endings and odd characters.

use std::collections::HashMap;

use crate::carry::{Git, words};

type Result<T> = std::result::Result<T, String>;

/// Lines of a file: where they begin, from 1, and how many.
pub type Part = (u32, u32);

/// Lines that differ: where they begin, counted from 1, and how many there
/// are. Without any it is the line before which they were.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Run {
    pub old: Part,
    pub new: Part,
}

/// A changed file, or some of its changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Edit {
    /// Inside the project's folder.
    pub path: String,
    /// Its name before, if it was moved.
    pub was: Option<String>,
    /// `None`: all of it.
    pub runs: Option<Vec<Run>>,
}

/// For the other end; [`parse`] reads it.
pub fn text(edits: &[Edit]) -> String {
    let mut t = String::new();
    for e in edits {
        let runs = e.runs.as_ref().map_or("all".into(), |runs| {
            let one = |r: &Run| format!("{},{},{},{}", r.old.0, r.old.1, r.new.0, r.new.1);
            runs.iter().map(one).collect::<Vec<_>>().join(";")
        });
        let was = e.was.as_deref().unwrap_or_default();
        t.push_str(&format!("{}\0{was}\0{runs}\0", e.path));
    }
    t
}

pub fn parse(t: &str) -> Option<Vec<Edit>> {
    let mut words = t.split_terminator('\0');
    let mut all = Vec::new();
    while let Some(path) = words.next() {
        let was = Some(words.next()?).filter(|w| !w.is_empty());
        let run = |r: &str| {
            let n: Vec<u32> = r
                .split(',')
                .map(|n| n.parse().ok())
                .collect::<Option<_>>()?;
            let [a, b, c, d] = n[..] else { return None };
            Some(Run {
                old: (a, b),
                new: (c, d),
            })
        };
        let runs = match words.next()? {
            "all" => None,
            "" => Some(Vec::new()),
            r => Some(r.split(';').map(run).collect::<Option<_>>()?),
        };
        all.push(Edit {
            path: path.into(),
            was: was.map(String::from),
            runs,
        });
    }
    Some(all)
}

/// `base` with some of its lines replaced by lines of `from`: each time
/// `(where, how many)` in the one and in the other. `None` if that doesn't
/// fit the files.
pub fn splice(base: &[u8], from: &[u8], runs: &[(Part, Part)]) -> Option<Vec<u8>> {
    let lines = |b: &[u8]| -> Vec<Vec<u8>> {
        b.split_inclusive(|c| *c == b'\n')
            .map(<[u8]>::to_vec)
            .collect()
    };
    let crlf = |l: &[Vec<u8>]| {
        let ends = l.iter().filter(|l| l.ends_with(b"\n"));
        let two = ends.clone().filter(|l| l.ends_with(b"\r\n")).count();
        (two, ends.count() - two)
    };
    let (b, f) = (lines(base), lines(from));
    let (two, one) = crlf(&b);
    let range = |(at, n): (u32, u32), len: usize| {
        let at = (at as usize).checked_sub(1)?;
        let end = at.checked_add(n as usize)?;
        (end <= len).then_some(at..end)
    };
    let mut out: Vec<u8> = Vec::with_capacity(base.len());
    let mut put = |l: &[u8]| {
        // The last line of a file may have no end; one that is followed does.
        if out.last().is_some_and(|c| *c != b'\n') && !l.is_empty() {
            out.extend_from_slice(if two > one { b"\r\n" } else { b"\n" });
        }
        out.extend_from_slice(l);
    };
    let mut done = 0;
    for (here, there) in runs {
        let (here, there) = (range(*here, b.len())?, range(*there, f.len())?);
        b.get(done..here.start)?.iter().for_each(|l| put(l));
        f[there].iter().for_each(|l| put(l));
        done = here.end;
    }
    b[done..].iter().for_each(|l| put(l));
    Some(out)
}

/// A file in a tree: its mode and content. All zeros: it isn't there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub mode: String,
    pub id: String,
}

impl Entry {
    pub fn there(&self) -> bool {
        self.mode != "000000"
    }

    pub fn is_file(&self) -> bool {
        self.mode.starts_with("100")
    }

    /// As `update-index --index-info` takes it.
    pub fn line(&self, name: &[u8]) -> Vec<u8> {
        let mode = if self.there() { &self.mode[..] } else { "0" };
        [format!("{mode} {}\t", self.id).as_bytes(), name, b"\0"].concat()
    }
}

/// The files that differ between two trees, before and after.
pub(crate) type Differ = HashMap<Vec<u8>, (Entry, Entry)>;

pub(crate) fn differ(g: &Git, old: &str, new: &str) -> Result<Differ> {
    let args = ["diff-tree", "-r", "-z", "--no-renames", old, new];
    let out = g.bytes(&args, b"")?;
    let mut w = words(&out);
    let mut all = HashMap::new();
    while let (Some(info), Some(name)) = (w.next(), w.next()) {
        let info = String::from_utf8_lossy(info);
        let [a, b, x, y, _] = info.trim_start_matches(':').split(' ').collect::<Vec<_>>()[..]
        else {
            return Err("git said something unexpected".into());
        };
        let entry = |mode: &str, id: &str| Entry {
            mode: mode.into(),
            id: id.into(),
        };
        all.insert(name.to_vec(), (entry(a, x), entry(b, y)));
    }
    Ok(all)
}

/// The names in the repository of what an edit is about: its file, and the
/// one it was before.
pub(crate) struct Names {
    pub path: Vec<u8>,
    pub was: Option<Vec<u8>>,
}

/// Find the edits' files among those that differ. `None` if one isn't there:
/// then the edits are about something else.
pub(crate) fn names(all: &Differ, prefix: &str, edits: &[Edit]) -> Option<Vec<Names>> {
    // A name that isn't UTF-8 was shown with marks in it.
    let mut shown: HashMap<String, Option<&Vec<u8>>> = HashMap::new();
    for name in all.keys() {
        let twice = shown.contains_key(&*String::from_utf8_lossy(name));
        let real = (!twice).then_some(name);
        shown.insert(String::from_utf8_lossy(name).into_owned(), real);
    }
    let find = |p: &String| {
        let full = match prefix {
            "" => p.clone(),
            d => format!("{d}/{p}"),
        };
        shown.get(&full).copied().flatten().cloned()
    };
    edits
        .iter()
        .map(|e| {
            let was = match &e.was {
                Some(w) => Some(find(w)?),
                None => None,
            };
            Some(Names {
                path: find(&e.path)?,
                was,
            })
        })
        .collect()
}

pub(crate) fn blob(g: &Git, e: &Entry) -> Result<Vec<u8>> {
    if !e.there() {
        return Ok(Vec::new());
    }
    g.bytes(&["cat-file", "blob", &e.id], b"")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(base: &str, from: &str, runs: &[(Part, Part)]) -> Option<String> {
        splice(base.as_bytes(), from.as_bytes(), runs).map(|b| String::from_utf8(b).unwrap())
    }

    #[test]
    fn lines_go_back_with_their_own_endings() {
        let new = "a\r\nB\r\nc\r\nd\r\n";
        let old = "a\r\nb\r\nc\r\n";
        let b = ((2, 1), (2, 1));
        let d = ((4, 1), (4, 0));
        assert_eq!(s(new, old, &[b]).unwrap(), "a\r\nb\r\nc\r\nd\r\n");
        assert_eq!(s(new, old, &[d]).unwrap(), "a\r\nB\r\nc\r\n");
        assert_eq!(s(new, old, &[b, d]).unwrap(), old);
        assert_eq!(s(new, old, &[]).unwrap(), new);
    }

    #[test]
    fn the_last_line_may_have_no_end() {
        // The end was added together with a line.
        let r = [((2, 2), (2, 1))];
        assert_eq!(s("a\nb\nc\n", "a\nb", &r).unwrap(), "a\nb");
        // A line comes after one without an end: they must not become one.
        assert_eq!(
            s("a\nb", "a\nb\nc\n", &[((3, 0), (3, 1))]).unwrap(),
            "a\nb\nc\n"
        );
        assert_eq!(s("", "x", &[((1, 0), (1, 1))]).unwrap(), "x");
        assert_eq!(s("x", "", &[((1, 1), (1, 0))]).unwrap(), "");
    }

    #[test]
    fn what_does_not_fit_is_refused() {
        for bad in [
            &[((4, 1), (1, 1))][..],
            &[((1, 1), (9, 1))],
            &[((0, 1), (1, 1))],
            &[((2, 1), (2, 1)), ((1, 1), (1, 1))],
            &[((u32::MAX, u32::MAX), (1, 1))],
        ] {
            assert_eq!(s("a\nb\nc\n", "a\nb\nc\n", bad), None, "{bad:?}");
        }
    }

    #[test]
    fn edits_travel() {
        let all = vec![
            Edit {
                path: "a b\n;.txt".into(),
                was: Some("old".into()),
                runs: Some(vec![
                    Run {
                        old: (1, 2),
                        new: (3, 0),
                    },
                    Run {
                        old: (5, 0),
                        new: (6, 7),
                    },
                ]),
            },
            Edit {
                path: "all".into(),
                ..Edit::default()
            },
            Edit {
                path: "none".into(),
                was: None,
                runs: Some(Vec::new()),
            },
        ];
        assert_eq!(parse(&text(&all)).unwrap(), all);
        assert_eq!(parse("").unwrap(), []);
        assert_eq!(parse("a\0"), None);
        assert_eq!(parse("a\0\x001,2\0"), None);
    }
}
