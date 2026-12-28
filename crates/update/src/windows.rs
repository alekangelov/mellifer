//! Installing on Windows, for one user and without an administrator: a folder
//! under `%LOCALAPPDATA%\Programs`, an entry in the start menu and one in the
//! list of installed apps.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use mellifer_sys::product::WINDOWS_ID;
use mellifer_sys::setup::{self, Value};

use crate::finish::{Open, Waits, Work, close_app, patiently, stop_service};
use crate::place::{Mark, Place, State, program};
use crate::{Doing, ID, NAME, Result, failed, newer, pack};

/// Where it goes unless somebody says otherwise.
pub fn usual_place() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map_or_else(
        || {
            let home = mellifer_sys::user_home().unwrap_or_default();
            home.join(r"AppData\Local")
        },
        PathBuf::from,
    );
    base.join("Programs").join(NAME)
}

fn uninstall_key() -> String {
    format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{ID}")
}

fn link() -> Option<PathBuf> {
    Some(setup::start_menu()?.join(format!("{NAME}.lnk")))
}

fn setup_name() -> String {
    program(&format!("{ID}-setup"))
}

/// Put `from` at `to`, also while `to` runs: a program that runs can't be
/// written over, but it can get another name.
fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    let old = to.with_extension("old");
    let _ = std::fs::remove_file(&old);
    if std::fs::read(from)? == std::fs::read(to).unwrap_or_default() {
        return Ok(());
    }
    let new = to.with_extension("new");
    std::fs::copy(from, &new)?;
    std::fs::File::options()
        .write(true)
        .open(&new)?
        .sync_all()?;
    if std::fs::rename(&new, to).is_ok() {
        return Ok(());
    }
    std::fs::rename(to, &old)?;
    std::fs::rename(&new, to)
}

/// The small programs beside the versions, the start menu and the entry in
/// the list of installed apps, as version `v` has them. Only the installer
/// makes them (`first`): a place that isn't on that list, like one of a test,
/// has no say in what is.
pub fn refresh(p: &Place, v: &str, first: bool) -> Result<()> {
    let listed = setup::get(&uninstall_key(), "InstallLocation");
    if !first && listed.is_none_or(|l| Path::new(&l) != p.root) {
        return Ok(());
    }
    let what = || "Couldn’t write the start menu entry".to_string();
    let dir = p.folder(v);
    let (open, bin) = (p.opener(), p.root.join("bin"));
    std::fs::create_dir_all(&bin).doing(what)?;
    for (from, to) in [
        ("mellifer-open", open.clone()),
        ("mellifer-command", bin.join(program(ID))),
        ("mellifer-setup", p.root.join(setup_name())),
    ] {
        replace(&dir.join(program(from)), &to).doing(what)?;
    }
    if let Some(l) = link() {
        setup::shortcut(&l, &open, WINDOWS_ID, "Coding agents on your own machines").doing(what)?;
    }
    let key = uninstall_key();
    let text = |n: &str, t: &str| setup::set(&key, n, &Value::Text(t));
    let number = |n: &str, x: u32| setup::set(&key, n, &Value::Number(x));
    let gone = format!("\"{}\" uninstall", p.root.join(setup_name()).display());
    let write = || {
        text("DisplayName", NAME)?;
        text("DisplayVersion", v)?;
        text("DisplayIcon", &open.to_string_lossy())?;
        text("Publisher", "Mellifer")?;
        text("URLInfoAbout", "https://github.com/alekangelov/mellifer")?;
        text("InstallLocation", &p.root.to_string_lossy())?;
        text("UninstallString", &gone)?;
        text("QuietUninstallString", &format!("{gone} --quiet"))?;
        number("NoModify", 1)?;
        number("NoRepair", 1)?;
        number("EstimatedSize", (size_of(&dir) >> 10) as u32)
    };
    write().doing(what)
}

fn size_of(dir: &Path) -> u64 {
    let all = std::fs::read_dir(dir).into_iter().flatten().flatten();
    all.map(|e| match e.metadata() {
        Ok(m) if m.is_dir() => size_of(&e.path()),
        Ok(m) => m.len(),
        Err(_) => 0,
    })
    .sum()
}

