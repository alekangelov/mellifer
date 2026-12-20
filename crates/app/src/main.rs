//! Mellifer desktop app

fn main() {
    println!("mellifer-app {}", env!("CARGO_PKG_VERSION"));
}

#[cfg(test)]
mod tests {
    #[test]
    fn crate_builds() {}
}
