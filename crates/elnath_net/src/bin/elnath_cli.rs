//! Offline Argus operator. No network, desktop or save session is started.
use elnath_sim::inspect::{MAX_PLAN_BYTES, PlaytestPlan};
use std::{
    env,
    fs::File,
    io::{self, Read, Write},
    path::Path,
    process::ExitCode,
};

const USAGE: &str = "\
Usage: elnath_cli (--inspect-builtin | --inspect-playtest PLAN.json) [--out REPORT.json]
       elnath_cli --help | --version";

/// Printed after `USAGE` by `--help`.
const OPTIONS: &str = "\
Replays a playtest plan twice offline and reports it as JSON.

  --inspect-builtin             Run the built-in seed 42 plan
  --inspect-playtest PLAN.json  Run this plan
  --out REPORT.json             Write to this new file instead of stdout; must come last
  -h, --help                    Print this help and exit
  -V, --version                 Print the version and exit";

fn read_plan(path: &Path) -> Result<PlaytestPlan, Box<dyn std::error::Error>> {
    if !path.is_file() {
        return Err("Expected a regular plan file".into());
    }
    decode_plan(File::open(path)?)
}

fn decode_plan(reader: impl Read) -> Result<PlaytestPlan, Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_PLAN_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(PlaytestPlan::parse(&bytes)?)
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if let Some(flag) = args.first() {
        if flag == "--help" || flag == "-h" {
            println!("{USAGE}\n\n{OPTIONS}");
            return Ok(ExitCode::SUCCESS);
        }
        if flag == "--version" || flag == "-V" {
            println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
            return Ok(ExitCode::SUCCESS);
        }
    }
    let (command, out) = match args.as_slice() {
        [command @ .., flag, path] if flag == "--out" => (command, Some(path)),
        other => (other, None),
    };
    let plan = match command {
        [flag] if flag == "--inspect-builtin" => PlaytestPlan::builtin(),
        [flag, path] if flag == "--inspect-playtest" => read_plan(Path::new(path))?,
        _ => {
            eprintln!("error: unknown, missing or conflicting arguments\n\n{USAGE}");
            return Ok(ExitCode::FAILURE);
        }
    };
    let report = plan.run_playtest(elnath_worldgen::generate)?;
    let mut bytes = serde_json::to_vec(&report)?;
    bytes.push(b'\n');
    if let Some(path) = out {
        File::create_new(path)?.write_all(&bytes)?;
    } else {
        io::stdout().lock().write_all(&bytes)?;
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_input_cannot_be_truncated_into_a_valid_plan() {
        let mut bytes = br#"{"seed":8,"max_ticks":3,"steps":[]}"#.to_vec();
        bytes.resize(MAX_PLAN_BYTES, b' ');
        assert!(decode_plan(bytes.as_slice()).is_ok());
        bytes.extend_from_slice(b"  ");
        let mut reader = bytes.as_slice();
        assert!(decode_plan(&mut reader).is_err());
        assert_eq!(reader.len(), 1);
    }
}
