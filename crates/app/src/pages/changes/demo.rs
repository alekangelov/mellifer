//! Sample changes for `--demo`, and a stand-in for the service: what is
//! seen, commented or taken back there changes only what this window shows.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use gpui::SharedString;
use mellifer_protocol::Id;
use mellifer_protocol::review::{
    Claim, CommentParams, CommitParams, Committed, DiffLine, FileState, Flag, FlagKind, Found,
    Hunk, LineKind, ProofLook, Review, ReviewComment, ReviewFile, ReviewParams, SeenParams, Since,
    UndoParams, Undone, Why, method,
};
use mellifer_protocol::ship::{
    Check, CheckState, GoParams, Merging, PrRemark, PullRequest, ShipLook, ShipPlan, Shipped,
    Target, Way, method as out,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::wire;
use crate::view::MainView;

/// Unchanged lines shown around a change, as git does.
const AROUND: usize = 3;

pub struct Service {
    files: Vec<ReviewFile>,
    /// The whole text of those that can be opened further.
    texts: HashMap<String, Vec<SharedString>>,
    seen: HashSet<String>,
    comments: Vec<ReviewComment>,
    claims: Vec<Claim>,
    before: Vec<(Id, Vec<ReviewFile>)>,
    last: Id,
    /// The comments went out: nothing has changed since.
    sent: bool,
}

impl Default for Service {
    fn default() -> Service {
        let (files, texts) = sample();
        Service {
            files,
            texts,
            seen: HashSet::new(),
            comments: vec![ReviewComment {
                id: 1,
                path: "src/session.rs".into(),
                line: Some(10),
                quote: "    let ttl = Duration::from_secs(60 * 60 * 24);".into(),
                text: "A day is long for a session without a refresh. Was that asked for?".into(),
                by_agent: true,
                ..Default::default()
            }],
            claims: claims(),
            before: Vec::new(),
            last: 1,
            sent: false,
        }
    }
}

/// The same for `ship.rs`: a pull request that opens, with one failed check.
pub fn ship(v: &mut MainView, what: &str, p: Value) -> Result<Value, String> {
    let s = &mut v.pages.changes;
    let ship = s.ships.entry(0).or_default();
    match what {
        out::PLAN => wire(plan()),
        out::GO => {
            let p: GoParams = read(p)?;
            let title = p.pr.map(|p| p.title).unwrap_or_default();
            let pr = pull_request(title);
            ship.show(Some(pr.clone()));
            s.demo.files.clear();
            wire(Shipped::Done {
                commit: Some("4e1c9a7d02".into()),
                left: Vec::new(),
                branch: p.branch.unwrap_or_default(),
                pr: Some(Box::new(pr)),
                page: None,
                auto_off: false,
            })
        }
        out::FIX | out::REMARKS | out::MERGE | out::DONT_MERGE => {
            let mut pr = ship.shown().cloned().ok_or("There is no pull request")?;
            match what {
                out::REMARKS => pr.remarks.iter_mut().for_each(|r| r.sent = true),
                out::MERGE => pr.auto = Some(Way::Squash),
                out::DONT_MERGE => pr.auto = None,
                _ => {
                    for c in &mut pr.checks {
                        if c.state == CheckState::Failed {
                            c.state = CheckState::Running;
                        }
                    }
                }
            }
            ship.show(Some(pr));
            match what {
                out::MERGE => wire(Merging::Done),
                _ => wire(ShipLook::default()),
            }
        }
        _ => wire(true),
    }
}

fn plan() -> ShipPlan {
    ShipPlan {
        print: "1".into(),
        branch: Some("main".into()),
        new_branch: Some("mellifer/fix-the-token-check".into()),
        why_new: "main is the branch everybody shares.".into(),
        default_branch: Some("main".into()),
        remote: "origin".into(),
        remotes: vec!["origin".into()],
        place: "github.com/acme/shop".into(),
        targets: vec![Target {
            repo: "acme/shop".into(),
            base: "main".into(),
            ..Target::default()
        }],
        title: "Fix the token check".into(),
        body: "Expired tokens are refused now, and a session lasts a day.\n\nThe new test fails \
               without the change."
            .into(),
        ..ShipPlan::default()
    }
}

fn pull_request(title: String) -> PullRequest {
    let check = |name: &str, state| Check {
        name: name.into(),
        state,
        ..Check::default()
    };
    PullRequest {
        number: 128,
        url: "https://github.com/acme/shop/pull/128".into(),
        title,
        base: "main".into(),
        head: "4e1c9a7".into(),
        checks: vec![
            check("CI / test (windows)", CheckState::Failed),
            check("CI / test (linux)", CheckState::Passed),
            check("CI / clippy", CheckState::Passed),
        ],
        remarks: vec![PrRemark {
            id: "1".into(),
            by: "mira".into(),
            path: Some("src/session.rs".into()),
            line: Some(10),
            text: "Could this be a constant?".into(),
            ..PrRemark::default()
        }],
        ways: vec![Way::Squash, Way::Merge],
        can_auto: true,
        merge_note: "Checks that have to pass have failed.".into(),
        ..PullRequest::default()
    }
}

fn read<T: DeserializeOwned>(v: Value) -> Result<T, String> {
    serde_json::from_value(v).map_err(|e| e.to_string())
}

impl Service {
    pub fn look(&self, p: &ReviewParams) -> Review {
        let mut files = self.files.clone();
        if p.since == Since::Answer {
            files.retain(|f| f.path == "src/auth.rs" && !self.sent);
        }
        for h in files.iter_mut().flat_map(|f| &mut f.hunks) {
            h.seen = self.seen.contains(&h.id);
        }
        Review {
            version: format!("{}.{:?}", self.last, p.since),
            files,
            comments: self.comments.clone(),
            claims: self.claims.clone(),
            ..Default::default()
        }
    }

    pub fn answer(&mut self, what: &str, v: Value) -> Result<Value, String> {
        self.last += 1;
        match what {
            method::SEEN => {
                let p: SeenParams = read(v)?;
                for h in p.hunks {
                    match p.seen {
                        true => self.seen.insert(h),
                        false => self.seen.remove(&h),
                    };
                }
                wire(true)
            }
            method::COMMENT => {
                let p: CommentParams = read(v)?;
                let mut c = p.comment;
                self.comments.retain(|x| x.id != c.id);
                if c.id == 0 {
                    c.id = self.last;
                }
                if !p.remove {
                    self.comments.push(c.clone());
                }
                wire(c)
            }
            method::SEND => {
                self.comments.iter_mut().for_each(|c| c.sent = true);
                self.sent = true;
                wire(true)
            }
            method::UNDO => {
                let p: UndoParams = read(v)?;
                self.before.push((self.last, self.files.clone()));
                self.files.retain(|f| !p.files.contains(&f.path));
                for f in &mut self.files {
                    f.hunks.retain(|h| !p.hunks.contains(&h.id));
                    count(f);
                }
                self.files.retain(|f| f.binary || !f.hunks.is_empty());
                wire(Undone::Done { id: self.last })
            }
            method::REDO => {
                let id = v["id"].as_i64().unwrap_or_default();
                if let Some(i) = self.before.iter().position(|b| b.0 == id) {
                    self.files = self.before.remove(i).1;
                }
                wire(Undone::Done { id })
            }
            method::PROVE => wire(ProofLook {
                id: 1,
                with_change: Some(true),
                without_change: Some(true),
                output: "running 2 tests\ntest expired_token_is_refused ... ok\n\
                         test token_round_trip ... ignored\n\n\
                         test result: ok. 1 passed; 0 failed; 1 ignored"
                    .into(),
                ..Default::default()
            }),
            method::SECOND_LOOK => {
                self.comments.push(ReviewComment {
                    id: self.last,
                    path: "src/auth.rs".into(),
                    line: Some(17),
                    quote: "    if token.expires_at <= now {".into(),
                    text: "Right at the second it expires, this refuses it. \
                           The refresh in session.rs still accepts it then."
                        .into(),
                    by_agent: true,
                    ..Default::default()
                });
                wire(ProofLook {
                    id: 2,
                    verdict: "It left 1 comment.".into(),
                    ..Default::default()
                })
            }
            method::COMMIT => {
                let p: CommitParams = read(v)?;
                let all = p.hunks.is_empty() && p.files.is_empty();
                for f in &mut self.files {
                    f.hunks.retain(|h| !p.hunks.contains(&h.id));
                    count(f);
                }
                let gone = |f: &ReviewFile| {
                    all || p.files.contains(&f.path) || (f.hunks.is_empty() && !f.binary)
                };
                self.files.retain(|f| !gone(f));
                wire(Committed::Done {
                    commit: "4e1c9a7d02".into(),
                    left: Vec::new(),
                    more: Vec::new(),
                    note: String::new(),
                })
            }
            _ => Err("Not in the demo".into()),
        }
    }

    pub fn file(&self, path: &str) -> Option<Vec<SharedString>> {
        self.texts.get(path).cloned()
    }

    /// Show a `git diff` instead, to measure and to look at real code.
    #[cfg(feature = "bench")]
    pub fn load(diff: &str) -> Service {
        let (files, texts) = parse(diff);
        Service {
            files,
            texts,
            comments: Vec::new(),
            claims: Vec::new(),
            ..Default::default()
        }
    }
}

fn count(f: &mut ReviewFile) {
    let n = |k| {
        let all = f.hunks.iter().flat_map(|h| &h.lines);
        all.filter(|l| l.kind == k).count() as u32
    };
    (f.added, f.removed) = (n(LineKind::Added), n(LineKind::Removed));
}

fn claims() -> Vec<Claim> {
    let claim = |said: &str, found, text: &str| Claim {
        said: said.into(),
        found,
        text: text.into(),
        event: Some(1),
    };
    vec![
        claim(
            "All tests pass.",
            Found::Outdated,
            "It ran `cargo test`, which passed, but changed src/session.rs afterwards.",
        ),
        claim(
            "I checked it with clippy.",
            Found::NotShown,
            "No command in this chat ran clippy.",
        ),
    ]
}

type Files = (Vec<ReviewFile>, HashMap<String, Vec<SharedString>>);

/// A diff as `git diff` prints it. Long unchanged stretches are folded.
fn parse(diff: &str) -> Files {
    let (mut files, mut texts) = (Vec::<ReviewFile>::new(), HashMap::new());
    for part in format!("\n{diff}").split("\ndiff --git ").skip(1) {
        let head = part.split("\n@@").next().unwrap_or_default();
        let after = |p: &str| {
            let l = head.lines().find_map(|l| l.strip_prefix(p));
            l.map(str::to_string)
        };
        let first = head.lines().next().unwrap_or_default();
        let named = first.split(" b/").last().unwrap_or(first);
        let mut f = ReviewFile {
            path: after("+++ b/").unwrap_or(named.to_string()),
            was: after("rename from "),
            binary: head.contains("Binary files"),
            ..Default::default()
        };
        f.generated = f.path.ends_with(".lock");
        f.state = match () {
            _ if head.contains("\nnew file") => FileState::New,
            _ if head.contains("\ndeleted file") => FileState::Deleted,
            _ if f.was.is_some() => FileState::Moved,
            _ => FileState::Changed,
        };
        for block in part.split("\n@@ ").skip(1) {
            let (at, lines) = block.split_once('\n').unwrap_or((block, ""));
            let start = |mark: char| {
                let n = at.split(' ').find_map(|w| w.strip_prefix(mark));
                let n = n.and_then(|w| w.split(',').next()?.parse::<u32>().ok());
                n.unwrap_or(1)
            };
            let within = at.split_once(" @@ ").map_or("", |w| w.1);
            let all = numbered(lines, start('-'), start('+'));
            if start('+') == 1 {
                let text = all.iter().filter(|l| l.new.is_some());
                let text = text.map(|l| l.text.clone().into()).collect();
                texts.insert(f.path.clone(), text);
            }
            f.hunks.extend(cut(&f.path, within, all));
        }
        count(&mut f);
        files.push(f);
    }
    (files, texts)
}

fn numbered(lines: &str, mut old: u32, mut new: u32) -> Vec<DiffLine> {
    fn next(n: &mut u32) -> Option<u32> {
        *n += 1;
        Some(*n - 1)
    }
    let mut out: Vec<DiffLine> = Vec::new();
    for l in lines.lines() {
        let (kind, a, b) = match l.chars().next() {
            Some('-') => (LineKind::Removed, next(&mut old), None),
            Some('+') => (LineKind::Added, None, next(&mut new)),
            Some('\\') => continue,
            _ => (LineKind::Same, next(&mut old), next(&mut new)),
        };
        out.push(DiffLine {
            kind,
            old: a,
            new: b,
            text: l.get(1..).unwrap_or_default().to_string(),
            ..Default::default()
        });
    }
    out
}

fn cut(path: &str, within: &str, all: Vec<DiffLine>) -> Vec<Hunk> {
    let near = |i: usize| {
        let (a, b) = (i.saturating_sub(AROUND), (i + AROUND + 1).min(all.len()));
        all[a..b].iter().any(|l| l.kind != LineKind::Same)
    };
    let keep: Vec<bool> = (0..all.len()).map(near).collect();
    let mut out: Vec<Hunk> = Vec::new();
    for (i, l) in all.into_iter().enumerate() {
        if !keep[i] {
            continue;
        }
        if i == 0 || !keep[i - 1] {
            out.push(Hunk {
                old_start: l.old.or(l.new).unwrap_or(1),
                new_start: l.new.or(l.old).unwrap_or(1),
                within: within.into(),
                ..Default::default()
            });
        }
        if let Some(h) = out.last_mut() {
            h.lines.push(l);
        }
    }
    for h in &mut out {
        words(&mut h.lines);
        let mut hash = std::hash::DefaultHasher::new();
        (path, h.old_start).hash(&mut hash);
        let own = h.lines.iter().filter(|l| l.kind != LineKind::Same);
        own.for_each(|l| (l.kind == LineKind::Added, &l.text).hash(&mut hash));
        h.id = format!("{:x}", hash.finish());
    }
    out
}

/// Mark what differs between a line and the one that replaces it.
fn words(lines: &mut [DiffLine]) {
    let mut i = 0;
    while i < lines.len() {
        let run = |from: usize, k| {
            let same = lines[from..].iter().take_while(|l| l.kind == k);
            from + same.count()
        };
        let mid = run(i, LineKind::Removed);
        let end = run(mid, LineKind::Added);
        let n = if mid - i == end - mid { mid - i } else { 0 };
        for n in 0..n {
            let (a, b) = (lines[i + n].text.clone(), lines[mid + n].text.clone());
            let from = same_until(a.chars(), b.chars());
            let to = same_until(a[from..].chars().rev(), b[from..].chars().rev());
            // Another line altogether: marking all of it says nothing.
            if from + to < a.trim_start().len() / 4 {
                continue;
            }
            for (l, t) in [(i + n, &a), (mid + n, &b)] {
                if t.len() - to > from {
                    lines[l].changed = vec![(from as u32, (t.len() - to) as u32)];
                }
            }
        }
        i = end.max(i + 1);
    }
}

/// How many bytes both start with, in whole words.
fn same_until(a: impl Iterator<Item = char>, b: impl Iterator<Item = char>) -> usize {
    let same = a.zip(b).take_while(|(a, b)| a == b);
    let mut same: Vec<char> = same.map(|(a, _)| a).collect();
    while same
        .last()
        .is_some_and(|c| c.is_alphanumeric() || *c == '_')
    {
        same.pop();
    }
    same.iter().map(|c| c.len_utf8()).sum()
}

/// Which file, words of the line, and what stands out there.
type Mark = (&'static str, &'static str, FlagKind, &'static str);

const MARKS: [Mark; 5] = [
    (
        "tests/auth.rs",
        "AuthError::Expired)",
        FlagKind::TestWeaker,
        "This test checks less than before: 1 check was removed.",
    ),
    (
        "tests/auth.rs",
        "#[ignore]",
        FlagKind::TestSkipped,
        "This test is skipped now.",
    ),
    (
        "src/session.rs",
        "let _ = store",
        FlagKind::ErrorHidden,
        "If this fails, nobody hears of it.",
    ),
    (
        "Cargo.toml",
        "jsonwebtoken",
        FlagKind::Dependency,
        "A new dependency: jsonwebtoken.",
    ),
    (
        ".github/workflows/ci.yml",
        "continue-on-error",
        FlagKind::Pipeline,
        "The checks can fail now without stopping anything.",
    ),
];

fn sample() -> Files {
    let (mut files, texts) = parse(include_str!("sample.diff"));
    for (path, near, kind, text) in MARKS {
        let file = files.iter_mut().filter(|f| f.path == path);
        for h in file.flat_map(|f| &mut f.hunks) {
            let own = |l: &&DiffLine| l.kind != LineKind::Same && l.text.contains(near);
            let Some(l) = h.lines.iter().find(own) else {
                continue;
            };
            h.flags.push(Flag {
                kind,
                text: text.into(),
                line: l.new.or(l.old),
            });
        }
    }
    let why = Why {
        event: 1,
        said: "The check compared the wrong way round, so I turned it around and gave the \
               time as an argument to test it."
            .into(),
        asked: "Tokens that expired are still accepted. Fix it, and add a test.".into(),
        ..Default::default()
    };
    // The same lines went away in one file and came in another.
    let texts_of = |k: LineKind| -> HashSet<String> {
        let lines = files.iter().flat_map(|f| &f.hunks).flat_map(|h| &h.lines);
        let own = lines.filter(|l| l.kind == k && l.text.trim().len() > 6);
        own.map(|l| l.text.clone()).collect()
    };
    let (gone, came) = (texts_of(LineKind::Removed), texts_of(LineKind::Added));
    for h in files.iter_mut().flat_map(|f| &mut f.hunks) {
        h.why = Some(why.clone());
        for l in h.lines.iter_mut().filter(|l| l.kind != LineKind::Same) {
            l.moved = gone.contains(&l.text) && came.contains(&l.text);
        }
    }
    (files, texts)
}

#[cfg(test)]
mod tests {
    use mellifer_protocol::review::ReviewOf;

    use super::super::rows::{Show, all_flags, fits, left, rows};
    use super::*;

    fn all() -> ReviewParams {
        ReviewParams {
            of: ReviewOf::Session(0),
            since: Since::Base,
            ignore_space: false,
            seen: None,
            wait: 0,
        }
    }

    #[test]
    fn the_sample_shows_what_there_is_to_see() {
        let s = Service::default();
        let r = s.look(&all());
        let kinds = r.files.iter().flat_map(all_flags).map(|f| f.2.kind);
        assert_eq!(kinds.collect::<HashSet<_>>().len(), MARKS.len());
        assert!(r.files.iter().any(|f| f.binary) && r.files.iter().any(|f| f.generated));
        assert!(r.files.iter().any(|f| f.state == FileState::Moved));
        let hunks = r.files.iter().flat_map(|f| &f.hunks);
        let lines: Vec<_> = hunks.flat_map(|h| &h.lines).collect();
        assert!(lines.iter().any(|l| l.moved));
        assert!(lines.iter().any(|l| !l.changed.is_empty()));
        for l in lines {
            for (a, b) in &l.changed {
                assert!(l.text.get(*a as usize..*b as usize).is_some());
            }
        }
        // What is folded can be opened.
        let f = r.files.iter().find(|f| f.path == "src/auth.rs").unwrap();
        assert!(fits(f, &s.file("src/auth.rs").unwrap()));
        assert!(rows(&r, &Show::default()).len() > 50);
        // A comment is about the line it quotes.
        let c = &r.comments[0];
        let text = s.file(&c.path).unwrap();
        assert_eq!(text[c.line.unwrap() as usize - 1].as_ref(), c.quote);
    }

    #[test]
    fn taking_back_and_putting_back() {
        let mut s = Service::default();
        let r = s.look(&all());
        let undo = UndoParams {
            review: ReviewOf::Session(0),
            since: Since::Base,
            ignore_space: false,
            version: r.version.clone(),
            hunks: vec![r.files[0].hunks[0].id.clone()],
            files: vec![],
        };
        let done = s.answer(method::UNDO, wire(undo).unwrap()).unwrap();
        let now = s.look(&all());
        assert_eq!(left(&now.files).1 + 1, left(&r.files).1);
        assert_ne!(now.version, r.version);
        let Undone::Done { id } = read(done).unwrap() else {
            panic!("not done")
        };
        s.answer(method::REDO, serde_json::json!({"id": id}))
            .unwrap();
        assert_eq!(left(&s.look(&all()).files), left(&r.files));
    }
}
