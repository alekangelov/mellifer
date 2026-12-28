//! `Mellifer.exe` beside the versions: starts the app of the one that is
//! current, with everything it was told. If a change of versions was cut off,
//! the one from before is brought back first.

#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    #[cfg(windows)]
    windows::main();
}

#[cfg(windows)]
mod windows {
    use std::process::Command;
    use std::time::{Duration, Instant};

    use mellifer_update::place::{Place, program};
    use mellifer_update::{NAME, finish};

    pub fn main() {
        let me = std::env::current_exe().unwrap_or_default();
        let p = Place::at(me.parent().unwrap_or(&me));
        // An update that is being put in place starts the app itself.
        let end = Instant::now() + Duration::from_secs(90);
        while finish::at_work(&p) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(100));
        }
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        let s = p.state();
        let mut c;
        let recoverer = finish::recoverer(&p);
        if let Some(setup) = recoverer {
            let away = args.iter().any(|a| a == "--away");
            c = Command::new(setup);
            c.args(["recover", if away { "--away" } else { "--open" }]);
        } else {
            // Files can be lost, to a virus scanner for one.
            let before = s.previous.iter().map(|o| &o.version);
            let app = [&s.current]
                .into_iter()
                .chain(before)
                .map(|v| p.programs_of(v).join(program("mellifer-app")))
                .find(|a| a.is_file());
            let Some(app) = app else {
                let why = format!(
                    "Some of {NAME}’s files are missing. Download it again and install it over \
                     this one. Your chats are not affected."
                );
                return mellifer_sys::setup::say(NAME, &why, true);
            };
            c = Command::new(app);
            c.args(args);
        }
        if let Err(e) = c.spawn() {
            mellifer_sys::setup::say(NAME, &format!("{NAME} can’t be started: {e}"), true);
        }
    }
}
