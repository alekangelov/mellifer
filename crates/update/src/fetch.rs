//! Looking for a new version and getting it. The request says nothing but what
//! is asked for: no version, no id, no system.

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::note::{self, Note};
use crate::place::{Mark, Place};
use crate::{Doing, Error, Result, TARGET, newer, pack};
#[cfg(not(test))]
use crate::{KEYS, SITE};

/// Tries in a row that brought nothing, before it gives up.
const TRIES: usize = 4;
const CONNECT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 15 });
/// The first pause between two is four times this, in milliseconds.
const PAUSE: u64 = if cfg!(test) { 1 } else { 300 };

fn client() -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig};
    // Deprecated for lacking post-quantum key exchange. What we fetch is
    // public, and the other one needs a C toolchain with an assembler.
    #[allow(deprecated)]
    let ring = rustls::crypto::ring::default_provider();
    let tls = TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(ring))
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        // Also where a page sends us on to. Only a test build has another site.
        .https_only(site().starts_with("https://"))
        .user_agent("mellifer")
        .timeout_connect(Some(CONNECT))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .build()
        .new_agent()
}

fn offline(e: impl std::fmt::Display) -> Error {
    Error::Offline(e.to_string())
}

#[cfg(not(test))]
fn site() -> String {
    SITE.into()
}

#[cfg(not(test))]
fn keys() -> Vec<ed25519_dalek::VerifyingKey> {
    note::keys(KEYS)
}

#[cfg(test)]
use tests::{keys, site};

/// Can this build look for updates at all?
pub fn able() -> bool {
    !keys().is_empty()
}

/// What the newest release offers.
pub fn latest() -> Result<Note> {
    let r = client()
        .get(format!("{}/latest/download/update.json", site()))
        .config()
        .timeout_global(Some(Duration::from_secs(40)))
        .build()
        .call();
    let mut r = match r {
        Ok(r) => r,
        Err(ureq::Error::StatusCode(404)) => return Err(Error::NoRelease),
        Err(e) => return Err(offline(e)),
    };
    let mut text = Vec::new();
    let body = r.body_mut().as_reader();
    body.take(note::MAX)
        .read_to_end(&mut text)
        .map_err(offline)?;
    Note::read(&text, &keys())
}

/// The version in `n` if this place should have it: newer than ours, for this
/// kind of computer. An older one is never taken, whoever signed it.
pub fn wanted(n: &Note, now: &str) -> bool {
    newer(&n.version, now) && n.files.contains_key(TARGET)
}

/// The archive of `n`, in `to`. What an earlier try left there is gone on
/// with. `at` hears how many bytes are there; `stop` ends it.
pub fn archive(n: &Note, to: &Path, at: &dyn Fn(u64), stop: &AtomicBool) -> Result<()> {
    let f = n.files.get(TARGET).ok_or(Error::NoRelease)?;
    let url = format!("{}/download/v{}/{}", site(), n.version, f.name);
    let web = client();
    let write = || "Couldn’t save the new version".to_string();
    let left = std::fs::metadata(to).is_ok_and(|m| m.len() > 0);
    let mut misses = 0;
    loop {
        let have = std::fs::metadata(to).map_or(0, |m| m.len());
        if have >= f.size {
            break;
        }
        at(have);
        let got = part(&web, &url, have, f.size, to, at, stop);
        if stop.load(Ordering::Relaxed) {
            return Err(Error::Failed("Stopped".into()));
        }
        let now = std::fs::metadata(to).map_or(0, |m| m.len());
        match got {
            Err(Error::Offline(why)) => {
                misses = if now > have { 0 } else { misses + 1 };
                if misses >= TRIES {
                    return Err(Error::Offline(why));
                }
                std::thread::sleep(Duration::from_millis(PAUSE << (2 * misses)));
            }
            Err(e) => {
                let _ = std::fs::remove_file(to);
                return Err(e);
            }
            Ok(()) => {}
        }
    }
    let sum = pack::sha256(to).doing(write)?;
    let size = std::fs::metadata(to).doing(write)?.len();
    if size != f.size || sum != f.sha256 {
        let _ = std::fs::remove_file(to);
        // What an earlier try left may be what was wrong: once more, all of it.
        if left && !to.exists() {
            return archive(n, to, at, stop);
        }
        return Err(Error::NotOurs("the file is not the one we made".into()));
    }
    Ok(())
}

