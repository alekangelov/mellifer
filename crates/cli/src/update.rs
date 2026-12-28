//! `mellifer update`: what the app does on its settings page, for a terminal.

use std::io::{IsTerminal, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;

use mellifer_protocol::{Busy, Client, method};
use mellifer_update::place::{Place, program};
use mellifer_update::{Error, NAME, VERSION, fetch};

use crate::{Res, confirm};

/// Whoever is at work is stopped for a moment.
fn say_who_goes_on() {
    let Ok(mut c) = Client::connect_default() else {
        return;
    };
    let busy: Busy = c.call(method::BUSY, ()).unwrap_or_default();
    let n = busy.chats + busy.tasks;
    if n > 0 {
        println!("{n} at work: stopped for a few seconds, then they go on.");
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// A change of versions was cut off, by a power cut for one: end it before
/// anything talks to a service. Goes on as the version that is current then.
pub fn settle() -> Res<()> {
    let p = Place::here();
    if !mellifer_update::finish::cut_off(&p) {
        return Ok(());
    }
    let Some(setup) = mellifer_update::finish::recoverer(&p) else {
        return Ok(());
    };
    eprintln!("An update was cut off. Putting it right…");
    let mut c = Command::new(setup);
    c.arg("recover").stdin(Stdio::null());
    mellifer_sys::no_inherited_stdio();
    let out = mellifer_sys::quiet(&mut c).output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().into());
    }
    let now = p.state().current;
    let other = p.programs_of(&now).join(program("mellifer"));
    if now != VERSION && other.is_file() {
        let mut c = Command::new(other);
        let done = c.args(std::env::args_os().skip(1)).status()?;
        std::process::exit(done.code().unwrap_or(1));
    }
    Ok(())
}

fn change(p: &Place, to: &str) -> Res<()> {
    #[cfg(windows)]
    let open =
        mellifer_sys::app_listens(&mellifer_update::app_name(&mellifer_protocol::home_dir()));
    #[cfg(not(windows))]
    let open = false;
    say_who_goes_on();
    if open {
        println!(
            "{NAME} closes and opens again. Terminals open in it are closed, with what runs in them."
        );
    }
    let now = p.programs_of(&p.state().current);
    let mut c = Command::new(now.join(program("mellifer-setup")));
    c.args(["change", "--to", to]).stdin(Stdio::null());
    if open {
        c.arg("--open");
    }
    // Else the service that comes up keeps our caller's pipe open.
    mellifer_sys::no_inherited_stdio();
    let out = mellifer_sys::quiet(&mut c).output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().into());
    }
    println!("{NAME} {to} is installed.");
    Ok(())
}

pub fn run(check: bool, back: bool, yes: bool) -> Res<()> {
    let p = Place::here();
    if back {
        p.changes()?;
        let s = p.state();
        let old = s.previous.ok_or("There is no version to go back to.")?;
        if old.copy.is_some()
            && !confirm(
                &format!(
                    "{} can't read chats of {VERSION}. You get them as they were before the \
                     update; what came since is kept in a file, but not shown. Schedules, your \
                     phone and messages to you are off until you switch them on again. Go back?",
                    old.version
                ),
                yes,
            )?
        {
            return Ok(());
        }
        return change(&p, &old.version);
    }
    if !fetch::able() {
        return Err("this build has no key to check updates with, so it doesn't look".into());
    }
    let n = match fetch::latest() {
        Err(Error::NoRelease) => {
            println!("There is no release yet.");
            return Ok(());
        }
        n => n?,
    };
    if !fetch::wanted(&n, VERSION) && mellifer_update::note::stale(n.made, n.until, 0, unix_now()) {
        println!(
            "No newer version found, but the list of versions should have been renewed by now. If \
             the date of this computer is right, look at {}",
            mellifer_update::SITE
        );
        return Ok(());
    }
    if !fetch::wanted(&n, VERSION) {
        println!("You have the newest version, {VERSION}.");
        return Ok(());
    }
    println!("{} is there. You have {VERSION}.", n.version);
    if check {
        return Ok(());
    }
    p.changes()?;
    let size = n.files.get(mellifer_update::TARGET).map_or(0, |f| f.size);
    let shown = std::cell::Cell::new(u64::MAX);
    let screen = std::io::stdout().is_terminal();
    let at = |have: u64| {
        if screen && shown.replace(have >> 20) != have >> 20 {
            print!("\r{} of {} MB", have >> 20, (size >> 20).max(1));
            let _ = std::io::stdout().flush();
        }
    };
    let r = fetch::get(&p, &n, &at, &AtomicBool::new(false));
    if shown.get() != u64::MAX {
        println!();
    }
    r?;
    change(&p, &n.version)
}
