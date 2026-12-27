//! What changed within a line.

use std::ops::Range;

use super::{File, Kind, Line};

/// Pairs of lines tried to find out which became which.
const MAX_PAIRS: usize = 2_500;
/// Pairs of words tried to find out what two lines have in common.
const MAX_TOKENS: usize = 40_000;

pub(super) fn mark(files: &mut [File]) {
    for h in files
        .iter_mut()
        .filter(|f| !f.generated)
        .flat_map(|f| &mut f.hunks)
    {
        let mut i = 0;
        while i < h.lines.len() {
            let end = |from: usize, kind| {
                let rest = h.lines[from..].iter();
                from + rest.take_while(|l| l.kind == kind).count()
            };
            let mid = end(i, Kind::Removed);
            let stop = end(mid, Kind::Added);
            let (old, new) = h.lines[i..stop].split_at_mut(mid - i);
            for (a, b) in pairs(old, new) {
                let (a, b) = (&mut old[a], &mut new[b]);
                (a.changed, b.changed) = differ(&a.text, &b.text);
            }
            i = stop.max(i + 1);
        }
    }
}

/// How much two lines have in common at both ends, 0 to 1.
fn alike(a: &str, b: &str) -> f32 {
    let (a, b) = (a.trim().as_bytes(), b.trim().as_bytes());
    let (least, most) = (a.len().min(b.len()), a.len().max(b.len()));
    if least == 0 {
        return 0.0;
    }
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a.iter().rev().zip(b.iter().rev()).take(least - head);
    let tail = tail.take_while(|(x, y)| x == y).count();
    (head + tail) as f32 / most as f32
}

/// Which removed line became which added one.
fn pairs(old: &[Line], new: &[Line]) -> Vec<(usize, usize)> {
    let (n, m) = (old.len(), new.len());
    if n == m || n * m > MAX_PAIRS {
        return (0..n.min(m)).map(|i| (i, i)).collect();
    }
    let at = |i: usize, j: usize| i * (m + 1) + j;
    let mut score = vec![0f32; (n + 1) * (m + 1)];
    // The best sum of likeness from here on, in order.
    let mut best = score.clone();
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let s = alike(&old[i].text, &new[j].text);
            score[at(i, j)] = if s < 0.3 { 0.0 } else { s };
            best[at(i, j)] = (best[at(i + 1, j + 1)] + score[at(i, j)])
                .max(best[at(i + 1, j)])
                .max(best[at(i, j + 1)]);
        }
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < n && j < m {
        let (here, s) = (best[at(i, j)], score[at(i, j)]);
        if s > 0.0 && here == best[at(i + 1, j + 1)] + s {
            out.push((i, j));
            (i, j) = (i + 1, j + 1);
        } else if here == best[at(i + 1, j)] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// Words, runs of spaces, and single other characters.
fn tokens(s: &str) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut last = 2;
    for (i, c) in s.char_indices() {
        let class = match c {
            c if c.is_alphanumeric() || c == '_' => 0,
            c if c.is_whitespace() => 1,
            _ => 2,
        };
        let end = i + c.len_utf8();
        match out.last_mut() {
            Some(t) if class == last && class != 2 => t.end = end,
            _ => out.push(i..end),
        }
        last = class;
    }
    out
}

type Ranges = Vec<(u32, u32)>;

/// The parts of `a` and `b` that aren't in the other. Nothing when the lines
/// have little in common: then all of it is new.
fn differ(a: &str, b: &str) -> (Ranges, Ranges) {
    if a == b {
        return Default::default();
    }
    let (ta, tb) = (tokens(a), tokens(b));
    let same = |i: usize, j: usize| a[ta[i].clone()] == b[tb[j].clone()];
    let least = ta.len().min(tb.len());
    let head = (0..least).take_while(|i| same(*i, *i)).count();
    let tail = (1..=least - head)
        .take_while(|k| same(ta.len() - k, tb.len() - k))
        .count();
    let (n, m) = (ta.len() - head - tail, tb.len() - head - tail);
    let (mut keep_a, mut keep_b) = (vec![true; ta.len()], vec![true; tb.len()]);
    keep_a[head..head + n].fill(false);
    keep_b[head..head + m].fill(false);
    if n * m > 0 && n * m <= MAX_TOKENS {
        let at = |i: usize, j: usize| i * (m + 1) + j;
        // The most letters in common from here on.
        let mut best = vec![0u32; (n + 1) * (m + 1)];
        for i in (0..n).rev() {
            let weight = 1 + a[ta[head + i].clone()].trim().len() as u32;
            for j in (0..m).rev() {
                best[at(i, j)] = if same(head + i, head + j) {
                    best[at(i + 1, j + 1)] + weight
                } else {
                    best[at(i + 1, j)].max(best[at(i, j + 1)])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            if same(head + i, head + j) {
                (keep_a[head + i], keep_b[head + j]) = (true, true);
                (i, j) = (i + 1, j + 1);
            } else if best[at(i + 1, j)] >= best[at(i, j + 1)] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    let ink = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).count();
    let kept = ta.iter().zip(&keep_a).filter(|(_, k)| **k);
    let kept: usize = kept.map(|(t, _)| ink(&a[t.clone()])).sum();
    // Under two fifths in common: it is another line.
    if kept * 5 < ink(a).max(ink(b)) * 2 {
        return Default::default();
    }
    (ranges(a, &ta, &keep_a), ranges(b, &tb, &keep_b))
}

fn ranges(s: &str, t: &[Range<usize>], keep: &[bool]) -> Ranges {
    let mut out: Ranges = Vec::new();
    for (r, _) in t.iter().zip(keep).filter(|(_, k)| !**k) {
        let (from, to) = (r.start as u32, r.end as u32);
        match out.last_mut() {
            // Only spaces between them: one change.
            Some(l) if s[l.1 as usize..r.start].trim().is_empty() => l.1 = to,
            _ => out.push((from, to)),
        }
    }
    out
}
