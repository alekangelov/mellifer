//! melliferd: scheduler, crews, check-ins, socket server

fn main() {
    println!("melliferd {}", env!("CARGO_PKG_VERSION"));
}

#[cfg(test)]
mod tests {
    #[test]
    fn crate_builds() {}
}
