//! Offline Argus operator. No network, desktop or save session is started.
use elnath_sim::inspect::{MAX_PLAN_BYTES, PlaytestPlan};
use std::{
    env,
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

const USAGE: &str =
    "usage: elnath_cli (--inspect-builtin | --inspect-playtest PLAN.json) [--out REPORT.json]";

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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let (command, out) = match args.as_slice() {
        [command @ .., flag, path] if flag == "--out" => (command, Some(path)),
        other => (other, None),
    };
    let plan = match command {
        [flag] if flag == "--inspect-builtin" => PlaytestPlan::builtin(),
        [flag, path] if flag == "--inspect-playtest" => read_plan(Path::new(path))?,
        _ => return Err(USAGE.into()),
    };
    let report = plan.run_playtest(elnath_worldgen::generate)?;
    let mut bytes = serde_json::to_vec(&report)?;
    bytes.push(b'\n');
    if let Some(path) = out {
        File::create_new(path)?.write_all(&bytes)?;
    } else {
        io::stdout().lock().write_all(&bytes)?;
    }
    Ok(())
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
