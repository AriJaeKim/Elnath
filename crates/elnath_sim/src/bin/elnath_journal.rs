//! Record or verify a tick-zero session without starting a client or server.
use elnath_sim::{RegionIntent, SessionJournal, TICKS_PER_SECOND};
use elnath_worldgen::generate;
use std::{env, io, path::Path, process::ExitCode};

fn run() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let usage = || io::Error::other("usage: elnath_journal (record-sample|verify) FILE");
    let command = args.next().ok_or_else(usage)?;
    let path = args.next().ok_or_else(usage)?;
    if args.next().is_some() {
        return Err(usage());
    }
    let session = match command.to_str() {
        Some("record-sample") => {
            let mut sample = SessionJournal::new_atlas(8, 2, generate)?;
            for _ in 0..TICKS_PER_SECOND {
                sample.step(&[RegionIntent::Gather, RegionIntent::Move([50, 0, 0])])?;
            }
            sample.step(&[])?;
            sample.save(Path::new(&path))?;
            sample
        }
        Some("verify") => SessionJournal::load_verified(Path::new(&path), generate)?,
        _ => return Err(usage()),
    };
    println!("tick={} digest={}", session.tick(), session.digest()?);
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("elnath_journal: {error}");
            ExitCode::FAILURE
        }
    }
}
