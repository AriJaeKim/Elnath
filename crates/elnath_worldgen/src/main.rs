use elnath_core::RegionId;
use elnath_worldgen::{NavBake, generate};
use std::io::{self, Write};

fn parse_args(
    mut args: impl Iterator<Item = String>,
) -> Result<(bool, RegionId), Box<dyn std::error::Error>> {
    let first = args
        .next()
        .ok_or("usage: elnath_worldgen [--nav] SEED [X Z]")?;
    let nav = first == "--nav";
    let seed = if nav {
        args.next()
            .ok_or("usage: elnath_worldgen --nav SEED [X Z]")?
    } else {
        first
    };
    let x = args.next();
    let z = args.next();
    // The original bundle command also accepts SEED X, defaulting Z to zero.
    if nav && x.is_some() && z.is_none() {
        return Err("expected both X and Z".into());
    }
    let id = RegionId {
        seed: seed.parse()?,
        x: x.map(|s| s.parse()).transpose()?.unwrap_or(0),
        z: z.map(|s| s.parse()).transpose()?.unwrap_or(0),
    };
    if args.next().is_some() {
        return Err("too many arguments".into());
    }
    Ok((nav, id))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (nav, id) = parse_args(std::env::args().skip(1))?;
    let bundle = generate(id)?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    if nav {
        let bake = NavBake::bake(&bundle)?;
        NavBake::verify(&bake)?;
        serde_json::to_writer(&mut out, &bake)?;
    } else {
        serde_json::to_writer(&mut out, &bundle)?;
    }
    writeln!(out)?;
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_and_legacy_coordinates() {
        for (args, nav, x, z) in [
            ("42", false, 0, 0),
            ("42 -2", false, -2, 0),
            ("42 -2 3", false, -2, 3),
            ("--nav 42", true, 0, 0),
            ("--nav 42 3 -2", true, 3, -2),
        ] {
            assert_eq!(
                parse_args(args.split_whitespace().map(String::from)).unwrap(),
                (nav, RegionId { seed: 42, x, z })
            );
        }
    }

    #[test]
    fn rejects_invalid_arguments() {
        for args in [
            "",
            "--nav",
            "--nav 42 1",
            "--nav --nav 42",
            "-1",
            "--nav -1",
            "--bad 1",
            "42 --nav",
            "--nav 42 x 0",
            "--nav 42 0 2147483648",
            "42 1 2 3",
            "--nav 42 1 2 3",
        ] {
            assert!(
                parse_args(args.split_whitespace().map(String::from)).is_err(),
                "{args}"
            );
        }
    }
}
