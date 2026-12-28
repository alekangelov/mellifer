//! `mellifer-box review …`: snapshots, undo, commits and the check of the
//! tests, for a folder on a box. What is asked for comes on stdin with its
//! length in front, so that half of it is never acted on. The answer has the
//! form [`crate::files::Reply`] reads.

use std::io::{self, Read, Write};
#[cfg(target_os = "linux")]
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::carry::expand;
use crate::commit::{self, Made};
use crate::files::{HEAD, NO, PIECE};
use crate::prove::{self, Ask, Look};
use crate::shelf::Shelf;
use crate::snap::Taken;
use crate::undo::{self, Outcome};
use crate::{edit, frame, ship, snap};

type Result<T> = std::result::Result<T, String>;

/// Where snapshots are on a box.
pub(crate) fn shelf() -> std::path::PathBuf {
    expand("~/.mellifer/snapshots")
}

/// Nobody asks for more.
const MAX_ASKED: usize = 32 << 20;

/// `text` as it goes to stdin there.
pub fn asked(text: &str) -> Vec<u8> {
    [format!("{}\n", text.len()).as_bytes(), text.as_bytes()].concat()
}

fn read_asked(from: &mut impl Read) -> Result<String> {
    let cut = || "the question was cut".to_string();
    let mut n = 0usize;
    loop {
        let mut b = [0];
        from.read_exact(&mut b).map_err(|_| cut())?;
        match b[0] {
            b'\n' => break,
            d @ b'0'..=b'9' => n = n * 10 + usize::from(d - b'0'),
            _ => return Err(cut()),
        }
        if n > MAX_ASKED {
            return Err("the question is too long".into());
        }
    }
    let mut b = vec![0; n];
    from.read_exact(&mut b).map_err(|_| cut())?;
    String::from_utf8(b).map_err(|_| cut())
}

/// What `commit` gets on stdin.
pub fn commit_text(w: &commit::Wish) -> String {
    let runs = match &w.runs {
        Some(r) => format!("+{r}"),
        None => "-".into(),
    };
    let message = w.message.replace('\0', "");
    format!("{message}\0{runs}\0{}", edit::text(&w.edits))
}

/// A snapshot on the way here.
fn taken_text(t: &Taken) -> (String, String) {
    let rest = format!("{}\0{}\0{}", t.whose.repo, t.whose.top, t.runs);
    (t.tree.clone(), rest)
}

pub fn read_taken(tree: &str, rest: &str) -> Option<Taken> {
    let mut w = rest.splitn(3, '\0');
    let whose = snap::Whose {
        repo: w.next()?.into(),
        top: w.next()?.into(),
    };
    Some(Taken {
        tree: tree.into(),
        runs: w.next()?.into(),
        whose,
    })
}

/// How a proof stands, on the way here.
fn look_text(l: &Look) -> String {
    let one = |b: Option<bool>| match b {
        None => '-',
        Some(true) => '1',
        Some(false) => '0',
    };
    let (a, b) = (one(l.with_change), one(l.without_change));
    format!("{a}{b}{}\0{}", l.verdict, l.output)
}

pub fn read_look(t: &str) -> Option<Look> {
    let one = |b: u8| match b {
        b'1' => Some(true),
        b'0' => Some(false),
        _ => None,
    };
    let (verdict, output) = t.split_once('\0')?;
    let (a, b) = (verdict.bytes().next()?, *verdict.as_bytes().get(1)?);
    Some(Look {
        with_change: one(a),
        without_change: one(b),
        verdict: verdict.get(2..)?.into(),
        output: output.into(),
    })
}

/// The test command in a copy on this box, in the sandbox that goals have for
/// their proof. None, no proof.
#[cfg(target_os = "linux")]
fn sandbox(
    dir: &std::path::Path,
    at: &std::path::Path,
    prefix: &str,
    cmd: &str,
) -> Result<Command> {
    let home = home().ok_or("this user has no home")?;
    let empty = expand("~/.mellifer/empty");
    let mut deny = Vec::new();
    // Addresses in it can hold a password.
    if let Ok((g, _)) = snap::plain(dir)
        && let Ok(c) = g.common()
    {
        deny.push(c.join("config"));
    }
    let places = crate::proof::Places {
        wt: at,
        home: &home,
        common: None,
        deny: &deny,
        empty: &empty,
    };
    let mut c = crate::proof::command(&places, &in_folder(prefix, cmd))?;
    if let Some(p) = commit::path() {
        c.env("PATH", p);
    }
    Ok(c)
}

#[cfg(not(target_os = "linux"))]
fn sandbox(_: &std::path::Path, _: &std::path::Path, _: &str, _: &str) -> Result<Command> {
    Err("there is no sandbox for it on this kind of box".into())
}

