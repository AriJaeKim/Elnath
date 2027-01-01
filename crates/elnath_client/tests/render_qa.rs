//! Opt-in checks of the lighting and prepass on a real GPU. Keep the reports and
//! captures in the system temp directory.
use std::{fs, path::Path, process::Command, time::SystemTime};

/// Runs one part on the bundled avatar. The client exits with an error when a
/// limit fails, and the report names it.
fn run(part: &str) -> serde_json::Value {
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "elnath-render-qa-{part}-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&dir).unwrap();
    println!("Render QA artifacts in {}", dir.display());
    let status = Command::new(env!("CARGO_BIN_EXE_elnath_client"))
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .arg("--render-qa")
        .arg(&dir)
        .args(["--render-qa-part", part])
        .status()
        .unwrap();
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("render_report.json")).unwrap()).unwrap();
    assert!(status.success(), "{}", report["failures"]);
    assert_eq!(report["size"], serde_json::json!([1920, 1080]));
    report
}

#[test]
#[ignore = "requires Vulkan, a desktop session and the bundled VRM"]
fn hidden_prepass_leaves_no_holes() {
    let report = run("fit");
    let pairs = report["parity"].as_array().unwrap();
    assert_eq!(pairs.len(), 2);
    for (pair, view) in pairs.iter().zip(["face", "body"]) {
        assert_eq!(pair["name"], view);
        assert_eq!(pair["passed"], true, "{pair}");
    }
    let scenes = report["scenes"].as_array().unwrap();
    // The prepass alone, then with occlusion culling, in each direction.
    assert_eq!(scenes.len(), 8);
    for scene in scenes {
        assert_eq!(scene["control_visible_px"], 0, "{scene}");
        assert!(scene["visible_px"].as_u64().unwrap() <= 20, "{scene}");
    }
    let holes = report["holes"].as_array().unwrap();
    assert_eq!(holes.len(), 18);
    for case in holes {
        assert_eq!(case["holes_px"], 0, "{case}");
        assert_eq!(case["differing_px"], 0, "{case}");
        assert_eq!(case["control_differing_px"], 0, "{case}");
    }
}

#[test]
#[ignore = "requires Vulkan, a desktop session and the bundled VRM"]
fn hidden_walk_into_shade_dims_the_body_without_a_line_on_the_face() {
    let report = run("shade");
    assert!(report["body_shade"]["drop_pct"].as_f64().unwrap() >= 35.);
    let face = report["face_shade"].as_array().unwrap();
    assert_eq!(face.len(), 82);
    // Both views start in sun and end in shade, so an edge crossed the face.
    for view in ["Face", "Seam"] {
        let mut stops = face.iter().filter(|stop| stop["view"] == view);
        let mean = |stop: &serde_json::Value| stop["mean_shade"].as_f64().unwrap();
        assert!(mean(stops.next().unwrap()) < 0.05, "{view}");
        assert!(mean(stops.next_back().unwrap()) > 0.95, "{view}");
    }
}

/// The 16.6 ms budget only fails an optimized build. Run this test alone with
/// `--release` for figures worth quoting.
#[test]
#[ignore = "requires Vulkan, a desktop session and the bundled VRM"]
fn hidden_timing_reads_the_gpu_clock() {
    let report = run("timing");
    let timing = report["timing"].as_array().unwrap();
    assert_eq!(timing.len(), 21);
    for case in timing {
        assert_eq!(case["frames"], 300, "{case}");
        let (p50, p95) = (case["p50_ms"].as_f64(), case["p95_ms"].as_f64());
        assert!(p50.unwrap() > 0. && p50 <= p95, "{case}");
    }
}

/// Wet paving, lamps, shading in corners and exposure. The client holds every
/// limit, so this only checks that nothing was left out.
#[test]
#[ignore = "requires Vulkan, a desktop session and the bundled VRM"]
fn hidden_stills_hold_the_noir_look() {
    let report = run("look");
    let look = &report["look"];
    assert_eq!(look["play"].as_array().unwrap().len(), 12);
    let lamps = look["lamp_highlight"].as_array().unwrap();
    assert_eq!(lamps.len(), 2);
    assert!(lamps[0]["slide_m"].is_null(), "midday: {}", lamps[0]);
    assert!(lamps[1]["slide_m"].as_f64().unwrap() > 0., "{}", lamps[1]);
    assert!(look["pan_sparkle_pct"].is_number());
    assert_eq!(look["wall_foot"].as_array().unwrap().len(), 8);
    assert_eq!(look["portraits"].as_array().unwrap().len(), 2);
    let pan = &look["avatar_pan"];
    assert_eq!(pan["frames"], 9, "{pan}");
    assert!(pan["pixels"].as_u64().unwrap() >= 2000, "{pan}");
    assert!(pan["sparkle_pct"].as_f64().unwrap() >= 0., "{pan}");
}
