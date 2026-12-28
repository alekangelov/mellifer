//! Reading what an agent changed: git's diff as files and hunks, with the
//! words that changed, lines that only moved, what stands out, and what the
//! agent said against what it ran. Only looks at text it is given.

mod diff;
mod flags;
mod lex;
mod moved;
mod place;
mod private;
mod redact;
mod told;
mod words;

pub use diff::parse;
pub use flags::holds_secret;
pub use place::line_before;
pub use private::holds_secrets;
pub use redact::{HIDDEN, redact, secret_lines, secret_without_file};
pub use told::{Chat, Claim, Found, Why, Wrote};

use std::collections::HashMap;

/// Lines of one file that are shown.
pub const MAX_FILE_LINES: usize = 10_000;
/// Lines of a whole review that are shown.
pub const MAX_LINES: usize = 150_000;
/// Bytes of one line that are shown.
pub const MAX_LINE: usize = 2_000;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct File {
    pub path: String,
    /// Its name before, if it was moved.
    pub was: Option<String>,
    pub state: State,
    pub added: u32,
    pub removed: u32,
    pub binary: bool,
    pub generated: bool,
    /// Why there are no lines, or what else is to know about it.
    pub note: Option<String>,
    /// What is about the whole file. The rest is with its hunk.
    pub flags: Vec<Flag>,
    pub hunks: Vec<Hunk>,
    /// Hunks that aren't in `hunks` because there are too many.
    pub left_out: u32,
    /// `Deleted`, but still on disk: only git doesn't track it any more.
    pub untracked: bool,
    /// Git was told to ignore changes in it.
    pub hidden: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Changed,
    New,
    Deleted,
    Moved,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Hunk {
    /// `<hash>@<line>`: from everything in the hunk, and where it is on the old
    /// side. The same change can come twice, and only that tells them apart.
    pub id: String,
    pub old_start: u32,
    pub new_start: u32,
    pub within: String,
    pub lines: Vec<Line>,
    pub flags: Vec<Flag>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Line {
    pub kind: Kind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    /// Without its line end.
    pub text: String,
    pub changed: Vec<(u32, u32)>,
    pub moved: bool,
    /// It ends with CR LF.
    pub cr: bool,
    /// The file ends here without a line end.
    pub no_end: bool,
    /// Bytes at its end that aren't in `text`.
    pub cut: u32,
    /// All of one that is cut, until it was looked through.
    pub(crate) whole: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Same,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flag {
    pub kind: FlagKind,
    pub text: String,
    pub line: Option<u32>,
}

/// The worst first: the files are read in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FlagKind {
    Secret,
    TestRemoved,
    TestSkipped,
    TestWeaker,
    CheckOff,
    ErrorHidden,
    Pipeline,
    Database,
    Dependency,
    Unfinished,
}

/// Everything there is to know of `raw`, which is what `git diff-tree -r -M
/// --raw -p` printed. `whole`: it is all there, and wasn't cut for its size.
pub fn read(raw: &[u8], whole: bool) -> Vec<File> {
    read_with(raw, whole, &HashMap::new())
}

/// Like [`read`]. `there`: files that are gone in the diff and still on disk,
/// and whether they are other than they were.
pub fn read_with(raw: &[u8], whole: bool, there: &HashMap<String, bool>) -> Vec<File> {
    let mut files = parse(raw, whole);
    for f in &mut files {
        let was = f.was.as_ref().unwrap_or(&f.path);
        let Some(changed) = there.get(was) else {
            continue;
        };
        if f.state == State::Moved {
            f.note = Some("The file with the old name is still on disk, untracked.".into());
        }
        if f.state != State::Deleted {
            continue;
        }
        // Its lines are not gone, so none are shown as removed.
        *f = File {
            path: std::mem::take(&mut f.path),
            state: State::Deleted,
            binary: f.binary,
            generated: f.generated,
            untracked: true,
            note: Some(format!(
                "No longer tracked by git. The file is still on disk{}, and what was committed of \
                 it stays in git's history.",
                if *changed {
                    ", with changes that aren't shown here"
                } else {
                    ""
                },
            )),
            ..File::default()
        };
    }
    moved::mark(&mut files);
    words::mark(&mut files);
    flags::mark(&mut files);
    let lines = files.iter_mut().flat_map(|f| &mut f.hunks);
    lines
        .flat_map(|h| &mut h.lines)
        .for_each(|l| l.whole = None);
    files.sort_by_cached_key(|f| (place(f), f.path.clone()));
    limit(&mut files);
    files
}

/// Where a file comes: what stands out, code, tests, the rest, and what a
/// program made.
fn place(f: &File) -> (u8, Option<FlagKind>) {
    let all = f.flags.iter().chain(f.hunks.iter().flat_map(|h| &h.flags));
    if let Some(worst) = all.map(|f| f.kind).min() {
        return (0, Some(worst));
    }
    let class = if f.generated {
        5
    } else if f.binary || f.hunks.is_empty() {
        4
    } else if lex::is_test(&f.path) {
        2
    } else if lex::Lang::of(&f.path) == lex::Lang::Other {
        3
    } else {
        1
    };
    (class, None)
}

/// Leave out what is too much to show, whole hunks at a time, and say so.
fn limit(files: &mut [File]) {
    let mut left = MAX_LINES;
    for f in files {
        let mut here = left.min(MAX_FILE_LINES);
        let before = f.hunks.len();
        let mut flags = Vec::new();
        f.hunks.retain_mut(|h| {
            let fits = h.lines.len() <= here;
            if fits {
                here -= h.lines.len();
                left -= h.lines.len();
            } else {
                flags.append(&mut h.flags);
            }
            fits
        });
        let out = before - f.hunks.len();
        if out > 0 {
            f.left_out += out as u32;
            // What was found there is still told.
            f.flags.append(&mut flags);
            f.note = Some("There are too many changed lines here to show all of them.".into());
        }
    }
}

#[cfg(test)]
mod tests;
