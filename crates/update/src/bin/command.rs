//! `bin\mellifer.exe` beside the versions: `mellifer` of the one that is
//! current, for a terminal.

fn main() {
    #[cfg(windows)]
    {
        use mellifer_update::place::{Place, program};
        let me = std::env::current_exe().unwrap_or_default();
        let root = me.ancestors().nth(2).unwrap_or(&me);
        let p = Place::at(root);
        let s = p.state();
        // In the middle of a change, the one that is known to work.
        let v = s.pending.map_or(s.current, |p| p.from);
        mellifer_sys::leave_ctrl_c();
        // The child gets its own copies. With the originals too, a service it
        // starts would keep the pipe of a script open for as long as it runs.
        mellifer_sys::no_inherited_stdio();
        let r = std::process::Command::new(p.programs_of(&v).join(program("mellifer")))
            .args(std::env::args_os().skip(1))
            .status();
        match r {
            Ok(s) => std::process::exit(s.code().unwrap_or(1)),
            Err(e) => {
                eprintln!("mellifer: {e}");
                std::process::exit(1);
            }
        }
    }
}
