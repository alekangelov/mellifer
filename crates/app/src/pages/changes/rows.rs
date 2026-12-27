//! A review as a list of rows, and moving between its parts. Plain data: the
//! list draws only the rows on screen, so there is one for each line.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::SharedString;
use mellifer_protocol::Id;
use mellifer_protocol::review::{
    DiffLine, FileState, Flag, FlagKind, Hunk, LineKind, Review, ReviewComment, ReviewFile,
};

/// Lines that are opened at a time where nothing changed.
pub const STEP: u32 = 20;
/// Fewer unchanged lines than this at the end of a part: the file ends there.
const CONTEXT: usize = 3;

/// Numbers are places in the review: file, part, line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// What the agent said, what stands out.
    Top,
    File(usize),
    /// Why there is nothing to read in this file, or not all of it.
    Note(usize, Note),
    Part(usize, usize),
    Line(usize, usize, usize),
    /// Side by side: the line before and the one after.
    Pair(usize, usize, Option<usize>, Option<usize>),
    /// Unchanged lines that are folded, before part `n` (or after the last).
    Gap(usize, usize),
    /// An unchanged line that was opened: file, gap, number after the change.
    Open(usize, usize, u32),
    /// What stands out: file, part (`None`: the whole file), which flag.
    Flag(usize, Option<usize>, usize),
    Comment(Id),
    /// The comment being written.
    Draft,
    /// Room under the last line.
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    Binary,
    /// No line changed: moved, or only its permissions.
    NoLines,
    /// So many parts were left out.
    LeftOut(u32),
}

/// The text of a file, for opening what didn't change.
#[derive(Debug, Clone, Default)]
pub struct Opened {
    /// Empty while it is being read.
    pub lines: Arc<Vec<SharedString>>,
    /// By gap: how many lines are open at its top and at its bottom.
    pub open: HashMap<usize, (u32, u32)>,
}

/// Where a comment is, or will be.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spot {
    pub path: String,
    /// The first line it is about, on the side `removed` says.
    pub line: Option<u32>,
    pub removed: bool,
    pub quote: String,
}

impl Spot {
    /// Is it about this line, on its side?
    pub fn covers(&self, no: Option<u32>) -> bool {
        let (Some(from), Some(no)) = (self.line, no) else {
            return false;
        };
        let more = self.quote.matches('\n').count() as u32;
        (from..=from.saturating_add(more)).contains(&no)
    }

    pub fn of(c: &ReviewComment) -> Spot {
        Spot {
            path: c.path.clone(),
            line: c.line,
            removed: c.removed,
            quote: c.quote.clone(),
        }
    }

    /// The last line it is about: it is shown under that one.
    fn last(&self) -> Option<u32> {
        let more = self.quote.split('\n').count() as u32 - 1;
        self.line.map(|l| l + more)
    }
}

/// How the user wants to see it.
#[derive(Debug, Default)]
pub struct Show {
    pub two: bool,
    /// Files the user opened or shut, by path.
    pub shut: HashMap<String, bool>,
    /// Seen parts that were opened again.
    pub again: HashSet<String>,
    pub opened: HashMap<String, Opened>,
    pub draft: Option<Spot>,
    /// The comment that is being changed: the draft stands for it.
    pub editing: Option<Id>,
}

impl Show {
    pub fn is_shut(&self, f: &ReviewFile) -> bool {
        let all_seen = !f.hunks.is_empty() && f.hunks.iter().all(|h| h.seen);
        let folded = f.generated || all_seen;
        self.shut.get(&f.path).copied().unwrap_or(folded)
    }

    pub fn folds(&self, h: &Hunk) -> bool {
        h.seen && !self.again.contains(&h.id)
    }
}

/// How many parts are not seen, and how many there are.
pub fn left(files: &[ReviewFile]) -> (usize, usize) {
    let all = files.iter().flat_map(|f| &f.hunks);
    all.fold((0, 0), |(l, n), h| (l + usize::from(!h.seen), n + 1))
}

fn end_of(h: &Hunk, new: bool) -> u32 {
    let last = |l: &DiffLine| if new { l.new } else { l.old };
    match h.lines.iter().rev().find_map(last) {
        Some(n) => n + 1,
        // Git gives the line before when there is none.
        None if new => h.new_start + 1,
        None => h.old_start + 1,
    }
}

