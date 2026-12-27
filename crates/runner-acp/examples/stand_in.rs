//! The tests' agent as a program of its own, for trying things by hand:
//! add its path as one of your own agents.

#[path = "../tests/stand_in/mod.rs"]
mod stand_in;

fn main() {
    stand_in::main();
}
