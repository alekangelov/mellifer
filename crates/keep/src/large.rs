//! Files that git-lfs keeps. The repository has three lines in place of each,
//! which name its content; that is in a folder of git-lfs, so a move has to
//! take it along.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::carry::{Git, Temp, words};

type Result<T> = std::result::Result<T, String>;

/// The three lines are never longer.
const MOST: u64 = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Large {
    /// In the repository.
    pub name: Vec<u8>,
    /// The SHA-256 of its content.
    pub id: String,
    pub size: u64,
}

pub(crate) fn is_id(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The content that three such lines name.
fn pointer(b: &[u8]) -> Option<(String, u64)> {
    let t = std::str::from_utf8(b).ok()?;
    if !t.starts_with("version https://git-lfs.github.com/") {
        return None;
    }
    let find = |what: &str| t.lines().find_map(|l| l.strip_prefix(what));
    let id = find("oid sha256:")?;
    let size = find("size ")?.parse().ok()?;
    is_id(id).then(|| (id.to_string(), size))
}

/// Is git-lfs set up for the user here? One that only a repository sets up
/// isn't run (see [`crate::carry::own_filter`]).
pub(crate) fn ready(dir: &Path) -> bool {
    // The folder of a new project isn't there yet.
    let Some(dir) = dir.ancestors().find(|d| d.is_dir()) else {
        return false;
    };
    let g = Git::at(dir);
    let set = |scope: &str| g.ok(&["config", scope, "--get", "filter.lfs.smudge"]);
    (set("--global") || set("--system")) && g.ok(&["lfs", "version"])
}

/// The files of `tree` that git-lfs keeps.
pub(crate) fn of(g: &Git, tree: &str) -> Result<Vec<Large>> {
    let all = g.bytes(&["ls-tree", "-r", "-l", "-z", tree], b"")?;
    let mut small: Vec<(&[u8], String)> = Vec::new();
    for l in words(&all) {
        let Some(tab) = l.iter().position(|b| *b == b'\t') else {
            continue;
        };
        let info = String::from_utf8_lossy(&l[..tab]).into_owned();
        let [mode, _, id, size] = info.split_whitespace().collect::<Vec<_>>()[..] else {
            continue;
        };
        let fits = size.parse::<u64>().is_ok_and(|s| (100..=MOST).contains(&s));
        if fits && mode.starts_with("100") {
            small.push((&l[tab + 1..], id.into()));
        }
    }
    if small.is_empty() {
        return Ok(Vec::new());
    }
    // What the tree itself says of its files: they may not be on disk yet.
    let index = Temp::new(&g.dir()?, "large");
    let mut g = g.clone();
    g.index = Some(index.0.clone());
    g.run(&["read-tree", tree])?;
    let mut names = small.iter().map(|s| s.0).collect::<Vec<_>>().join(&0);
    names.push(0);
    let said = g.bytes(
        &["check-attr", "--cached", "-z", "--stdin", "filter"],
        &names,
    )?;
    let said: Vec<&[u8]> = said.split(|b| *b == 0).collect();
    let lfs: HashSet<&[u8]> = said
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|w| w[2] == b"lfs")
        .map(|w| w[0])
        .collect();
    small.retain(|s| lfs.contains(s.0));
    let ids: String = small.iter().map(|s| format!("{}\n", s.1)).collect();
    let said = g.bytes(&["cat-file", "--batch"], ids.as_bytes())?;
    // For each `<id> blob <size>`, and then so many bytes.
    let (mut rest, mut out) = (&said[..], Vec::new());
    for (name, _) in small {
        let odd = || "git said something unexpected".to_string();
        let end = rest.iter().position(|b| *b == b'\n').ok_or_else(odd)?;
        let head = String::from_utf8_lossy(&rest[..end]).into_owned();
        let len: usize = head
            .rsplit(' ')
            .next()
            .and_then(|n| n.parse().ok())
            .ok_or_else(odd)?;
        let body = rest.get(end + 1..end + 1 + len).ok_or_else(odd)?;
        rest = rest.get(end + 2 + len..).unwrap_or_default();
        if let Some((id, size)) = pointer(body) {
            out.push(Large {
                name: name.to_vec(),
                id,
                size,
            });
        }
    }
    Ok(out)
}

/// Where git-lfs has its files.
fn store(g: &Git) -> Result<PathBuf> {
    let set = g.run(&["config", "--get", "--type=path", "lfs.storage"]);
    let set = set.ok().filter(|s| !s.is_empty());
    Ok(g.common()?.join(set.as_deref().unwrap_or("lfs")))
}