/// One request: the rest of the file from `have` on, a minute of it at most,
/// so that a connection that stands still is noticed.
fn part(
    web: &ureq::Agent,
    url: &str,
    have: u64,
    size: u64,
    to: &Path,
    at: &dyn Fn(u64),
    stop: &AtomicBool,
) -> Result<()> {
    let ask = web
        .get(url)
        .header("Range", format!("bytes={have}-"))
        .config()
        .timeout_recv_body(Some(Duration::from_secs(60)))
        .build();
    let mut r = ask.call().map_err(offline)?;
    let goes_on = r.status() == 206;
    let mut have = if goes_on { have } else { 0 };
    let open = File::options()
        .create(true)
        .write(true)
        .truncate(!goes_on)
        .append(goes_on)
        .open(to);
    let write = || "Couldn’t save the new version".to_string();
    let mut out = open.doing(write)?;
    // Never more than was said.
    let mut body = r.body_mut().as_reader().take(size - have.min(size));
    let mut buf = vec![0; 1 << 16];
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let n = match body.read(&mut buf) {
            Ok(0) if have < size => return Err(offline("the connection ended early")),
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => return Err(offline(e)),
        };
        out.write_all(&buf[..n]).doing(write)?;
        have += n as u64;
        at(have);
    }
    out.sync_all().doing(write)
}

