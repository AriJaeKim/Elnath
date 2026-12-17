use elnath_core::RegionId;
use std::io::{self, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let id = RegionId {
        seed: args
            .next()
            .ok_or("usage: elnath_worldgen SEED [X Z]")?
            .parse()?,
        x: args.next().map(|s| s.parse()).transpose()?.unwrap_or(0),
        z: args.next().map(|s| s.parse()).transpose()?.unwrap_or(0),
    };
    if args.next().is_some() {
        return Err("too many arguments".into());
    }
    let mut out = io::BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut out, &elnath_worldgen::generate(id)?)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}
