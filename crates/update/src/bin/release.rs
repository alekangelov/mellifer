//! `mellifer-release`: what making a release needs. Never shipped.
//!
//! ```text
//! new-key <file>                       make a signing key; the file must be new
//! public <file>                        its public half
//! pack <dir> <archive> [--system]      mark the programs in <dir>, pack them
//! mark <dir> [--system]                only mark them
//! installer <setup> <archive> <to>     the Windows installer
//! needs <dir>                          do the Windows programs there need
//!                                      anything that a clean PC lacks?
//! sign <dir>                           update.json for the archives in <dir>,
//!                                      with the key in MELLIFER_RELEASE_KEY
//! renew <dir>                          sign the update.json there anew: it
//!                                      counts for another half year
//! check <dir>                          is it signed with a built-in key?
//! ```

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use ed25519_dalek::SigningKey;
use mellifer_update::note::{File, LASTS, Note, hex, keys, unhex};
use mellifer_update::place::{MARK, Mark};
use mellifer_update::{ID, KEYS, TARGET, VERSION, pack};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const TARGETS: [&str; 5] = [
    "windows-x86_64",
    "macos-aarch64",
    "macos-x86_64",
    "linux-x86_64",
    "linux-aarch64",
];

fn key(text: &str) -> Res<SigningKey> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'));
    let bytes = line.and_then(unhex).and_then(|b| b.try_into().ok());
    // Never the text itself: this ends up in logs.
    let bytes: [u8; 32] = bytes.ok_or("that is no signing key")?;
    Ok(SigningKey::from_bytes(&bytes))
}

fn new_key(to: &Path) -> Res<()> {
    let full = std::path::absolute(to)?;
    if full.ancestors().any(|d| d.join(".git").exists()) {
        return Err("not inside a repository: a key that is committed once is lost".into());
    }
    let mut seed = [0; 32];
    getrandom::fill(&mut seed)?;
    let k = SigningKey::from_bytes(&seed);
    let mut how = std::fs::File::options();
    how.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        how.mode(0o600);
    }
    let mut f = how
        .open(&full)
        .map_err(|e| format!("{}: {e}", full.display()))?;
    writeln!(
        f,
        "# Mellifer's signing key. Whoever has it can put programs on every user's computer.\n\
         # Whoever loses it can never update them again. Keep two copies, none of them online.\n{}",
        hex(&seed)
    )?;
    f.sync_all()?;
    println!("The secret half is in {}", full.display());
    println!("Add this line, the public half, to crates/update/release-keys.txt:");
    println!("{}", hex(k.verifying_key().as_bytes()));
    Ok(())
}

fn mark(dir: &Path, system: bool) -> Res<()> {
    let m = Mark {
        product: ID.into(),
        version: VERSION.into(),
        target: std::env::var("MELLIFER_TARGET").unwrap_or(TARGET.into()),
        system,
    };
    // A Mac's bundle keeps it in Resources, see place.rs.
    let mut to = dir.join(MARK);
    for e in std::fs::read_dir(dir)? {
        let r = e?.path().join("Contents/Resources");
        if r.is_dir() {
            to = r.join(MARK);
        }
    }
    std::fs::write(to, serde_json::to_vec_pretty(&m)?)?;
    Ok(())
}

fn signing_key() -> Res<SigningKey> {
    let text =
        std::env::var("MELLIFER_RELEASE_KEY").map_err(|_| "MELLIFER_RELEASE_KEY isn’t set")?;
    let k = key(&text)?;
    match keys(KEYS).contains(&k.verifying_key()) {
        true => Ok(k),
        false => Err("no build takes this key: its public half isn’t in release-keys.txt".into()),
    }
}

fn now() -> Res<i64> {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    Ok(i64::try_from(d.as_secs())?)
}

fn renew(dir: &Path) -> Res<()> {
    let k = signing_key()?;
    let file = dir.join("update.json");
    let mut n = Note::read(&std::fs::read(&file)?, &keys(KEYS))?;
    n.made = now()?;
    n.until = n.made + LASTS;
    std::fs::write(&file, n.sign(&k))?;
    check(dir)
}

