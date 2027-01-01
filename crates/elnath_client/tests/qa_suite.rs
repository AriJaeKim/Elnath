//! Opt-in real renderer check. Keep the report and captures in the system temp directory.
use elnath_sim::RegionIntent;
use std::{collections::HashSet, fs, path::Path, process::Command, time::SystemTime};

fn capture(mode: &str, avatar: Option<&str>) -> (std::path::PathBuf, serde_json::Value) {
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("elnath-qa-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    println!("QA artifacts in {}", dir.display());
    let status = Command::new(env!("CARGO_BIN_EXE_elnath_client"))
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .arg(mode)
        .arg(&dir)
        .arg("--inspect-json")
        .arg(dir.join("scene.json"))
        .args(avatar.map(|path| ["--avatar", path]).into_iter().flatten())
        .status()
        .unwrap();
    assert!(status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("qa_report.json")).unwrap()).unwrap();

    // Replay the two holds independently with no renderer or wall time, in the
    // same living 3x3 world the client loads.
    let mut atlas = elnath_net::load_atlas(None, 42, 1).unwrap();
    assert_eq!(atlas.living_rev(), 1);
    for tick in 0..180 {
        atlas
            .step(&[match tick {
                0..60 | 105..165 => RegionIntent::Gather,
                _ => RegionIntent::Move([0; 3]),
            }])
            .unwrap();
    }
    let sim = atlas.region([0, 0]).unwrap();
    assert_eq!(report["tick"], sim.tick());
    assert_eq!(report["replay_digest"], sim.digest().unwrap());
    if mode == "--qa-suite" {
        assert_eq!(report["world_clock"], serde_json::json!(sim.clock()));
    }
    let text = fs::read_to_string(dir.join("scene.json")).unwrap();
    let scene: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(scene["outcome"], "success");
    assert_eq!(scene["simulation"]["tick"], report["tick"]);
    assert_eq!(
        scene["simulation"]["replay_digest"],
        report["replay_digest"]
    );
    assert_eq!(scene["simulation"]["atlas_digest"], atlas.digest().unwrap());
    assert_eq!(scene["presentation"]["avatar"]["source"], "bundled");
    assert_eq!(scene["presentation"]["avatar"]["initialized"], true);
    assert_eq!(scene["nodes"]["items"].as_array().unwrap().len(), 100);
    assert!(scene["events"]["total"].as_u64().unwrap() > 0);
    // The output path and any other absolute path stay out.
    let dir_name = dir.file_name().unwrap().to_str().unwrap();
    assert!(!text.contains(dir_name) && !text.contains(":\\") && !text.contains(":/"));
    println!(
        "Inspected {} bytes, state {}, scene {}",
        text.len(),
        scene["state_hash"],
        scene["scene_hash"]
    );
    (dir, report)
}

#[test]
#[ignore = "requires Vulkan, a desktop session and the bundled VRM"]
fn hidden_holdout_matches_solo_replay() {
    check_holdout(None);
}

#[test]
#[ignore = "requires Vulkan, a desktop session and the bundled VRM"]
fn hidden_holdout_keeps_the_aster_colour_check() {
    check_holdout(Some("assets/avatars/traveler-layered.vrm"));
}

fn check_holdout(avatar: Option<&str>) {
    let (dir, report) = capture("--qa-holdout", avatar);
    let mut pixels = HashSet::new();
    for (split, angles) in [
        ("tune", &[-90, -60, -30, 0, 30, 60, 90][..]),
        ("holdout", &[-45, 45]),
    ] {
        assert_eq!(report[split]["passed"], true);
        let shots = report[split]["shots"].as_array().unwrap();
        assert_eq!(shots.len(), angles.len());
        for (shot, yaw) in shots.iter().zip(angles) {
            assert_eq!(shot["yaw_deg"], *yaw);
            // Aster keeps the colour check. Yura is judged on posed triangles.
            let scalp = &shot["scalp"];
            assert_eq!(scalp.is_null(), avatar.is_some());
            if avatar.is_none() {
                assert!(scalp["visible_vertices"].as_u64().unwrap() > 0);
                assert_eq!(scalp["passed"], true);
            }
            let name = format!("{split}-yaw{yaw:+}.png");
            assert_eq!(shot["path"], name);
            let frame = image::open(dir.join(name)).unwrap().into_rgb8();
            assert_eq!(frame.dimensions(), (1280, 720));
            assert!(pixels.insert(frame.into_raw()));
        }
    }
    let seeded = &report["seeded"];
    assert_eq!(seeded["passed"], true);
    let yaw = seeded["yaw_deg"].as_i64().unwrap();
    let name = format!("seeded-yaw{yaw:+}.png");
    assert_eq!(seeded["shot"]["path"], name);
    let frame = image::open(dir.join(name)).unwrap().into_rgb8();
    assert!(pixels.insert(frame.into_raw()));
    let pairs = report["parity"].as_array().unwrap();
    assert_eq!(pairs.len(), 10);
    for pair in pairs {
        assert_eq!(pair["passed"], true, "{pair}");
        let name = format!("clay-{}.png", pair["name"].as_str().unwrap());
        let frame = image::open(dir.join(name)).unwrap().into_rgb8();
        assert!(pixels.insert(frame.into_raw()));
    }
}

#[test]
#[ignore = "requires Vulkan, a desktop session and the bundled VRM"]
fn hidden_suite_matches_solo_replay() {
    let (dir, report) = capture("--qa-suite", None);
    assert_eq!(report["avatar_path"], "assets/avatars/yura.vrm");
    assert_eq!(report["schema_version"], 2);
    let scene = report["scene"].as_object().unwrap();
    for (name, value) in scene {
        match name.as_str() {
            // The suite runs in the default style, which draws no ink.
            "render_style" => assert_eq!(value, "hybrid"),
            "visible_outlines" => assert_eq!(value, 0),
            _ => assert!(value.as_u64().unwrap() > 0, "{name}"),
        }
    }
    let shots = report["shots"].as_array().unwrap();
    assert_eq!(shots.len(), 20);
    let mut images = HashSet::new();
    for light in ["Dawn-Breeze", "Midday-Clear", "Dusk-Rain", "Night-Rain"] {
        for view in ["front", "three-quarter", "back-side", "plaza", "facade"] {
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
