//! Opt-in real renderer check. Keep the report and captures in the system temp directory.
use elnath_core::RegionId;
use elnath_sim::{RegionIntent, Simulation};
use std::{collections::HashSet, fs, path::Path, process::Command, time::SystemTime};

#[test]
#[ignore = "requires Vulkan, a desktop session and the bundled VRM"]
fn hidden_suite_matches_solo_replay() {
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("elnath-qa-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    println!("QA artifacts in {}", dir.display());
    let status = Command::new(env!("CARGO_BIN_EXE_elnath_client"))
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .arg("--qa-suite")
        .arg(&dir)
        .status()
        .unwrap();
    assert!(status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("qa_report.json")).unwrap()).unwrap();

    // Replay the two holds independently with no renderer or wall time.
    let bundle = elnath_worldgen::generate(RegionId {
        seed: 42,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    for tick in 0..180 {
        sim.step(&[match tick {
            0..60 | 105..165 => RegionIntent::Gather,
            _ => RegionIntent::Move([0; 3]),
        }])
        .unwrap();
    }
    assert_eq!(report["tick"], sim.tick());
    assert_eq!(report["world_clock"], serde_json::json!(sim.clock()));
    assert_eq!(report["replay_digest"], sim.digest().unwrap());
    assert_eq!(report["avatar_path"], "assets/avatars/traveler-layered.vrm");
    for value in report["scene"].as_object().unwrap().values() {
        assert!(value.as_u64().unwrap() > 0);
    }
    let shots = report["shots"].as_array().unwrap();
    assert_eq!(shots.len(), 12);
    let mut images = HashSet::new();
    for light in ["Dawn-Breeze", "Midday-Clear", "Dusk-Rain"] {
        for view in ["front", "three-quarter", "back-side", "plaza"] {
            let file = format!("elnath-qa-{light}-{view}.png");
            let shot = shots.iter().find(|shot| shot["path"] == file).unwrap();
            assert!(shot["mean_luminance"].as_f64().unwrap() > 1.);
            assert!(shot["luminance_variance"].as_f64().unwrap() > 1.);
            let frame = image::open(dir.join(file)).unwrap().into_rgb8();
            assert_eq!(frame.dimensions(), (1280, 720));
            assert!(
                images.insert(frame.into_raw()),
                "duplicate frame for {light} {view}"
            );
        }
    }
}
