//! Keep the stock input script independent of the Bevy presentation schedule.
use elnath_sim::{Atlas, MM_PER_TICK, RegionIntent};
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn client() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_elnath_client"));
    command.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    command
}

#[test]
fn motion_capture_rejects_git_outputs_substitution_and_mixed_modes() {
    for (args, expected) in [
        (
            &["--motion-qa", env!("CARGO_MANIFEST_DIR")][..],
            "outside Git",
        ),
        (
            &["--motion-qa", "out", "--avatar", "absent.vrm"],
            "requires the requested avatar",
        ),
    ] {
        let output = client().args(args).output().unwrap();
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{args:?}"
        );
    }
    for args in [
        &["--motion-qa", "out", "--connect", "127.0.0.1:5000"][..],
        &["--motion-qa", "out", "--save", "test.save"],
        &["--motion-qa", "out", "--smoke", "out"],
        &["--expect-inventory", "2:0:0"],
        &["--motion-qa", "out", "--expect-inventory", "2:0"],
        &["--motion-qa", "out", "--expect-inventory", "2:0:0:1"],
        &["--motion-qa", "out", "--expect-inventory", "2:-1:0"],
        &[
            "--motion-qa",
            "out",
            "--expect-inventory",
            "2:0:0",
            "--expect-inventory",
            "2:0:0",
        ],
        &["--secondary", "xpbd"],
        &["--secondary", "stock", "--secondary", "stock"],
    ] {
        let output = client().args(args).output().unwrap();
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("Usage:"),
            "{args:?}"
        );
    }
}

fn intent(tick: u64) -> RegionIntent {
    let step = MM_PER_TICK as i16;
    RegionIntent::Move(match tick {
        240..270 | 432..444 => [0, 0, -step],
        270..300 | 444..456 => [0, 0, step],
        420..432 => [step, 0, 0],
        456..468 => [-step, 0, 0],
        600 => [0, step, 0],
        _ => [0; 3],
    })
}

#[test]
fn stock_script_replays_across_jump_checkpoint() {
    let mut atlas = Atlas::new(42, 1, elnath_worldgen::generate).unwrap();
    for tick in 0..601 {
        atlas.step(&[intent(tick)]).unwrap();
    }
    let mut restored = Atlas::restore(elnath_worldgen::generate, &atlas.save().unwrap()).unwrap();
    for tick in 601..1320 {
        atlas.step(&[intent(tick)]).unwrap();
        restored.step(&[intent(tick)]).unwrap();
    }
    assert_eq!(atlas.save().unwrap(), restored.save().unwrap());
}

fn fresh_dir() -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "elnath-stock-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