fn start_of(h: &Hunk) -> u32 {
    let first = h.lines.iter().find_map(|l| l.new);
    first.unwrap_or(h.new_start + 1)
}

/// Unchanged lines between two parts: from, to (without it), as numbered
/// after the change, and what to add for the number before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gap {
    pub from: u32,
    /// `None`: to the end of a file that isn't read yet.
    pub to: Option<u32>,
    pub shift: i64,
}

impl Gap {
    pub fn len(&self) -> Option<u32> {
        self.to.map(|t| t.saturating_sub(self.from))
    }
}

/// What is folded before part `n` of `f`, or after its last one.
pub fn gap(f: &ReviewFile, n: usize, read: Option<&Opened>) -> Option<Gap> {
    if matches!(f.state, FileState::New | FileState::Deleted) || f.hunks.is_empty() {
        return None;
    }
    let before = n.checked_sub(1).map(|i| &f.hunks[i]);
    let from = before.map_or(1, |h| end_of(h, true));
    let shift = before.map_or(0, |h| i64::from(end_of(h, false)) - i64::from(from));
    let to = match f.hunks.get(n) {
        Some(h) => Some(start_of(h)),
        // Parts that were left out may be there.
        None if f.left_out > 0 => return None,
        None => {
            let lines = &before?.lines;
            let same = lines.iter().rev().take_while(|l| l.kind == LineKind::Same);
            if same.count() < CONTEXT {
                return None;
            }
            let read = read.filter(|r| !r.lines.is_empty());
            read.map(|r| r.lines.len() as u32 + 1)
        }
    };
    to.is_none_or(|t| t > from)
        .then_some(Gap { from, to, shift })
}

/// Whether `text` is the file the review is about: the agent may have written
/// in it since.
pub fn fits(f: &ReviewFile, text: &[SharedString]) -> bool {
    f.hunks.iter().flat_map(|h| &h.lines).all(|l| match l.new {
        Some(n) => text
            .get((n as usize).wrapping_sub(1))
            .is_some_and(|t| t.trim_end() == l.text.trim_end()),
        None => true,
    })
}

/// The line of `h` that flag `fl` is about.
fn flagged(h: &Hunk, fl: &Flag) -> Option<usize> {
    let n = fl.line?;
    let gone = |l: &DiffLine| l.kind == LineKind::Removed;
    let old = || h.lines.iter().position(|l| gone(l) && l.old == Some(n));
    let new = || h.lines.iter().position(|l| !gone(l) && l.new == Some(n));
    match fl.kind {
        FlagKind::TestRemoved | FlagKind::TestWeaker => old().or_else(new),
        _ => new().or_else(old),
    }
}

/// Flags of the file itself, not told at one of its parts.
pub fn own_flags(f: &ReviewFile) -> impl Iterator<Item = usize> + '_ {
    let told = |x: &Flag| f.hunks.iter().any(|h| h.flags.contains(x));
    (0..f.flags.len()).filter(move |i| !told(&f.flags[*i]))
}

/// Everything that stands out in a file, each once.
pub fn all_flags(f: &ReviewFile) -> impl Iterator<Item = (Option<usize>, usize, &Flag)> {
    let own = own_flags(f).map(|i| (None, i, &f.flags[i]));
    let parts = f.hunks.iter().enumerate().flat_map(|(n, h)| {
        let all = h.flags.iter().enumerate();
        all.map(move |(i, x)| (Some(n), i, x))
    });
    own.chain(parts)
}

struct Out<'a> {
    rows: Vec<Row>,
    /// Comments that have no place yet, and the draft (`None`).
    wait: Vec<(Option<Id>, Spot)>,
    show: &'a Show,
}

