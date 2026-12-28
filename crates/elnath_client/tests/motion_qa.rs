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
        &["--secondary", "unknown"],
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

const SCRIPT_TICKS: u64 = 1320;
const JUMP_CHECKPOINT: u64 = 601;

fn shipped_atlas() -> Atlas {
    let atlas = elnath_net::load_atlas(None, 42, 1).unwrap();
    assert_eq!(atlas.living_rev(), 1);
    atlas
}

#[test]
fn stock_script_replays_across_jump_checkpoint() {
    check_jump_replay(shipped_atlas);
}

#[test]
fn legacy_rev_zero_replays_across_jump_checkpoint() {
    check_jump_replay(|| {
        let atlas = Atlas::new(42, 1, elnath_worldgen::generate).unwrap();
        assert_eq!(atlas.living_rev(), 0);
        atlas
    });
}

fn check_jump_replay(new_atlas: impl Fn() -> Atlas) {
    let mut reference = new_atlas();
    let mut replay = new_atlas();
    for tick in 0..SCRIPT_TICKS {
        let inputs = [intent(tick)];
        reference.step(&inputs).unwrap();
        replay.step(&inputs).unwrap();
        if tick + 1 == JUMP_CHECKPOINT {
            replay = Atlas::restore(elnath_worldgen::generate, &replay.save().unwrap()).unwrap();
            assert_eq!(replay.living_rev(), reference.living_rev());
        }
        assert_eq!(replay.tick(), tick + 1);
        assert!(reference.visited().eq(replay.visited()));
        for at in reference.visited() {
            assert_eq!(
                reference.region(at).unwrap().digest().unwrap(),
                replay.region(at).unwrap().digest().unwrap(),
                "region {at:?} at tick {}",
                tick + 1
            );
        }
    }
    assert_eq!(reference.digest().unwrap(), replay.digest().unwrap());
    assert_eq!(reference.save().unwrap(), replay.save().unwrap());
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
    check_shipped(Rig::Yura, "stock");
}

#[test]
#[ignore = "requires Vulkan and a desktop session"]
fn hidden_xpbd_preserves_yura_lengths_and_replay() {
    check_shipped(Rig::Yura, "xpbd");
}

#[test]
#[ignore = "requires Vulkan and a desktop session"]
fn hidden_stock_keeps_the_aster_override() {
    check_shipped(Rig::Aster, "stock");
}

#[test]
#[ignore = "requires Vulkan and a desktop session"]
fn hidden_xpbd_preserves_breathing_aster_lengths_and_replay() {
    check_shipped(Rig::Aster, "xpbd");
}

const ASTER: &str = "assets/avatars/traveler-layered.vrm";

/// Yura is the default. Aster needs an explicit path.
#[derive(Clone, Copy, PartialEq)]
enum Rig {
    Yura,
    Aster,
}

