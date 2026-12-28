//! `mellifer-setup`: installs, puts an update in place, goes back, uninstalls.
//! With a release's archive behind it, it is the installer people download.

// A window, not a console, when somebody double-clicks it.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::Path;
use std::process::ExitCode;

use mellifer_update::finish::{Open, Waits, Work};
use mellifer_update::{Error, NAME, Place, VERSION, place};

const HELP: &str = "\
mellifer-setup [install] [--dir <folder>] [--no-open] [--quiet]
mellifer-setup uninstall [--delete-data] [--quiet]

Used by Mellifer itself:
mellifer-setup change --to <version> [--app <pid>] [--open|--away]
mellifer-setup recover [--open|--away]
";

struct Args(Vec<String>);

impl Args {
    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|a| a == name)
    }

    fn after(&self, name: &str) -> Option<&str> {
        let i = self.0.iter().position(|a| a == name)?;
        self.0.get(i + 1).map(String::as_str)
    }

    fn open(&self) -> Open {
        match (self.has("--away"), self.has("--open")) {
            (true, _) => Open::Away,
            (_, true) => Open::Window,
            _ => Open::No,
        }
    }
}

/// A line for the log in the data folder, and for a terminal if there is one.
fn note(home: &Path, line: &str) {
    use std::io::Write;
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let log = home.join("mellifer-update.log");
    if let Ok(mut f) = std::fs::File::options().create(true).append(true).open(log) {
        let _ = writeln!(f, "{at} {line}");
    }
    let _ = writeln!(std::io::stdout(), "{line}");
}

fn change(a: &Args, home: &Path, say: &dyn Fn(&str)) -> Result<(), Error> {
    let p = Place::here();
    // It lies in the folder of its version, whichever is current.
    p.changes().map_err(|e| Error::Failed(e.into()))?;
    let w = Work {
        place: &p,
        home,
        open: a.open(),
        app: a.after("--app").and_then(|n| n.parse().ok()),
        waits: Waits::default(),
        say,
    };
    match a.after("--to") {
        Some(v) => w.change(v),
        None => w.recover().map(|_| ()),
    }
}

#[cfg(windows)]
fn install(a: &Args, home: &Path, say: &dyn Fn(&str)) -> Result<(), Error> {
    use mellifer_update::windows as win;
    let me = std::env::current_exe().unwrap_or_default();
    let root = a.after("--dir").map_or_else(win::usual_place, |d| {
        std::path::absolute(d).unwrap_or(d.into())
    });
    let r = win::install(&me, &root, home, !a.has("--no-open"), say);
    if let Err(e) = &r
        && !a.has("--quiet")
    {
        mellifer_sys::setup::say(NAME, &e.to_string(), true);
    }
    r
}

#[cfg(windows)]
fn uninstall(a: &Args, home: &Path, say: &dyn Fn(&str)) -> Result<(), Error> {
    use mellifer_sys::setup;
    use mellifer_update::windows as win;
    // It lies in the folder it takes away.
    let me = std::env::current_exe().unwrap_or_default();
    let root = me
        .parent()
        .filter(|d| d.join("state.json").is_file())
        .map_or_else(win::usual_place, Path::to_path_buf);
    let mut data = a.has("--delete-data");
    if !a.has("--quiet") {
        let text = format!(
            "{NAME} will be removed. Agents that are working are stopped.\n\n\
             Keep your chats and settings?\n\n\
             Yes: they stay in {}, for when you install it again.\n\
             No: they are deleted for good, with work of crews that isn’t merged yet. Your \
             projects stay as they are.",
            mellifer_sys::tilde(home)
        );
        let Some(keep) = setup::choose(&format!("Uninstall {NAME}"), &text) else {
            return Ok(());
        };
        data = !keep;
        if data && !setup::yes(NAME, "Delete all chats and settings? This can’t be undone.") {
            return Ok(());
        }
    }
    let r = win::uninstall(&root, home, data, say);
    if !a.has("--quiet") {
        match &r {
            Ok(None) => setup::say(NAME, &format!("{NAME} was removed."), false),
            Ok(Some(more)) => setup::say(NAME, &format!("{NAME} was removed.\n\n{more}"), false),
            Err(e) => setup::say(NAME, &e.to_string(), true),
        }
    }
    r.map(|more| println!("{}", more.unwrap_or_default()))
}

#[cfg(target_os = "linux")]
fn install(a: &Args, home: &Path, say: &dyn Fn(&str)) -> Result<(), Error> {
    use mellifer_update::linux;
    let me = std::env::current_exe().unwrap_or_default();
    let from = me.parent().unwrap_or(Path::new("."));
    let root = a.after("--dir").map_or_else(linux::usual_place, |d| {
        std::path::absolute(d).unwrap_or(d.into())
    });
    linux::install(from, &root, home, say)?;
    let command = mellifer_update::ID;
    say(&format!(
        "{NAME} {VERSION} is installed. Try: {command} status"
    ));
    Ok(())
}

#[cfg(target_os = "linux")]
fn uninstall(a: &Args, home: &Path, _: &dyn Fn(&str)) -> Result<(), Error> {
    use mellifer_update::linux;
    use std::io::Write;
    let root = match Place::here() {
        p if p.kind == place::Kind::Versions => p.root,
        _ => linux::usual_place(),
    };
    let mut data = a.has("--delete-data");
    if !data && !a.has("--quiet") {
        print!(
            "Keep your chats and settings in {}? [Y/n] ",
            mellifer_sys::tilde(home)
        );
        let _ = std::io::stdout().flush();
        let mut said = String::new();
        let _ = std::io::stdin().read_line(&mut said);
        data = said.trim().eq_ignore_ascii_case("n");
    }
    let more = linux::uninstall(&root, home, data)?;
    println!("{NAME} was removed. {}", more.unwrap_or_default());
    Ok(())
}

#[cfg(target_os = "macos")]
fn install(_: &Args, _: &Path, _: &dyn Fn(&str)) -> Result<(), Error> {
    let why = "Drag Mellifer to the Applications folder to install it";
    Err(Error::Failed(why.into()))
}

#[cfg(target_os = "macos")]
fn uninstall(_: &Args, _: &Path, _: &dyn Fn(&str)) -> Result<(), Error> {
    let why = "Quit Mellifer and drag it to the Trash. Your chats are in ~/.mellifer";
    Err(Error::Failed(why.into()))
}

fn main() -> ExitCode {
    #[cfg(windows)]
    mellifer_sys::setup::only_system_libraries();
    let a = Args(std::env::args().skip(1).collect());
    let home = mellifer_protocol::home_dir();
    let mut gone = false;
    let r = match a.0.first().map(String::as_str) {
        Some("--help" | "-h" | "help") => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Some("--version") => {
            println!("{NAME} {VERSION} ({})", place::MARK);
            return ExitCode::SUCCESS;
        }
        Some("uninstall") => {
            gone = true;
            uninstall(&a, &home, &|l| note(&home, l))
        }
        Some("change" | "recover") => change(&a, &home, &|l| note(&home, l)),
        _ => {
            let _ = std::fs::create_dir_all(&home);
            install(&a, &home, &|l| note(&home, l))
        }
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if !gone || home.is_dir() {
                note(&home, &format!("failed: {e}"));
            }
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