impl Out<'_> {
    fn put(&mut self, which: impl Fn(&Spot) -> bool) {
        let rows = &mut self.rows;
        self.wait.retain(|(id, s)| {
            let here = which(s);
            if here {
                rows.push(id.map_or(Row::Draft, Row::Comment));
            }
            !here
        });
    }

    /// What is about the line with these numbers.
    fn under(&mut self, path: &str, old: Option<u32>, new: Option<u32>) {
        if self.wait.is_empty() {
            return;
        }
        self.put(|s| {
            let n = if s.removed { old } else { new };
            s.path == path && n.is_some() && s.last() == n
        });
    }

    fn part(&mut self, f: usize, file: &ReviewFile, n: usize) {
        let h = &file.hunks[n];
        self.rows.push(Row::Part(f, n));
        if self.show.folds(h) {
            // What was said about it stays in sight.
            let (a, b) = (start_of(h), end_of(h, true));
            let (c, d) = (h.old_start, end_of(h, false));
            self.put(|s| {
                let (from, to) = if s.removed { (c, d) } else { (a, b) };
                s.path == file.path && s.last().is_some_and(|l| l >= from && l < to)
            });
            return;
        }
        let at: Vec<Option<usize>> = h.flags.iter().map(|x| flagged(h, x)).collect();
        for (i, _) in at.iter().enumerate().filter(|(_, a)| a.is_none()) {
            self.rows.push(Row::Flag(f, Some(n), i));
        }
        let after = |out: &mut Self, old: Option<usize>, new: Option<usize>| {
            for (i, a) in at.iter().enumerate() {
                if a.is_some() && (*a == old || *a == new) {
                    out.rows.push(Row::Flag(f, Some(n), i));
                }
            }
            let old = old.and_then(|i| h.lines[i].old);
            let new = new.and_then(|i| h.lines[i].new);
            out.under(&file.path, old, new);
        };
        if self.show.two {
            for (a, b) in pairs(h) {
                self.rows.push(Row::Pair(f, n, a, b));
                after(self, a, b);
            }
            return;
        }
        for (i, l) in h.lines.iter().enumerate() {
            self.rows.push(Row::Line(f, n, i));
            let old = (l.kind != LineKind::Added).then_some(i);
            let new = (l.kind != LineKind::Removed).then_some(i);
            after(self, old, new);
        }
    }

    fn gap(&mut self, f: usize, file: &ReviewFile, n: usize) {
        let read = self.show.opened.get(&file.path);
        let Some(g) = gap(file, n, read) else { return };
        let (top, bottom) = read
            .filter(|r| !r.lines.is_empty())
            .and_then(|r| r.open.get(&n).copied())
            .unwrap_or_default();
        let len = g.len().unwrap_or(u32::MAX);
        let top = top.min(len);
        let bottom = bottom.min(len - top);
        let open = |out: &mut Self, lines: std::ops::Range<u32>| {
            for l in lines {
                out.rows.push(Row::Open(f, n, l));
                let old = u32::try_from(i64::from(l) + g.shift).ok();
                out.under(&file.path, old, Some(l));
            }
        };
        open(self, g.from..g.from + top);
        if top + bottom < len {
            self.rows.push(Row::Gap(f, n));
        }
        if let Some(to) = g.to {
            open(self, to - bottom..to);
        }
    }
}

/// Lines beside each other: what was removed and what came for it.
fn pairs(h: &Hunk) -> Vec<(Option<usize>, Option<usize>)> {
    fn flush(
        out: &mut Vec<(Option<usize>, Option<usize>)>,
        old: &mut Vec<usize>,
        new: &mut Vec<usize>,
    ) {
        for i in 0..old.len().max(new.len()) {
            out.push((old.get(i).copied(), new.get(i).copied()));
        }
        old.clear();
        new.clear();
    }
    let mut out = Vec::with_capacity(h.lines.len());
    let (mut old, mut new) = (Vec::new(), Vec::new());
    for (i, l) in h.lines.iter().enumerate() {
        match l.kind {
            LineKind::Removed => {
                if !new.is_empty() {
                    flush(&mut out, &mut old, &mut new);
                }
                old.push(i);
            }
            LineKind::Added => new.push(i),
            LineKind::Same => {
                flush(&mut out, &mut old, &mut new);
                out.push((Some(i), Some(i)));
            }
        }
    }
    flush(&mut out, &mut old, &mut new);
    out
}