/// Get version `n.version` into its folder in `p`, whole and checked. Nothing
/// that runs is touched.
pub fn get(p: &Place, n: &Note, at: &dyn Fn(u64), stop: &AtomicBool) -> Result<()> {
    if p.has(&n.version) {
        return Ok(());
    }
    let f = n.files.get(TARGET).ok_or(Error::NoRelease)?;
    let _lock = p.lock_to_get()?;
    let part = p.versions().join(format!("{}.part", n.version));
    let _ = std::fs::remove_dir_all(&part);
    let file = p.store.join(format!("download-{}.tar.gz", n.version));
    // Downloads of other versions that were never finished.
    for e in std::fs::read_dir(&p.store).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("download-") && e.path() != file {
            let _ = std::fs::remove_file(e.path());
        }
    }
    crate::room(&p.store, f.size + f.unpacked)?;
    archive(n, &file, at, stop)?;
    let open = File::open(&file).doing(|| "Couldn’t read the new version".into())?;
    let done = pack::unpack(open, &part, f.unpacked).and_then(|()| {
        let programs = match p.kind {
            crate::place::Kind::Bundle => part.join(format!("{}.app/Contents/MacOS", crate::NAME)),
            _ => part.clone(),
        };
        let m = Mark::of(&programs);
        if !m.is_some_and(|m| m.version == n.version && m.product == crate::ID && !m.system) {
            return Err(Error::NotOurs("it holds another version".into()));
        }
        let to = p.folder(&n.version);
        let _ = std::fs::remove_dir_all(&to);
        crate::finish::patiently(|| std::fs::rename(&part, &to))
            .doing(|| "Couldn’t put the new version in place".into())
    });
    if done.is_err() {
        let _ = std::fs::remove_dir_all(&part);
    }
    let _ = std::fs::remove_file(&file);
    done
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::io::{BufRead, BufReader};
    use std::net::{TcpListener, TcpStream};
    use std::sync::Mutex;

    use ed25519_dalek::{SigningKey, VerifyingKey};

    use super::*;
    use crate::place::{Kind, MARK, program};

    // Each test has a thread, a site and a key of its own.
    thread_local! {
        static AT: RefCell<String> = const { RefCell::new(String::new()) };
        static KEY: Cell<u8> = const { Cell::new(1) };
    }

    pub(super) fn site() -> String {
        AT.with_borrow(String::clone)
    }

    fn key(n: u8) -> SigningKey {
        SigningKey::from_bytes(&[n; 32])
    }

    pub(super) fn keys() -> Vec<VerifyingKey> {
        vec![key(KEY.get()).verifying_key()]
    }

    #[derive(Default)]
    struct Site {
        note: String,
        file: Vec<u8>,
        /// Every answer ends after so many bytes.
        cut: Option<usize>,
        no_ranges: bool,
        asked: Vec<String>,
    }

    fn serve(site: Arc<Mutex<Site>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        AT.set(format!("http://{}", l.local_addr().unwrap()));
        std::thread::spawn(move || {
            for s in l.incoming() {
                let site = site.clone();
                std::thread::spawn(move || answer(s.unwrap(), &site));
            }
        });
    }

    fn answer(s: TcpStream, site: &Mutex<Site>) {
        let mut ask = Vec::new();
        for l in BufReader::new(s.try_clone().unwrap()).lines() {
            match l {
                Ok(l) if !l.is_empty() => ask.push(l),
                _ => break,
            }
        }
        let Some(first) = ask.first().cloned() else {
            return;
        };
        let mut t = site.lock().unwrap();
        t.asked.push(ask.join("\n"));
        let mut s = s;
        let missing = || "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (code, body) = if first.contains("/latest/download/update.json ") {
            if t.note.is_empty() {
                let _ = s.write_all(missing().as_bytes());
                return;
            }
            (200, t.note.clone().into_bytes())
        } else if first.contains("/download/v0.9.0/x.tar.gz ") {
            let from = ask
                .iter()
                .find_map(|l| {
                    l.to_lowercase()
                        .strip_prefix("range: bytes=")?
                        .trim_end_matches('-')
                        .parse()
                        .ok()
                })
                .unwrap_or(0);
            match t.no_ranges {
                true => (200, t.file.clone()),
                false => (206, t.file[from..].to_vec()),
            }
        } else {
            let _ = s.write_all(missing().as_bytes());
            return;
        };
        let head = format!(
            "HTTP/1.1 {code} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let n = t.cut.unwrap_or(usize::MAX).min(body.len());
        let _ = s.write_all(head.as_bytes());
        let _ = s.write_all(&body[..n]);
    }

    struct Env {
        tmp: tempfile::TempDir,
        site: Arc<Mutex<Site>>,
        p: Place,
    }

    /// A release 0.9.0 with `inside` as its mark, and a place that has none.
    fn env(inside: &str) -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("new");
        std::fs::create_dir_all(&d).unwrap();
        let m = Mark {
            product: crate::ID.into(),
            version: inside.into(),
            target: TARGET.into(),
            system: false,
        };
        std::fs::write(d.join(MARK), serde_json::to_vec(&m).unwrap()).unwrap();
        for n in ["melliferd", "mellifer-setup", "mellifer-app"] {
            // Doesn't get smaller.
            let big: Vec<u8> = (0..90_000u32)
                .flat_map(|i| i.wrapping_mul(2_654_435_761).to_le_bytes())
                .collect();
            std::fs::write(d.join(program(n)), big).unwrap();
        }
        let gz = tmp.path().join("x.tar.gz");
        let unpacked = pack::pack(&d, &gz).unwrap();
        let mut n = Note {
            product: crate::ID.into(),
            version: "0.9.0".into(),
            made: 0,
            until: 0,
            files: Default::default(),
        };
        let f = note::File {
            name: "x.tar.gz".into(),
            size: std::fs::metadata(&gz).unwrap().len(),
            unpacked,
            sha256: pack::sha256(&gz).unwrap(),
        };
        n.files.insert(TARGET.into(), f);
        let site = Arc::new(Mutex::new(Site {
            note: n.sign(&key(1)),
            file: std::fs::read(&gz).unwrap(),
            ..Site::default()
        }));
        serve(site.clone());
        let p = Place::at(&tmp.path().join("M"));
        assert_eq!(p.kind, Kind::Versions);
        Env { tmp, site, p }
    }

    impl Env {
        fn get(&self) -> Result<()> {
            get(&self.p, &latest()?, &|_| {}, &AtomicBool::new(false))
        }

        /// No half version, and nothing that would be gone on with.
        fn clean(&self) {
            assert!(!self.p.has("0.9.0"));
            let left = |d: &Path| {
                let all = std::fs::read_dir(d).into_iter().flatten().flatten();
                all.map(|e| e.file_name().into_string().unwrap())
                    .filter(|n| n.contains("part") || n.contains("download"))
                    .collect::<Vec<_>>()
            };
            assert!(left(&self.p.store).is_empty(), "{:?}", left(&self.p.store));
            assert!(left(&self.p.versions()).is_empty());
        }
    }

    #[test]
    fn a_new_version_is_found_and_fetched() {
        let e = env("0.9.0");
        let n = latest().unwrap();
        assert!(wanted(&n, "0.1.0") && !wanted(&n, "0.9.0") && !wanted(&n, "1.0.0"));
        e.get().unwrap();
        assert!(e.p.has("0.9.0"));
        // The request says what is asked for, and nothing about us.
        let asked = e.site.lock().unwrap().asked.join("\n").to_lowercase();
        assert!(!asked.contains(crate::VERSION), "{asked}");
        assert!(asked.contains("user-agent: mellifer\n"), "{asked}");
        assert!(!asked.contains(std::env::consts::OS), "{asked}");
        let _ = e.tmp.path();
    }

    #[test]
    fn a_broken_download_goes_on_where_it_stopped() {
        let e = env("0.9.0");
        let len = e.site.lock().unwrap().file.len();
        e.site.lock().unwrap().cut = Some(len / 3);
        e.get().unwrap();
        assert!(e.p.has("0.9.0"));
        let asked = e.site.lock().unwrap().asked.join("\n");
        assert!(asked.contains(&format!("bytes={}-", len / 3)), "{asked}");
        // A server that can't go on starts again.
        let e = env("0.9.0");
        std::fs::create_dir_all(&e.p.store).unwrap();
        std::fs::write(e.p.store.join("download-0.9.0.tar.gz"), "half").unwrap();
        e.site.lock().unwrap().no_ranges = true;
        e.get().unwrap();
        assert!(e.p.has("0.9.0"));
    }

    #[test]
    fn a_damaged_start_from_before_is_fetched_again() {
        for left in ["not how it begins".into(), "x".repeat(1 << 23)] {
            let e = env("0.9.0");
            std::fs::create_dir_all(&e.p.store).unwrap();
            std::fs::write(e.p.store.join("download-0.9.0.tar.gz"), left).unwrap();
            e.get().unwrap();
            assert!(e.p.has("0.9.0"));
        }
    }

    #[test]
    fn what_isnt_ours_is_refused() {
        // Another key.
        let e = env("0.9.0");
        KEY.set(2);
        assert!(matches!(latest(), Err(Error::NotOurs(_))));
        KEY.set(1);
        // Our note, another file of the same size.
        e.site.lock().unwrap().file[5000] ^= 1;
        assert!(matches!(e.get(), Err(Error::NotOurs(_))));
        e.clean();
        // A note that was changed.
        let mut t = e.site.lock().unwrap();
        t.note = t.note.replace("0.9.0", "0.9.1");
        drop(t);
        assert!(matches!(latest(), Err(Error::NotOurs(_))));
        // Ours, but not what its name says.
        let e = env("0.8.0");
        assert!(matches!(e.get(), Err(Error::NotOurs(_))));
        e.clean();
    }

    #[test]
    fn without_a_network_or_a_release_it_says_so() {
        let e = env("0.9.0");
        let n = latest().unwrap();
        e.site.lock().unwrap().note.clear();
        assert!(matches!(latest(), Err(Error::NoRelease)));
        // Nobody listens there any more.
        AT.set("http://127.0.0.1:9".into());
        let said = latest().unwrap_err().to_string();
        assert!(said.starts_with("Couldn’t reach"), "{said}");
        let r = get(&e.p, &n, &|_| {}, &AtomicBool::new(false));
        assert!(matches!(r, Err(Error::Offline(_))));
        assert!(!e.p.has("0.9.0"));
    }

    #[test]
    fn a_full_disk_is_known_before_the_download() {
        let e = env("0.9.0");
        let mut n = latest().unwrap();
        n.files.get_mut(TARGET).unwrap().unpacked = 1 << 60;
        let r = get(&e.p, &n, &|_| {}, &AtomicBool::new(false));
        assert!(matches!(r, Err(Error::NoRoom { .. })));
        assert_eq!(e.site.lock().unwrap().asked.len(), 1, "nothing was fetched");
    }

    #[test]
    fn it_can_be_stopped_and_two_dont_mix() {
        let e = env("0.9.0");
        let n = latest().unwrap();
        assert!(get(&e.p, &n, &|_| {}, &AtomicBool::new(true)).is_err());
        assert!(!e.p.has("0.9.0"));
        let l = e.p.lock_to_get().unwrap();
        assert!(matches!(e.get(), Err(Error::Busy)));
        drop(l);
        e.get().unwrap();
    }
}
