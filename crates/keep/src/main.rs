//! `mellifer-box`: runs on the box. See the library.

#[cfg(unix)]
fn main() {
    std::process::exit(mellifer_keep::held::main());
}

#[cfg(not(unix))]
fn main() {
    eprintln!("mellifer-box runs on the box");
    std::process::exit(2);
}