/// `cmd` for a shell, run in the folder `prefix`.
pub fn in_folder(prefix: &str, cmd: &str) -> String {
    match prefix {
        "" => cmd.into(),
        p => format!("cd -- '{}' || exit 97\n{cmd}", p.replace('\'', "'\\''")),
    }
}

/// As the system knows it: an odd HOME must not show what is to be hidden.
#[cfg(target_os = "linux")]
fn home() -> Option<PathBuf> {
    let me = rustix::process::getuid().as_raw().to_string();
    let all = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    let of = all.lines().find_map(|l| {
        let w: Vec<&str> = l.split(':').collect();
        (w.get(2) == Some(&&me[..])).then(|| w.get(5).map(PathBuf::from))?
    });
    of.or_else(|| std::env::var_os("HOME").map(PathBuf::from))
}

fn say(out: &mut impl Write, kind: u8, text: &[u8]) -> io::Result<()> {
    frame::write(out, kind, text)?;
    out.flush()
}

fn outcome(o: Outcome) -> &'static str {
    match o {
        Outcome::Done => "done",
        Outcome::Changed => "changed",
    }
}

/// The head of the answer, and what follows it.
fn run(args: &[&str], out: &mut impl Write) -> Result<(String, String)> {
    let head = |s: &str| Ok((s.to_string(), String::new()));
    let store = expand("~/.mellifer/undo");
    let mut stdin = io::stdin();
    let edits = |t: &str| edit::parse(t).ok_or("the question makes no sense".to_string());
    match args {
        ["now", dir] => head(&snap::now(&expand(dir), &shelf())?),
        ["whose", dir] => {
            let w = snap::whose(&expand(dir))?;
            Ok(("whose".into(), format!("{}\0{}", w.repo, w.top)))
        }
        // `dir` too when no other chat works there.
        ["forget", mine, chat, dir] => {
            let shelf = Shelf::new(&shelf());
            shelf.forget(mine, chat)?;
            if *dir != "-" {
                shelf.forget_folder(&expand(dir));
            }
            head("done")
        }
        ["take", dir, mine, chat, first, live, ms] => {
            let ms = ms.parse().map_err(|_| "the question makes no sense")?;
            let within = std::time::Duration::from_millis(ms);
            let live: Vec<&str> = live.split(',').filter(|l| !l.is_empty()).collect();
            let t = snap::take(
                &expand(dir),
                &shelf(),
                mine,
                chat,
                *first == "1",
                &live,
                within,
            )?;
            let (tree, rest) = taken_text(&t);
            Ok((tree, rest))
        }
        ["undo", dir, id, fit, old, new] => {
            let w = undo::Wish {
                old: old.to_string(),
                new: new.to_string(),
                edits: edits(&read_asked(&mut stdin)?)?,
                fit: *fit == "1",
            };
            head(outcome(undo::undo(&expand(dir), &store, id, &w)?))
        }
        ["redo", id, new] => head(outcome(undo::redo(&store, id, new)?)),
        ["copy", rest @ ..] => {
            let r = crate::copy::serve(rest, || read_asked(&mut stdin))?;
            Ok(("copy".into(), r))
        }
        ["is-done", id] => head(&undo::is_done(&store, id)?.to_string()),
        ["commit", dir, old, new, seen] => {
            let t = read_asked(&mut stdin)?;
            let mut w = t.splitn(3, '\0');
            let mut next = || w.next().ok_or("the question makes no sense".to_string());
            let (message, runs, picked) = (next()?, next()?, next()?);
            let wish = commit::Wish {
                old: old.to_string(),
                new: new.to_string(),
                edits: edits(picked)?,
                message: message.into(),
                runs: runs.strip_prefix('+').map(String::from),
                seen: seen.trim_start_matches('-').into(),
            };
            match commit::make(&expand(dir), &shelf(), &wish)? {
                Made::Commit {
                    id,
                    runs,
                    left,
                    more,
                    lost,
                    untidy,
                } => {
                    let list = |all: Vec<String>| {
                        let all = all.iter().map(|n| n.replace('\n', " "));
                        all.collect::<Vec<_>>().join("\n")
                    };
                    let (left, more, lost) = (list(left), list(more), list(lost));
                    let rest = format!("{runs}\0{left}\0{more}\0{lost}\0{untidy}");
                    Ok((format!("commit {id}"), rest))
                }
                Made::Changed => head("changed"),
                Made::Look(l, print) => Ok((format!("look {print}"), l.join("\n"))),
            }
        }
        // An argument that is empty gets lost on the way, so each has a sign
        // in front.
        ["ship-state", dir, remote] => {
            let t = read_asked(&mut stdin)?;
            let ask = ship::Ask::read(&t).ok_or("the question makes no sense")?;
            let s = ship::state(&expand(dir), remote.strip_prefix('+'), &ask)?;
            say(out, HEAD, b"state").map_err(|e| e.to_string())?;
            for p in s.text().chunks(PIECE) {
                say(out, frame::OUT, p).map_err(|e| e.to_string())?;
            }
            Ok(Default::default())
        }
        ["ship-closed", dir, old, new] => {
            let all = ship::read_closed(&read_asked(&mut stdin)?);
            let (lines, unread) = ship::closed(&expand(dir), &shelf(), (old, new), &all)?;
            say(out, HEAD, b"closed").map_err(|e| e.to_string())?;
            for p in ship::found_text(&lines, &unread).chunks(PIECE) {
                say(out, frame::OUT, p).map_err(|e| e.to_string())?;
            }
            Ok(Default::default())
        }
        ["ship-branch", dir, name, at] => {
            let made = ship::branch(
                &expand(dir),
                name.trim_start_matches('+'),
                at.strip_prefix('+'),
            )?;
            head(&made.to_string())
        }
        ["ship-push", dir] => {
            let t = read_asked(&mut stdin)?;
            let w = ship::Push::read(&t).ok_or("the question makes no sense")?;
            let sent = ship::push(&expand(dir), &w)?;
            let (kind, said) = sent.text();
            Ok((kind.into(), said.into()))
        }
        ["gh"] => {
            let t = read_asked(&mut stdin)?;
            let (args, input) = ship::read_gh(&t).ok_or("the question makes no sense")?;
            let gh = ship::gh("gh".as_ref(), &expand("~"), &args, input)?;
            let err = gh.err.replace('\0', " ");
            Ok((format!("gh {}", gh.ok), format!("{err}\0{}", gh.out)))
        }
        ["prove", dir, old, new] => {
            let dir = expand(dir);
            let t = read_asked(&mut stdin)?;
            let (command, code) = t.split_once('\0').ok_or("the question makes no sense")?;
            let ask = Ask {
                old: old.to_string(),
                new: new.to_string(),
                code: edits(code)?,
                command: command.into(),
            };
            let stop = Arc::new(AtomicBool::new(false));
            let s = stop.clone();
            std::thread::spawn(move || {
                // Whoever asked is gone, or has had enough.
                let _ = io::copy(&mut io::stdin(), &mut io::sink());
                s.store(true, Ordering::Relaxed);
            });
            let no = |e: io::Error| e.to_string();
            say(out, HEAD, b"look").map_err(no)?;
            let l = prove::prove(
                &dir,
                &shelf(),
                &ask,
                prove::LIMIT,
                &stop,
                &|at, p| sandbox(&dir, at, p, command),
                &mut |l| {
                    // As one piece: the other side takes each as a whole.
                    let _ = say(out, frame::OUT, look_text(l).as_bytes());
                },
            )?;
            Ok((String::new(), look_text(&l)))
        }
        _ => Err("unknown review command".into()),
    }
}