pub fn rows(r: &Review, show: &Show) -> Vec<Row> {
    let shown = r.comments.iter().filter(|c| !c.done);
    let shown = shown.filter(|c| show.editing != Some(c.id));
    let mut wait: Vec<(Option<Id>, Spot)> = shown.map(|c| (Some(c.id), Spot::of(c))).collect();
    if let Some(d) = &show.draft {
        wait.push((None, d.clone()));
    }
    let mut out = Out {
        rows: vec![Row::Top],
        wait,
        show,
    };
    // About files that aren't in this review.
    out.put(|s| !r.files.iter().any(|f| f.path == s.path));
    for (f, file) in r.files.iter().enumerate() {
        out.rows.push(Row::File(f));
        if show.is_shut(file) {
            // The file's line counts its comments. The draft is never hidden.
            out.wait.retain(|(id, s)| {
                if s.path == file.path && id.is_none() {
                    out.rows.push(Row::Draft);
                }
                s.path != file.path
            });
            continue;
        }
        for i in own_flags(file) {
            out.rows.push(Row::Flag(f, None, i));
        }
        // Their line is gone.
        out.put(|s| s.path == file.path && s.line.is_none());
        if file.binary {
            out.rows.push(Row::Note(f, Note::Binary));
        } else if file.hunks.is_empty() && file.left_out == 0 {
            out.rows.push(Row::Note(f, Note::NoLines));
        }
        for n in 0..file.hunks.len() {
            out.gap(f, file, n);
            out.part(f, file, n);
        }
        out.gap(f, file, file.hunks.len());
        if file.left_out > 0 {
            out.rows.push(Row::Note(f, Note::LeftOut(file.left_out)));
        }
        // On a line that isn't on screen: folded, or left out.
        out.put(|s| s.path == file.path);
    }
    out.rows.push(Row::End);
    out.rows
}

/// What `now` has instead of `was`: rows that stay at the start, rows that
/// go, rows that come.
pub fn between(was: &[Row], now: &[Row]) -> (usize, usize, usize) {
    let same = was.iter().zip(now).take_while(|(a, b)| a == b).count();
    let (a, b) = (&was[same..], &now[same..]);
    let end = a.iter().rev().zip(b.iter().rev());
    let end = end.take_while(|(a, b)| a == b).count();
    (same, a.len() - end, b.len() - end)
}

/// A place in the list, from 0 to 1, and whether it is a comment.
pub type Mark = (f32, bool);

pub fn marks(rows: &[Row]) -> Vec<Mark> {
    let n = rows.len().max(1) as f32;
    let all = rows.iter().enumerate();
    all.filter_map(|(i, r)| match r {
        Row::Flag(..) => Some((i as f32 / n, false)),
        Row::Comment(_) => Some((i as f32 / n, true)),
        _ => None,
    })
    .collect()
}

/// The file and part a row belongs to.
pub fn place(row: &Row) -> Option<(usize, Option<usize>)> {
    match row {
        Row::File(f) | Row::Note(f, _) | Row::Gap(f, _) | Row::Open(f, _, _) => Some((*f, None)),
        Row::Flag(f, n, _) => Some((*f, *n)),
        Row::Part(f, n) | Row::Line(f, n, _) | Row::Pair(f, n, _, _) => Some((*f, Some(*n))),
        Row::Top | Row::Comment(_) | Row::Draft | Row::End => None,
    }
}

/// The file on screen when `top` is the first row there.
pub fn file_at(rows: &[Row], top: usize) -> Option<usize> {
    let upto = &rows[..rows.len().min(top + 1)];
    upto.iter().rev().find_map(|r| place(r).map(|p| p.0))
}

/// The row of a part, or of the file's own line.
pub fn find(rows: &[Row], f: usize, part: Option<usize>) -> Option<usize> {
    let part = part.and_then(|n| rows.iter().position(|r| *r == Row::Part(f, n)));
    part.or_else(|| rows.iter().position(|r| *r == Row::File(f)))
}

/// The next place to read from row `at` on: a part, or a file that has none.
/// `fresh`: only what wasn't seen yet.
pub fn step(
    rows: &[Row],
    files: &[ReviewFile],
    at: Option<usize>,
    down: bool,
    fresh: bool,
) -> Option<usize> {
    let stop = |i: &usize| match rows[*i] {
        Row::Part(f, n) => !(fresh && files[f].hunks[n].seen),
        Row::File(f) => !fresh && files[f].hunks.is_empty(),
        _ => false,
    };
    from(rows, at, down, stop)
}

/// The next file from row `at` on. Up goes to the top of this one first.
pub fn step_file(rows: &[Row], at: Option<usize>, down: bool) -> Option<usize> {
    from(rows, at, down, |i| matches!(rows[*i], Row::File(_)))
}