/// Those whose content isn't here. Never through a link: somebody could have
/// put one there that leads to another file.
pub(crate) fn missing(g: &Git, all: &[Large]) -> Result<Vec<Large>> {
    if all.is_empty() {
        return Ok(Vec::new());
    }
    let store = store(g)?;
    let here = |l: &&Large| {
        let m = std::fs::symlink_metadata(at(&store, &l.id));
        !m.is_ok_and(|m| m.is_file() && m.len() == l.size)
    };
    Ok(all.iter().filter(here).cloned().collect())
}

fn at(store: &Path, id: &str) -> PathBuf {
    store
        .join("objects")
        .join(&id[..2])
        .join(&id[2..4])
        .join(id)
}

/// The files that hold the content of `all`, each once.
pub(crate) fn files(g: &Git, all: &[Large]) -> Result<Vec<PathBuf>> {
    let store = store(g)?;
    Ok(all.iter().map(|l| at(&store, &l.id)).collect())
}

/// A few of their names, for a sentence.
pub(crate) fn names(all: &[Large]) -> String {
    let mut some: Vec<String> = all
        .iter()
        .map(|l| String::from_utf8_lossy(&l.name).into_owned())
        .collect();
    some.sort();
    some.dedup();
    crate::staying::few(&some)
}

/// What of `all` has to go along to a computer that has the files `known`.
/// `ready`: git-lfs is set up there.
pub(crate) fn needed(g: &Git, all: Vec<Large>, known: &[Large], ready: bool) -> Result<Vec<Large>> {
    if all.is_empty() {
        return Ok(all);
    }
    if !ready {
        return Err(format!(
            "git-lfs keeps {}, and it isn't set up on the other computer. Install git-lfs there \
             and run `git lfs install`, then move it again. Nothing was changed",
            names(&all)
        ));
    }
    let known: HashSet<&str> = known.iter().map(|l| l.id.as_str()).collect();
    let mut one: HashMap<String, Large> = HashMap::new();
    for l in all {
        if !known.contains(l.id.as_str()) {
            one.insert(l.id.clone(), l);
        }
    }
    let mut need: Vec<Large> = one.into_values().collect();
    need.sort_by(|a, b| a.id.cmp(&b.id));
    let gone = missing(g, &need)?;
    if !gone.is_empty() {
        // git-lfs may have cleaned up; the file on disk has it still.
        let mut ask = Vec::new();
        for l in gone.iter().filter(|l| !l.name.contains(&b'\n')) {
            if g.path(&l.name).is_file() {
                ask.extend_from_slice(&l.name);
                ask.push(b'\n');
            }
        }
        let _ = g.bytes(&["hash-object", "--stdin-paths"], &ask);
        let gone = missing(g, &gone)?;
        if !gone.is_empty() {
            return Err(format!(
                "the content of {} isn't on this computer, only its place in git-lfs. Run `git \
                 lfs pull` first. Nothing was changed",
                names(&gone)
            ));
        }
    }
    Ok(need)
}

/// Give git-lfs the content `id`, which is all of `from`. It says itself what
/// it got.
pub(crate) fn take(g: &Git, id: &str, size: u64, mut from: impl Read) -> Result<()> {
    let one = [Large {
        name: Vec::new(),
        id: id.into(),
        size,
    }];
    if missing(g, &one)?.is_empty() {
        let n = io::copy(&mut from, &mut io::sink()).map_err(|e| e.to_string())?;
        return match n == size {
            true => Ok(()),
            false => Err("it broke off".into()),
        };
    }
    let mut c = g.cmd(&["lfs", "clean"]);
    c.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut c = c.spawn().map_err(|e| format!("could not run git: {e}"))?;
    let sent = {
        let mut i = c.stdin.take().expect("stdin is piped");
        io::copy(&mut from, &mut i)
    };
    let out = c.wait_with_output().map_err(|e| e.to_string())?;
    let is = pointer(&out.stdout);
    if sent.is_ok_and(|n| n == size) && is.is_some_and(|(i, s)| i == id && s == size) {
        return Ok(());
    }
    Err("a large file isn't what it says".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_git_lfs_writes_is_a_large_file() {
        let id = "a1".repeat(32);
        let good =
            format!("version https://git-lfs.github.com/spec/v1\noid sha256:{id}\nsize 12\n");
        assert_eq!(pointer(good.as_bytes()), Some((id.clone(), 12)));
        for bad in [
            good.replace("sha256", "md5"),
            good.replace(&id, "../../../../etc/passwd"),
            good.replace("12", "x"),
            good.replace("version", "v"),
        ] {
            assert_eq!(pointer(bad.as_bytes()), None, "{bad}");
        }
    }
}
