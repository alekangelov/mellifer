//! Call melliferd by hand: one `method {params}` per line on stdin, each
//! answer on a line of its own. `MELLIFER_HOME` picks the daemon.

use std::io::BufRead;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut client = mellifer_protocol::Client::connect_default()?;
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let (method, params) = line.split_once(' ').unwrap_or((&line, "{}"));
        let params: serde_json::Value = serde_json::from_str(params)?;
        match client.call::<_, serde_json::Value>(method, params) {
            Ok(v) => println!("{v}"),
            Err(e) => println!("{}", serde_json::json!({"error": e.to_string()})),
        }
    }
    Ok(())
}