/// Install the archive inside `me` in `root`. What was installed there before
/// is updated, with everything that goes with that.
pub fn install(me: &Path, root: &Path, home: &Path, open: bool, say: &dyn Fn(&str)) -> Result<()> {
    let Some(package) = pack::inside(me).doing(|| "Couldn’t read the installer".into())? else {
        return failed("This is the part of Mellifer that updates it. There is nothing to install");
    };
    let p = Place::at(root);
    p.only_ours()?;
    if !root.join("versions").is_dir() {
        make_root(root)?;
    }
    let what = || format!("Couldn’t install in {}", root.display());
    let new = p.versions().join("new.part");
    let lock = p.lock()?;
    let _ = std::fs::remove_dir_all(&new);
    let size = std::fs::metadata(me).map_or(0, |m| m.len());
    // About three times as large unpacked.
    crate::room(root, size * 4)?;
    pack::unpack(package, &new, pack::MAX_UNPACKED).inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&new);
    })?;
    let Some(m) = Mark::of(&new).filter(|m| m.product == ID && !m.system) else {
        return failed("The installer is damaged");
    };
    let s = p.state();
    if newer(&s.current, &m.version) {
        let _ = std::fs::remove_dir_all(&new);
        return failed(format!(
            "Mellifer {} is installed, which is newer than {}. To go back one version, open \
             Mellifer and look under Settings › General › Updates",
            s.current, m.version
        ));
    }
    let shown = if open { Open::Window } else { Open::No };
    let waits = Waits::default();
    let work = |open| Work {
        place: &p,
        home,
        open,
        app: None,
        waits,
        say,
    };
    let dir = p.folder(&m.version);
    if s.current == m.version && s.pending.is_none() {
        // The same once more: repairs it.
        say(&format!("{} again", m.version));
        let was = close_app(home, None, waits.app_closes)?;
        work(shown).clear_service()?;
        let aside = p.versions().join("old.part");
        let _ = std::fs::remove_dir_all(&aside);
        if dir.exists() {
            patiently(|| std::fs::rename(&dir, &aside)).doing(what)?;
        }
        if let Err(e) = patiently(|| std::fs::rename(&new, &dir)) {
            let _ = std::fs::rename(&aside, &dir);
            return Err(e).doing(what);
        }
        let _ = std::fs::remove_dir_all(&aside);
        p.make_current(&s)?;
        refresh(&p, &m.version, true)?;
        if open || was {
            start(&p)?;
        }
        return Ok(());
    }
    // A part of the one that is current can be gone, to a virus scanner for
    // one. There is nothing to go back to then.
    let broken = !s.current.is_empty() && !p.has(&s.current);
    let mut was = false;
    if broken {
        say(&format!("{} is damaged", s.current));
        was = close_app(home, None, waits.app_closes)?;
        let w = work(shown);
        w.clear_service()?;
        if let Some(cut) = &s.pending {
            w.database_back(cut)?;
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    patiently(|| std::fs::rename(&new, &dir)).doing(what)?;
    if s.current.is_empty() || broken {
        say(&format!("{} for the first time", m.version));
        p.make_current(&State {
            current: m.version.clone(),
            ..Default::default()
        })?;
        refresh(&p, &m.version, true)?;
        if open || was {
            start(&p)?;
        }
        return Ok(());
    }
    drop(lock);
    work(shown).change(&m.version)
}

/// Folders right on a drive can be written by everybody who uses the PC, and
/// so could programs in them. The user's own ones can't.
fn make_root(root: &Path) -> Result<()> {
    let real = |p: &Path| std::fs::canonicalize(p).ok();
    let there = root.ancestors().find_map(real);
    let user = mellifer_sys::user_home().and_then(|u| real(&u));
    if let (Some(t), Some(u)) = (there, user)
        && t.starts_with(u)
    {
        return Ok(());
    }
    let what = || {
        format!(
            "Other people who use this PC could change programs in {}, and that can’t be \
             prevented there. Choose a folder in your own profile",
            root.display()
        )
    };
    if let Some(d) = root.parent() {
        std::fs::create_dir_all(d).doing(what)?;
    }
    // Empty, or [`Place::only_ours`] had said no. One that was made before may
    // belong to somebody else, who could open it again.
    for n in ["lock", "getting"] {
        let _ = std::fs::remove_file(root.join(n));
    }
    let _ = std::fs::remove_dir(root);
    setup::own_folder(root).doing(what)
}

fn start(p: &Place) -> Result<()> {
    mellifer_sys::no_inherited_stdio();
    let mut c = std::process::Command::new(p.opener());
    // Not in the folder the installer was downloaded to.
    c.current_dir(&p.root);
    // It outlives us: whoever reads what we say must not wait for it.
    c.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    c.spawn()
        .map(|_| ())
        .doing(|| "Installed, but it can’t be started".into())
}

fn remove(f: &Path) -> std::io::Result<()> {
    let r = match std::fs::symlink_metadata(f) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(f),
        Ok(_) => std::fs::remove_file(f),
        Err(e) => Err(e),
    };
    match r {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// Take everything away that [`install`] and the app put on this PC. What is
/// in the data folder only with `data`. What the user has to know after it.
pub fn uninstall(
    root: &Path,
    home: &Path,
    data: bool,
    say: &dyn Fn(&str),
) -> Result<Option<String>> {
    let p = Place::at(root);
    if !root.join("state.json").is_file() || !p.versions().is_dir() {
        return failed(format!("There is no Mellifer in {}", root.display()));
    }
    let lock = p.lock()?;
    let waits = Waits::default();
    close_app(home, None, waits.app_closes)?;
    // Nobody gets a new version while this one goes.
    let getting = p.lock_to_get()?;
    stop_service(home, false, waits.service_stops)?;
    drop(getting);
    drop(lock);
    say("uninstalling");
    let mut ours = vec![
        root.join("bin").join(program(ID)),
        root.join("bin").join(program(ID)).with_extension("old"),
        p.opener(),
        p.opener().with_extension("old"),
        root.join(setup_name()).with_extension("old"),
        root.join("up"),
        root.join("lock"),
        root.join("getting"),
    ];
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with("download-") {
            ours.push(e.path());
        }
    }
    let end = Instant::now() + Duration::from_secs(15);
    // What is still in use stays, and the user hears of it.
    let mut held = Vec::new();
    while p.drop_all().is_err() {
        if Instant::now() > end {
            held.push(p.versions().display().to_string());
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    // Only what is ours: somebody may have put other things there since.
    for f in ours {
        while remove(&f).is_err() {
            if Instant::now() > end {
                held.push(f.display().to_string());
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    let _ = std::fs::remove_file(root.join("state.json"));
    let me = root.join(setup_name());
    if std::fs::remove_file(&me).is_err() {
        // A program that runs can't be deleted, but it can be moved away.
        let aside = std::env::temp_dir().join(format!("{ID}-uninstall-{}.exe", std::process::id()));
        if std::fs::rename(&me, &aside).is_ok() {
            // It goes when this program has ended.
            setup::delete_later(&aside);
        }
    }
    let _ = std::fs::remove_dir(root.join("bin"));
    let _ = std::fs::remove_dir(root);
    if let Some(l) = link() {
        let _ = std::fs::remove_file(l);
    }
    let _ = mellifer_sys::start_at_login(&root.join(program(NAME)), false);
    let _ = setup::forget(&format!(r"Software\Classes\AppUserModelId\{WINDOWS_ID}"));
    let what = || "Couldn’t take Mellifer off the list of installed apps".to_string();
    setup::forget(&uninstall_key()).doing(what)?;
    let mut says = Vec::new();
    if !held.is_empty() {
        says.push(format!(
            "Other programs still use {}. Close them, then delete that yourself.",
            held.join(", ")
        ));
    }
    if data {
        says.extend(crate::data::remove(home)?);
    }
    Ok((!says.is_empty()).then(|| says.join("\n\n")))
}