fn from(
    rows: &[Row],
    at: Option<usize>,
    down: bool,
    stop: impl Fn(&usize) -> bool,
) -> Option<usize> {
    match (at, down) {
        (None, _) => (0..rows.len()).find(stop),
        (Some(at), true) => (at + 1..rows.len()).find(stop),
        (Some(at), false) => (0..at).rev().find(stop),
    }
}

/// The part at `at` is gone: the first one after it that is still there and
/// not read.
pub fn next_left(
    (was, old): (&[Row], &Review),
    (now, new): (&[Row], &Review),
    at: usize,
) -> Option<usize> {
    was.get(at..)?.iter().find_map(|r| {
        let Row::Part(f, n) = r else { return None };
        let id = &old.files[*f].hunks[*n].id;
        now.iter().position(|r| match r {
            Row::Part(f, n) => {
                let h = &new.files[*f].hunks[*n];
                h.id == *id && !h.seen
            }
            _ => false,
        })
    })
}

/// Where to hold the list when the review becomes another one: the row for
/// the same part and line, else the same file.
pub fn same_place(
    (was, old): (&[Row], &Review),
    (now, new): (&[Row], &Review),
    at: usize,
) -> Option<usize> {
    let row = was.get(at)?;
    let Some((f, n)) = place(row) else {
        // A comment, or the top of it all.
        return now.iter().position(|r| r == row);
    };
    let find_file = |p: &str| new.files.iter().position(|x| x.path == p);
    let Some(file) = find_file(&old.files[f].path) else {
        // Taken back, or committed: what came after it.
        let next = old.files[f..].iter().find_map(|x| find_file(&x.path));
        return find(now, next?, None);
    };
    let id = n.map(|n| &old.files[f].hunks[n].id);
    let part = id.and_then(|id| new.files[file].hunks.iter().position(|h| h.id == *id));
    // Also when it goes from one column to two, or back.
    let line = |r: &Row| match r {
        Row::Line(_, _, i) => Some(*i),
        Row::Pair(_, _, a, b) => b.or(*a),
        _ => None,
    };
    let (Some(i), Some(n)) = (line(row), part) else {
        return find(now, file, part);
    };
    let exact = now.iter().position(|x| match x {
        Row::Line(f, m, j) => (*f, *m, *j) == (file, n, i),
        Row::Pair(f, m, a, b) => (*f, *m) == (file, n) && (*a == Some(i) || *b == Some(i)),
        _ => false,
    });
    exact.or_else(|| find(now, file, part))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `" a"`, `"-b"`, `"+c"`; numbered from `at` on both sides.
    pub fn hunk(id: &str, at: u32, lines: &[&str]) -> Hunk {
        fn next(n: &mut u32) -> Option<u32> {
            *n += 1;
            Some(*n - 1)
        }
        let (mut a, mut b) = (at, at);
        let lines = lines
            .iter()
            .map(|l| {
                let (kind, old, new) = match &l[..1] {
                    "-" => (LineKind::Removed, next(&mut a), None),
                    "+" => (LineKind::Added, None, next(&mut b)),
                    _ => (LineKind::Same, next(&mut a), next(&mut b)),
                };
                DiffLine {
                    kind,
                    old,
                    new,
                    text: l[1..].into(),
                    ..Default::default()
                }
            })
            .collect();
        Hunk {
            id: id.into(),
            old_start: at,
            new_start: at,
            lines,
            ..Default::default()
        }
    }

    fn file(path: &str, hunks: Vec<Hunk>) -> ReviewFile {
        ReviewFile {
            path: path.into(),
            hunks,
            ..Default::default()
        }
    }

    fn review(files: Vec<ReviewFile>) -> Review {
        Review {
            files,
            ..Default::default()
        }
    }

    fn comment(id: Id, path: &str, line: Option<u32>, quote: &str) -> ReviewComment {
        ReviewComment {
            id,
            path: path.into(),
            line,
            quote: quote.into(),
            ..Default::default()
        }
    }

    #[test]
    fn unchanged_lines_are_folded_between_the_parts() {
        let a = [" 1", " 2", " 3", "-x", "+y", "+z", " 4", " 5", " 6"];
        let a = hunk("a", 4, &a);
        let mut b = hunk("b", 30, &[" 1", "-x"]);
        b.lines[0].new = Some(31);
        let mut f = file("a.rs", vec![a, b]);
        let first = Gap {
            from: 1,
            to: Some(4),
            shift: 0,
        };
        assert_eq!(gap(&f, 0, None), Some(first));
        let mid = gap(&f, 1, None).unwrap();
        // One line more after the change.
        assert_eq!((mid.from, mid.to, mid.shift), (12, Some(31), -1));
        assert_eq!(gap(&f, 2, None), None, "the file ends there");
        f.hunks.pop();
        let last = gap(&f, 1, None).unwrap();
        assert_eq!(last.to, None, "nobody knows how long it is");
        let read = Opened {
            lines: Arc::new(vec!["".into(); 14]),
            ..Default::default()
        };
        assert_eq!(gap(&f, 1, Some(&read)).unwrap().len(), Some(3));
        f.state = FileState::New;
        assert_eq!(gap(&f, 0, None), None);
    }

    #[test]
    fn folded_lines_open_a_bit_at_a_time() {
        let r = review(vec![file("a", vec![hunk("a", 101, &["+x"])])]);
        let mut show = Show::default();
        assert_eq!(rows(&r, &show)[2], Row::Gap(0, 0));
        let read = Opened {
            lines: Arc::new(vec!["".into(); 200]),
            open: [(0, (0, STEP))].into(),
        };
        show.opened.insert("a".into(), read);
        let all = rows(&r, &show);
        assert_eq!(all[2], Row::Gap(0, 0));
        assert_eq!(all[3], Row::Open(0, 0, 81));
        assert_eq!(all[22], Row::Open(0, 0, 100));
        assert_eq!(all[23], Row::Part(0, 0));
        let open = &mut show.opened.get_mut("a").unwrap().open;
        open.insert(0, (60, 60));
        let all = rows(&r, &show);
        let n = all.iter().filter(|r| matches!(r, Row::Open(..))).count();
        assert_eq!(n, 100, "no line twice");
        assert!(!all.contains(&Row::Gap(0, 0)));
    }

    #[test]
    fn what_was_seen_folds_and_a_new_version_of_it_does_not() {
        let mut r = review(vec![file(
            "a",
            vec![hunk("a", 1, &["+x"]), hunk("b", 9, &["+y"])],
        )]);
        r.files[0].hunks[0].seen = true;
        let mut show = Show::default();
        let all = rows(&r, &show);
        assert!(all.contains(&Row::Part(0, 0)) && !all.contains(&Row::Line(0, 0, 0)));
        assert!(all.contains(&Row::Line(0, 1, 0)));
        assert_eq!(left(&r.files), (1, 2));
        show.again.insert("a".into());
        assert!(rows(&r, &show).contains(&Row::Line(0, 0, 0)));
        // All of it seen: the file is one line.
        r.files[0].hunks[1].seen = true;
        assert_eq!(rows(&r, &show), [Row::Top, Row::File(0), Row::End]);
        // The agent changed it: another id, and not seen.
        r.files[0].hunks[1] = hunk("c", 9, &["+z"]);
        assert!(rows(&r, &show).contains(&Row::Line(0, 1, 0)));
    }

    #[test]
    fn lines_stand_beside_what_they_replace() {
        let h = hunk("a", 1, &[" s", "-a", "-b", "+c", " t", "+d", "-e"]);
        let some = |a: usize, b: usize| (Some(a), Some(b));
        let want = [
            some(0, 0),
            some(1, 3),
            (Some(2), None),
            some(4, 4),
            (None, Some(5)),
            (Some(6), None),
        ];
        assert_eq!(pairs(&h), want);
    }

    #[test]
    fn no_comment_is_ever_lost() {
        let mut r = review(vec![
            file("a", vec![hunk("a", 1, &[" x", "-y", "+z", "+w"])]),
            file("b", vec![hunk("b", 1, &["+x"])]),
        ]);
        r.comments = vec![
            comment(1, "a", Some(2), "z"),
            comment(2, "a", Some(2), "z\nw"),
            comment(3, "a", None, "gone"),
            comment(4, "a", Some(70), "folded"),
            comment(5, "elsewhere", Some(1), "x"),
        ];
        let mut old = comment(6, "a", Some(2), "y");
        old.removed = true;
        r.comments.push(old);
        for two in [false, true] {
            let show = Show {
                two,
                ..Default::default()
            };
            let all = rows(&r, &show);
            let at = |id| all.iter().position(|r| *r == Row::Comment(id)).unwrap();
            assert!((1..=6).all(|id| at(id) > 0));
            assert_eq!(at(5), 1, "about a file that isn't here: at the top");
            assert_eq!(at(3), 3, "its line is gone: at the top of its file");
            let below = |id| all[..at(id)].iter().rfind(|r| place(r).is_some());
            if two {
                assert_eq!(below(1), Some(&Row::Pair(0, 0, Some(1), Some(2))));
                assert_eq!(below(2), Some(&Row::Pair(0, 0, None, Some(3))));
            } else {
                assert_eq!(below(6), Some(&Row::Line(0, 0, 1)));
                assert_eq!(below(1), Some(&Row::Line(0, 0, 2)));
                assert_eq!(below(2), Some(&Row::Line(0, 0, 3)));
            }
        }
        // Also under a part that was seen.
        r.files[0].hunks[0].seen = true;
        r.files[0].hunks.push(hunk("n", 90, &["+q"]));
        let all = rows(&r, &Show::default());
        for id in 1..=6 {
            assert!(all.contains(&Row::Comment(id)), "{id}");
        }
        r.comments[0].done = true;
        assert!(!rows(&r, &Show::default()).contains(&Row::Comment(1)));
    }

    #[test]
    fn the_draft_shows_in_a_file_that_is_shut() {
        let mut r = review(vec![file("a", vec![hunk("a", 1, &["+x"])])]);
        r.files[0].generated = true;
        r.comments = vec![comment(4, "a", Some(1), "x")];
        let show = Show {
            draft: Some(Spot::of(&r.comments[0])),
            editing: Some(4),
            ..Default::default()
        };
        let all = rows(&r, &show);
        assert_eq!(all, [Row::Top, Row::File(0), Row::Draft, Row::End]);
    }

    #[test]
    fn flags_are_told_once_and_at_their_line() {
        let flag = |kind, line| Flag {
            kind,
            text: format!("{kind:?}"),
            line,
        };
        let mut f = file("a", vec![hunk("a", 1, &[" x", "-y", "+z"])]);
        f.hunks[0].flags = vec![
            flag(FlagKind::TestWeaker, Some(2)),
            flag(FlagKind::Unfinished, Some(2)),
            flag(FlagKind::Secret, None),
        ];
        f.flags = vec![
            flag(FlagKind::Unfinished, Some(2)),
            flag(FlagKind::Pipeline, None),
        ];
        assert_eq!(all_flags(&f).count(), 4);
        let all = rows(&review(vec![f]), &Show::default());
        let want = [
            Row::Top,
            Row::File(0),
            Row::Flag(0, None, 1),
            Row::Part(0, 0),
            Row::Flag(0, Some(0), 2),
            Row::Line(0, 0, 0),
            Row::Line(0, 0, 1),
            Row::Flag(0, Some(0), 0),
            Row::Line(0, 0, 2),
            Row::Flag(0, Some(0), 1),
        ];
        assert_eq!(all[..want.len()], want);
    }

    #[test]
    fn keys_go_from_part_to_part() {
        let mut r = review(vec![
            file("a", vec![hunk("a", 1, &["+x"]), hunk("b", 9, &["+y"])]),
            file("img.png", vec![]),
            file("c", vec![hunk("c", 1, &["+x"])]),
        ]);
        r.files[1].binary = true;
        r.files[0].hunks[1].seen = true;
        let all = rows(&r, &Show::default());
        let go = |at, down, fresh| step(&all, &r.files, at, down, fresh);
        let first = go(None, true, false).unwrap();
        assert_eq!(all[first], Row::Part(0, 0));
        let second = go(Some(first), true, false).unwrap();
        assert_eq!(all[second], Row::Part(0, 1));
        let third = go(Some(second), true, false).unwrap();
        assert_eq!(all[third], Row::File(1), "a file without lines counts");
        assert_eq!(all[go(Some(first), true, true).unwrap()], Row::Part(2, 0));
        assert_eq!(go(Some(first), false, false), None);
        let file = step_file(&all, Some(second), true).unwrap();
        assert_eq!(all[file], Row::File(1));
        let up = step_file(&all, Some(second), false).unwrap();
        assert_eq!(all[up], Row::File(0));
    }

    #[test]
    fn after_a_part_went_the_next_one_is_current() {
        let part = |id| hunk(id, 1, &["+x"]);
        let old = Review {
            files: vec![
                file("a", vec![part("1"), part("2"), part("3")]),
                file("b", vec![part("4")]),
            ],
            ..Default::default()
        };
        let mut new = old.clone();
        new.files[0].hunks.remove(1);
        let (a, b) = (rows(&old, &Show::default()), rows(&new, &Show::default()));
        let at = find(&a, 0, Some(1)).unwrap();
        let to = next_left((&a, &old), (&b, &new), at);
        assert_eq!(to, find(&b, 0, Some(1)));
        new.files[0].hunks[1].seen = true;
        let b = rows(&new, &Show::default());
        let to = next_left((&a, &old), (&b, &new), at);
        assert_eq!(to, find(&b, 1, Some(0)));
    }

    #[test]
    fn a_comment_knows_its_lines() {
        let s = Spot {
            path: "a".into(),
            line: Some(5),
            removed: false,
            quote: "x\n\ny".into(),
        };
        let on = |n| s.covers(Some(n));
        assert_eq!([4, 5, 7, 8].map(on), [false, true, true, false]);
        assert!(!s.covers(None));
    }

    #[test]
    fn only_the_rows_between_change() {
        let r = |all: &[usize]| all.iter().map(|n| Row::File(*n)).collect::<Vec<_>>();
        assert_eq!(between(&r(&[1, 2, 3]), &r(&[1, 2, 3])), (3, 0, 0));
        assert_eq!(between(&r(&[1, 2, 3]), &r(&[1, 9, 9, 3])), (1, 1, 2));
        assert_eq!(between(&r(&[1, 1]), &r(&[1, 1, 1])), (2, 0, 1));
        assert_eq!(between(&r(&[1, 1, 1]), &r(&[1])), (1, 2, 0));
    }

    #[test]
    fn a_new_version_keeps_the_place() {
        let old = review(vec![file("a", vec![hunk("a", 50, &["+x", "+y"])])]);
        let mut new = old.clone();
        new.files.insert(0, file("0", vec![hunk("z", 1, &["+1"])]));
        new.files[1].hunks.insert(0, hunk("q", 2, &["+1"]));
        let (a, b) = (rows(&old, &Show::default()), rows(&new, &Show::default()));
        let at = a.iter().position(|r| *r == Row::Line(0, 0, 1)).unwrap();
        let to = same_place((&a, &old), (&b, &new), at).unwrap();
        assert_eq!(b[to], Row::Line(1, 1, 1));
        // That part is gone: the file is still there.
        new.files[1].hunks.pop();
        let b = rows(&new, &Show::default());
        let to = same_place((&a, &old), (&b, &new), at).unwrap();
        assert_eq!(b[to], Row::File(1));
        assert_eq!(file_at(&b, to + 1), Some(1));
        // Side by side, and back.
        let side = Show {
            two: true,
            ..Show::default()
        };
        let (a, b) = (rows(&old, &Show::default()), rows(&old, &side));
        let line = a.iter().rposition(|r| matches!(r, Row::Line(..))).unwrap();
        let there = same_place((&a, &old), (&b, &old), line).unwrap();
        assert!(matches!(b[there], Row::Pair(..)));
        assert_eq!(same_place((&b, &old), (&a, &old), there), Some(line));
        // The file is gone too: the one after it.
        let mut two = old.clone();
        two.files.push(file("b", vec![hunk("b", 1, &["+x"])]));
        two.files.push(file("c", vec![hunk("c", 1, &["+x"])]));
        let a = rows(&two, &Show::default());
        let mut less = two.clone();
        less.files.drain(..2);
        let b = rows(&less, &Show::default());
        assert_eq!(same_place((&a, &two), (&b, &less), at), Some(1));
    }

    #[test]
    fn only_the_file_that_was_reviewed_fills_the_gaps() {
        let f = file("a", vec![hunk("a", 2, &[" b", "-x", "+c"])]);
        let text = |all: &[&'static str]| -> Vec<SharedString> {
            all.iter().map(|t| SharedString::from(*t)).collect()
        };
        assert!(fits(&f, &text(&["a", "b", "c", "d"])));
        assert!(!fits(&f, &text(&["new", "a", "b", "c"])));
        assert!(!fits(&f, &text(&["a"])));
    }
}