fn sign(dir: &Path) -> Res<()> {
    let k = signing_key()?;
    let mut files = BTreeMap::new();
    for t in TARGETS {
        let name = format!("update-{t}.tar.gz");
        let path = dir.join(&name);
        if !path.is_file() {
            println!("no {name}: {t} gets no update");
            continue;
        }
        let out = tempdir(dir)?;
        let made = pack::unpack(std::fs::File::open(&path)?, &out, u64::MAX);
        let unpacked = made.map(|()| size_of(&out));
        let _ = std::fs::remove_dir_all(&out);
        files.insert(
            t.to_string(),
            File {
                size: std::fs::metadata(&path)?.len(),
                unpacked: unpacked?,
                sha256: pack::sha256(&path)?,
                name,
            },
        );
    }
    if files.is_empty() {
        return Err("no archives to sign".into());
    }
    let made = now()?;
    let n = Note {
        product: ID.into(),
        version: VERSION.into(),
        made,
        until: made + LASTS,
        files,
    };
    std::fs::write(dir.join("update.json"), n.sign(&k))?;
    check(dir)
}

fn tempdir(dir: &Path) -> Res<std::path::PathBuf> {
    let d = dir.join(format!("look-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    Ok(d)
}

fn size_of(d: &Path) -> u64 {
    let all = std::fs::read_dir(d).into_iter().flatten().flatten();
    all.map(|e| match e.metadata() {
        Ok(m) if m.is_dir() => size_of(&e.path()),
        Ok(m) => m.len(),
        Err(_) => 0,
    })
    .sum()
}

fn needs(dir: &Path) -> Res<()> {
    let mut bad = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if p.extension().is_none_or(|x| x != "exe") {
            continue;
        }
        let all = pack::imports(&std::fs::read(&p)?).ok_or("not a program for 64 bits")?;
        println!("{}: {}", p.display(), all.join(" "));
        // The C library of Visual Studio, which other programs may have
        // brought or not.
        let extra = |n: &&String| {
            ["vcruntime", "msvcp", "concrt"]
                .iter()
                .any(|x| n.starts_with(x))
        };
        bad.extend(
            all.iter()
                .filter(extra)
                .map(|n| format!("{} needs {n}", p.display())),
        );
    }
    match bad.is_empty() {
        true => Ok(()),
        false => Err(format!("{}. See .cargo/config.toml", bad.join(", ")).into()),
    }
}

fn check(dir: &Path) -> Res<()> {
    let n = Note::read(&std::fs::read(dir.join("update.json"))?, &keys(KEYS))?;
    println!(
        "update.json offers {}, for {} more days, for {}",
        n.version,
        (n.until - now()?) / 86_400,
        n.files.keys().cloned().collect::<Vec<_>>().join(", ")
    );
    Ok(())
}

fn run() -> Res<()> {
    let all: Vec<String> = std::env::args().skip(1).collect();
    let system = all.iter().any(|a| a == "--system");
    let a: Vec<&str> = all
        .iter()
        .map(String::as_str)
        .filter(|a| *a != "--system")
        .collect();
    match a[..] {
        ["new-key", to] => new_key(Path::new(to)),
        ["public", from] => {
            let k = key(&std::fs::read_to_string(from)?)?;
            println!("{}", hex(k.verifying_key().as_bytes()));
            Ok(())
        }
        ["mark", dir] => mark(Path::new(dir), system),
        ["pack", dir, to] => {
            mark(Path::new(dir), system)?;
            let size = pack::pack(Path::new(dir), Path::new(to))?;
            let small = std::fs::metadata(to)?.len();
            println!("{to}: {} MB, {} MB unpacked", small >> 20, size >> 20);
            Ok(())
        }
        ["installer", setup, archive, to] => {
            pack::join(Path::new(setup), Path::new(archive), Path::new(to))?;
            println!("{to}: {} MB", std::fs::metadata(to)?.len() >> 20);
            Ok(())
        }
        ["sign", dir] => sign(Path::new(dir)),
        ["needs", dir] => needs(Path::new(dir)),
        ["renew", dir] => renew(Path::new(dir)),
        ["check", dir] => check(Path::new(dir)),
        _ => Err("see crates/update/src/bin/release.rs for what it does".into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mellifer-release: {e}");
            ExitCode::FAILURE
        }
    }
}