/// Never in the middle of the user's files: when nobody listens any more, the
/// work is still finished.
pub fn main(args: &[&str]) {
    let mut out = io::stdout().lock();
    let _ = out.write_all(frame::HELLO);
    let _ = out.flush();
    match run(args, &mut out) {
        Err(e) => {
            let mut end = e.len().min(8000);
            while !e.is_char_boundary(end) {
                end -= 1;
            }
            let _ = say(&mut out, NO, &e.as_bytes()[..end]);
        }
        Ok((head, rest)) => {
            if !head.is_empty() {
                let _ = say(&mut out, HEAD, head.as_bytes());
            }
            for p in rest.as_bytes().chunks(PIECE) {
                let _ = say(&mut out, frame::OUT, p);
            }
            let _ = say(&mut out, frame::EXIT, b"");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_a_question_is_none() {
        let whole = asked("hé\nllo");
        assert_eq!(read_asked(&mut &whole[..]).unwrap(), "hé\nllo");
        for cut in 0..whole.len() {
            assert!(read_asked(&mut &whole[..cut]).is_err(), "{cut}");
        }
        assert!(read_asked(&mut &b"99999999999999\nx"[..]).is_err());
        assert!(read_asked(&mut &b"x\n"[..]).is_err());
    }

    #[test]
    fn how_a_proof_stands_travels() {
        let l = Look {
            with_change: Some(true),
            without_change: None,
            output: "a\0b\n".into(),
            verdict: "so".into(),
        };
        assert_eq!(read_look(&look_text(&l)).unwrap(), l);
        assert_eq!(read_look("1"), None);
    }

    #[test]
    fn a_folder_with_an_odd_name() {
        assert_eq!(in_folder("", "x"), "x");
        assert_eq!(in_folder("a'b", "x"), "cd -- 'a'\\''b' || exit 97\nx");
    }
}