fn check_shipped(rig: Rig, mode: &str) {
    let out = fresh_dir();
    println!("Motion {mode} evidence in {}", out.display());
    let mut command = client();
    if mode == "xpbd" {
        command.args(["--secondary", mode]);
    }
    if rig == Rig::Aster {
        command.args(["--avatar", ASTER]);
    }
    assert!(
        command
            .arg("--motion-qa")
            .arg(&out)
            .status()
            .unwrap()
            .success()
    );
    let report: Value =
        serde_json::from_slice(&fs::read(out.join("motion_report.json")).unwrap()).unwrap();
    assert_eq!(report["backend"], "Vulkan");
    assert_eq!(report["secondary"], mode);
    assert!(report["failure"].is_null());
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
    let (chains, colliders, groups) = match rig {
        Rig::Yura => (23, 20, 7),
        Rig::Aster => (2, 0, 0),
    };
    assert_eq!(inventory["chains"], chains);
    assert_eq!(inventory["colliders"], colliders);
    assert_eq!(inventory["collider_groups"], groups);
    let (stock, owned) = if mode == "xpbd" {
        (0, chains)
    } else {
        (chains, 0)
    };
    assert_eq!(inventory["stock_roots"], stock);
    assert_eq!(inventory["owned_roots"], owned);
    if rig == Rig::Aster {
        assert_eq!(inventory["paths"], serde_json::json!([[19, 20], [21, 22]]));
    }
    assert!(
        inventory["diagnostics"]
            .as_object()
            .unwrap()
            .values()
            .all(|v| v == 0)
    );
    assert_eq!(report["png_sha256"].as_object().unwrap().len(), 3);
    assert_eq!(report["regressions_fail_run"], true);
    assert_eq!(
        report["tune_angles_deg"],
        serde_json::json!([-60, -30, 30, 60])
    );
    assert_eq!(report["holdout_angles_deg"], serde_json::json!([-45, 45]));
    assert_eq!(report["tune_pass"], true);
    assert_eq!(report["holdout_pass"], true);
    let angles = report["angles"].as_array().unwrap();
    assert_eq!(angles.len(), 6);
    for angle in angles {
        let png = angle["png"].as_str().unwrap();
        assert!(out.join(png).is_file(), "{png}");
        assert_eq!(angle["framing"]["passed"], true);
        assert!(angle["scalp"]["visible_vertices"].as_u64().unwrap() > 0);
        println!("{angle}");
    }
    assert_eq!(report["joint_continuity_pass"], true);
    for (clip, frames) in [("session", 1200), ("heading", 1200), ("idle_loop", 192)] {
        assert_eq!(report["joint_continuity"][clip]["frames"], frames);
    }
    println!("{}", report["joint_continuity"]);
    let samples = report["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 1200);
    assert_ne!(samples[0]["joints_m"], samples[130]["joints_m"]);
    let mut atlas = shipped_atlas();
    for tick in 0..SCRIPT_TICKS {
        atlas.step(&[intent(tick)]).unwrap();
        if tick >= 120 {
            let sample = &samples[(tick - 120) as usize];
            if mode == "xpbd" {
                assert_eq!(sample["solver"]["invalid"], false);
                assert!(sample["solver"]["max_length_error_mm"].as_f64().unwrap() <= 0.5);
            }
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
fn failed_readback_flushes_partial_motion_report() {
    let out = fresh_dir();
    let mut child = client().arg("--motion-qa").arg(&out).spawn().unwrap();
    let report = out.join("motion_report.json");
    // Once QA reserves the empty directory, block the first PNG write.
    while !report.exists() {
        assert!(
            child.try_wait().unwrap().is_none(),
            "missing startup report"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    fs::create_dir(out.join("motion-0.png")).unwrap();
    assert!(!child.wait().unwrap().success());
    let data: Value = serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
    assert_eq!(data["failure"], "Motion readback failed");
    assert!(!data["samples"].as_array().unwrap().is_empty());
    assert_eq!(data["inventory"]["chains"], 23);
}

#[test]
#[ignore = "requires Vulkan and a desktop session"]
fn wrong_inventory_rejects_a_valid_avatar_before_capture() {
    let out = fresh_dir();
    assert!(
        !client()
            .args(["--expect-inventory", "23:20:8", "--motion-qa"])
            .arg(&out)
            .status()
            .unwrap()
            .success()
    );
    let report: Value =
        serde_json::from_slice(&fs::read(out.join("motion_report.json")).unwrap()).unwrap();
    assert_eq!(report["expected_inventory"], serde_json::json!([23, 20, 8]));
    assert_eq!(report["inventory"]["collider_groups"], 7);
    assert_eq!(report["failure"], "spring inventory mismatch");
    assert_eq!(report["samples"], serde_json::json!([]));
    assert_eq!(report["tick"], 0);
}

fn modified_traveler(dir: &Path, edit: impl FnOnce(&mut Value)) -> std::path::PathBuf {
    fs::create_dir(dir).unwrap();
    // Change only the JSON chunk of the public GLB. Keep the original BIN chunk.
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/avatars/traveler-layered.vrm");
    let mut glb = fs::read(path).unwrap();
    let end = 20 + u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let mut doc: Value = serde_json::from_slice(&glb[20..end]).unwrap();
    edit(&mut doc["extensions"]["VRMC_springBone"]);
    let mut json = serde_json::to_vec(&doc).unwrap();
    json.resize(json.len().next_multiple_of(4), b' ');
    glb[12..16].copy_from_slice(&(json.len() as u32).to_le_bytes());
    glb.splice(20..end, json);
    let size = glb.len() as u32;
    glb[8..12].copy_from_slice(&size.to_le_bytes());
    let avatar = dir.join("test.vrm");
    fs::write(&avatar, glb).unwrap();
    avatar
}

#[test]
#[ignore = "requires Vulkan and a desktop session"]
fn importer_skips_a_missing_group_but_motion_qa_rejects_it() {
    let dir = fresh_dir();
    let avatar = modified_traveler(&dir, |spring| {
        spring["colliders"] = serde_json::json!([
            {"node":0,"shape":{"sphere":{}}},
            {"node":0,"shape":{"capsule":{}}}
        ]);
        spring["colliderGroups"] = serde_json::json!([{"colliders":[1,0]}]);
        spring["springs"][0]["colliderGroups"] = serde_json::json!([0, 1]);
    });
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

#[test]
#[ignore = "requires Vulkan and a desktop session"]
fn capsule_moves_the_presented_ribbon_without_changing_replay() {
    let dir = fresh_dir();
    println!("Capsule evidence in {}", dir.display());
    let avatar = modified_traveler(&dir, |spring| {
        // In head space the ribbon ends at (0,-0.30,-0.21).
        spring["colliders"] = serde_json::json!([{"node":4,"shape":{"capsule":{
            "offset":[-0.015,-0.30,-0.34],"tail":[-0.015,-0.30,-0.09],"radius":0.085
        }}}]);
        spring["colliderGroups"] = serde_json::json!([{"colliders":[0]}]);
        spring["springs"][0]["colliderGroups"] = serde_json::json!([0]);
    });
    let capture = |mode: &str| -> Value {
        let out = dir.join(mode);
        assert!(
            client()
                .args([
                    "--secondary",
                    mode,
                    "--expect-inventory",
                    "2:1:1",
                    "--avatar"
                ])
                .arg(&avatar)
                .arg("--motion-qa")
                .arg(&out)
                .status()
                .unwrap()
                .success()
        );
        serde_json::from_slice(&fs::read(out.join("motion_report.json")).unwrap()).unwrap()
    };
    let stock = capture("stock");
    let solved = capture("xpbd");
    assert_eq!(solved["secondary"], "xpbd");
    assert_eq!(stock["inventory"]["stock_roots"], 2);
    assert_eq!(solved["inventory"]["stock_roots"], 0);
    assert_eq!(solved["inventory"]["owned_roots"], 2);
    assert_eq!(solved["atlas_digest"], stock["atlas_digest"]);
    let mut pushes = 0;
    let mut peak_idle_m = 0f64;
    for i in 0..1200 {
        let (a, b) = (&stock["samples"][i], &solved["samples"][i]);
        assert_eq!(a["replay_digest"], b["replay_digest"]);
        assert_eq!(b["solver"]["invalid"], false);
        assert!(b["solver"]["max_length_error_mm"].as_f64().unwrap() <= 0.5);
        pushes += b["solver"]["capsule_pushes"].as_u64().unwrap();
        if i < 120 {
            let tail = |s: &Value| {
                serde_json::from_value::<[f64; 3]>(s["joints_m"][0][1].clone()).unwrap()
            };
            let distance = tail(a)
                .into_iter()
                .zip(tail(b))
                .map(|(x, y)| (x - y).powi(2))
                .sum::<f64>()
                .sqrt();
            peak_idle_m = peak_idle_m.max(distance);
        }
    }
    assert!(
        pushes > 0 && peak_idle_m > 0.01,
        "{pushes} pushes, {peak_idle_m} m"
    );
}
