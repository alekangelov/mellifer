//! Ask a running daemon something: `call session.events '{"id":1}'`.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let method = args.next().ok_or("usage: call <method> [json]")?;
    let params: serde_json::Value = match args.next() {
        Some(s) => serde_json::from_str(&s)?,
        None => serde_json::Value::Null,
    };
    let r: serde_json::Value =
        mellifer_protocol::Client::connect_default()?.call(&method, params)?;
    println!("{r}");
    Ok(())
}
