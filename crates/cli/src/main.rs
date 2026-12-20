//! The mellifer command

fn main() {
    println!("mellifer {}", env!("CARGO_PKG_VERSION"));
}

#[cfg(test)]
mod tests {
    #[test]
    fn crate_builds() {}
}
