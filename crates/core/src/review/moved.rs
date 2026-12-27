//! Lines that went away in one place and came in another.

use std::collections::HashMap;

use super::{File, Kind};

/// Letters and digits a moved piece must have. Less is chance: `return;`.
const ENOUGH: usize = 20;
/// Places looked at for one line.
const PLACES: usize = 32;

struct At<'a> {
    file: usize,
    hunk: usize,
    line: usize,
    /// Lines of one change, removed and added, have the same one.
    change: usize,
    text: &'a str,
    weight: usize,
}

fn lines(files: &[File], kind: Kind) -> Vec<At<'_>> {
    let mut out = Vec::new();
    let mut change = 0;
    for (file, f) in files.iter().enumerate().filter(|(_, f)| !f.generated) {
        for (hunk, h) in f.hunks.iter().enumerate() {
            change += 1;
            for (line, l) in h.lines.iter().enumerate() {
                if l.kind == Kind::Same {
                    change += 1;
                } else if l.kind == kind {
                    out.push(At {
                        file,
                        hunk,
                        line,
                        change,
                        text: l.text.trim(),
                        weight: l.text.chars().filter(|c| c.is_alphanumeric()).count(),
                    });
                }
            }
        }
    }
    out
}

pub(super) fn mark(files: &mut [File]) {
    let (gone, came) = (lines(files, Kind::Removed), lines(files, Kind::Added));
    let mut places: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, a) in gone.iter().enumerate().filter(|(_, a)| a.weight > 0) {
        places.entry(a.text).or_default().push(i);
    }
    let mut used = vec![false; gone.len()];
    let mut hits: Vec<(usize, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < came.len() {
        let from = places.get(came[i].text).map_or(&[][..], Vec::as_slice);
        let mut best = (0, 0);
        for &g in from.iter().filter(|g| !used[**g]).take(PLACES) {
            // Within one change it is written anew, not moved.
            if gone[g].change == came[i].change {
                continue;
            }
            let (mut n, mut weight) = (0, 0);
            while let (Some(a), Some(b)) = (came.get(i + n), gone.get(g + n)) {
                let on = a.change == came[i].change && b.change == gone[g].change;
                if !on || a.text != b.text || used[g + n] {
                    break;
                }
                weight += a.weight;
                n += 1;
            }
            if weight >= ENOUGH && n > best.0 {
                best = (n, g);
            }
        }
        let (n, g) = best;
        for k in 0..n {
            used[g + k] = true;
            for a in [&gone[g + k], &came[i + k]] {
                hits.push((a.file, a.hunk, a.line));
            }
        }
        i += n.max(1);
    }
    for (f, h, l) in hits {
        files[f].hunks[h].lines[l].moved = true;
    }
}