#[test]
#[ignore = "requires Vulkan and a desktop session"]
fn hidden_stock_matches_each_solo_tick() {
    let out = fresh_dir();
    println!("Motion evidence in {}", out.display());
    assert!(
        client()
            .arg("--motion-qa")
            .arg(&out)
            .status()
            .unwrap()
            .success()
    );
    let report: Value =
        serde_json::from_slice(&fs::read(out.join("motion_report.json")).unwrap()).unwrap();
    assert_eq!(report["backend"], "Vulkan");
    assert_eq!(report["secondary"], "stock");
    assert_eq!(report["skipped_ticks"], 0);
    assert!(report.get("dropped_frames").is_none());
    assert!(report["expected_inventory"].is_null());
    assert_eq!(
        report["build_dirty"],
        option_env!("ELNATH_BUILD_DIRTY") == Some("true")
    );
    assert_eq!(
        report["build_sha"].as_str(),
        option_env!("ELNATH_BUILD_SHA")
    );
    assert_eq!(report["avatar_sha256"].as_str().unwrap().len(), 64);
    assert!(report.get("avatar_path").is_none());
    let inventory = &report["inventory"];
    assert_eq!(inventory["paths"], serde_json::json!([[19, 20], [21, 22]]));
    assert_eq!(inventory["stock_roots"], 2);
    assert_eq!(inventory["colliders"], 0);
    assert!(
        inventory["diagnostics"]
            .as_object()
            .unwrap()
            .values()
            .all(|v| v == 0)
    );
    assert_eq!(report["png_sha256"].as_object().unwrap().len(), 3);
    let samples = report["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 1200);
    assert_ne!(samples[0]["joints_m"], samples[130]["joints_m"]);
    let mut atlas = Atlas::new(42, 1, elnath_worldgen::generate).unwrap();
    for tick in 0..1320 {
        atlas.step(&[intent(tick)]).unwrap();
        if tick >= 120 {
            let sample = &samples[(tick - 120) as usize];
            assert_eq!(sample["tick"], tick + 1);
            assert_eq!(
                sample["replay_digest"],
                atlas.region([0, 0]).unwrap().digest().unwrap(),
                "tick {}",
                tick + 1
            );
        }
    }
    assert_eq!(report["atlas_digest"], atlas.digest().unwrap());
}

#[test]
#[ignore = "requires Vulkan and a desktop session"]
fn wrong_inventory_rejects_a_valid_avatar_before_capture() {
    let out = fresh_dir();
    assert!(
        !client()
            .args(["--expect-inventory", "2:0:1", "--motion-qa"])
            .arg(&out)
            .status()
            .unwrap()
            .success()
    );
    let report: Value =
        serde_json::from_slice(&fs::read(out.join("motion_report.json")).unwrap()).unwrap();
    assert_eq!(report["expected_inventory"], serde_json::json!([2, 0, 1]));
    assert_eq!(report["inventory"]["collider_groups"], 0);
    assert_eq!(report["failure"], "spring inventory mismatch");
    assert_eq!(report["samples"], serde_json::json!([]));
    assert_eq!(report["tick"], 0);
}

#[test]
#[ignore = "requires Vulkan and a desktop session"]
fn importer_skips_a_missing_group_but_motion_qa_rejects_it() {
    let dir = fresh_dir();
    fs::create_dir(&dir).unwrap();
    // Change only the JSON chunk of the public GLB. Keep the original BIN chunk.
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/avatars/traveler-layered.vrm");
    let mut glb = fs::read(path).unwrap();
    let end = 20 + u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let mut doc: Value = serde_json::from_slice(&glb[20..end]).unwrap();
    let spring = &mut doc["extensions"]["VRMC_springBone"];
    spring["colliders"] = serde_json::json!([
        {"node":0,"shape":{"sphere":{}}},
        {"node":0,"shape":{"capsule":{}}}
    ]);
    spring["colliderGroups"] = serde_json::json!([{"colliders":[1,0]}]);
    spring["springs"][0]["colliderGroups"] = serde_json::json!([0, 1]);
    let mut json = serde_json::to_vec(&doc).unwrap();
    json.resize(json.len().next_multiple_of(4), b' ');
    glb[12..16].copy_from_slice(&(json.len() as u32).to_le_bytes());
    glb.splice(20..end, json);
    let size = glb.len() as u32;
    glb[8..12].copy_from_slice(&size.to_le_bytes());
    let avatar = dir.join("missing-group.vrm");
    fs::write(&avatar, glb).unwrap();
    let out = dir.join("capture");
    assert!(
        !client()
            .args(["--secondary", "stock", "--avatar"])
            .arg(avatar)
            .arg("--motion-qa")
            .arg(&out)
            .status()
            .unwrap()
            .success()
    );
    let report: Value =
        serde_json::from_slice(&fs::read(out.join("motion_report.json")).unwrap()).unwrap();
    assert!(report["failure"].is_string());
    let inventory = &report["inventory"];
    assert_eq!(inventory["colliders"], 2);
    assert_eq!(inventory["diagnostics"]["invalid_groups"], 1);
    assert_eq!(inventory["diagnostics"]["stock_mismatches"], 0);
    assert_eq!(report["samples"], serde_json::json!([]));
}
