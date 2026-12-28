use elnath_sim::{RegionId, RegionIntent, Simulation, inspect::MAX_PLAN_BYTES};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command, time::SystemTime};

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_elnath_cli"))
}

fn scratch() -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("elnath-inspect-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    dir
}

#[test]
fn builtin_replays_the_two_gather_fixture_on_stdout() {
    let output = cli().arg("--inspect-builtin").output().unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["version"], 1);
    assert_eq!(report["seed"], 42);
    assert_eq!(report["tick"], 180);
    assert_eq!(report["replay_verified"], true);
    // Moves with where residents stand, so it changed when they took grid routes
    // and when a body that has just left its support began to count coyote ticks.
    assert_eq!(
        report["state_hash"],
        "fa3eb4bf33a554d76c917036d035881561ad800105adaded1df2759b07993131"
    );
    assert_eq!(report["receipt_count"], 120);
    assert_eq!(report["by_kind"], json!({"gather":120}));
    assert!(report.get("receipts").is_none());
    let page = &report["logs"][0];
    assert_eq!(page["cursor"], 0);
    assert_eq!(page["total"], 120);
    assert_eq!(page["items"].as_array().unwrap().len(), 100);
    assert_eq!(page["next_cursor"], 100);
    assert_eq!(report["hierarchy"][2]["state_hash"], report["state_hash"]);
    assert_eq!(report["hierarchy"][2]["items"][1]["inventory_count"], 2);
}

#[test]
fn maximum_hierarchy_probes_preserve_exact_report_bytes() {
    let dir = scratch();
    let path = dir.join("plan.json");
    let plan = json!({
        "seed": 42, "max_ticks": 32, "steps": [],
        "hierarchy_ticks": (0..32).collect::<Vec<_>>()
    });
    fs::write(&path, plan.to_string()).unwrap();
    let output = cli().arg("--inspect-playtest").arg(&path).output().unwrap();
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    // Entire CLI response, including the trailing newline. Its state hashes moved
    // with coyote ticks; with none, the pre-optimization bytes still match.
    assert_eq!(
        blake3::hash(&output.stdout).to_hex().as_str(),
        "a6dd444dfa2e4e8e041270d5c30a0031dc2c63c2fada574d4a1e15617505dc92"
    );
}

#[test]
fn custom_plan_matches_direct_steps_and_preserves_existing_output() {
    let dir = scratch();
    let path = dir.join("plan.json");
    let out = dir.join("out.json");
    fs::write(
        &path,
        br#"{
      "seed":8,"max_ticks":3,"steps":[{"tick":2,"inputs":[{"Move":[30,0,0]}]}],
      "hierarchy_ticks":[0,3],"log_ticks":[1,3],"filter":{"kind":"move"},"limit":2
    }"#,
    )
    .unwrap();
    let run = || {
        cli()
            .current_dir(&dir)
            .args(["--inspect-playtest", "plan.json", "--out", "out.json"])
            .output()
            .unwrap()
    };
    let output = run();
    assert!(output.status.success(), "{:?}", output.stderr);
    assert!(output.stdout.is_empty());
    let report: Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
    let id = RegionId {
        seed: 8,
        x: 0,
        z: 0,
    };
    let mut sim = Simulation::new(&elnath_worldgen::generate(id).unwrap(), 1).unwrap();
    sim.step(&[]).unwrap();
    sim.step(&[RegionIntent::Move([30, 0, 0])]).unwrap();
    sim.step(&[]).unwrap();
    assert_eq!(report["state_hash"], sim.digest().unwrap());
    let page = &report["hierarchy"][1];
    assert_eq!(page["version"], 1);
    assert_eq!(page["region"], json!(id));
    assert_eq!(page["tick"], 3);
    assert_eq!(page["cursor"], 0);
    assert_eq!(page["next_cursor"], 2);
    assert_eq!(page["items"][1]["position"], json!(sim.actor(0).unwrap()));
    assert_eq!(report["logs"][0]["total"], 0);
    assert_eq!(report["logs"][1]["items"][0]["tick"], 2);
    assert_eq!(report["logs"][1]["next_cursor"], Value::Null);
    fs::write(&out, b"preserve").unwrap();
    assert!(!run().status.success());
    assert_eq!(fs::read(&out).unwrap(), b"preserve");
    fs::remove_file(path).unwrap();
    fs::remove_file(out).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn invalid_plans_fail_without_a_partial_report() {
    let dir = scratch();
    let path = dir.join("plan.json");
    let reject = |bytes: &[u8]| {
        fs::write(&path, bytes).unwrap();
        let output = cli()
            .current_dir(&dir)
            .args(["--inspect-playtest", "plan.json", "--out", "out.json"])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{error}");
        assert!(!error.is_empty() && !error.contains("panicked"), "{error}");
        assert!(output.stdout.is_empty() && !dir.join("out.json").exists());
    };
    for invalid in [
        r#"{"seed":42,"max_ticks":3601,"steps":[]}"#,
        r#"{"seed":42,"max_ticks":0,"steps":[]}"#,
        r#"{"seed":42,"max_ticks":1,"steps":[],"extra":1}"#,
        r#"{"seed":42,"seed":1,"max_ticks":1,"steps":[]}"#,
        r#"{"seed":42,"max_ticks":1,"steps":[{"tick":1,"tick":1,"inputs":["Gather"]}]}"#,
        r#"{"seed":42,"max_ticks":1,"steps":[{"tick":2,"inputs":["Gather"]}]}"#,
        r#"{"seed":42,"max_ticks":1,"steps":[{"tick":1,"inputs":["Teleport"]}]}"#,
        r#"{"seed":42,"max_ticks":1,"steps":[{"tick":1,"inputs":[{"Move":[76,0,0]}]}]}"#,
        r#"{"seed":42,"max_ticks":1,"steps":[{"tick":1,"inputs":[{"UseItem":0}]}]}"#,
    ] {
        reject(invalid.as_bytes());
    }
    reject(&vec![b' '; MAX_PLAN_BYTES + 1]);
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
}
