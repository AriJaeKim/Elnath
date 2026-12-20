//! Active-region replay is an offline input stream, separate from saves.
use elnath_sim::*;
use elnath_worldgen::generate;
use serde_json::{Value, json};

const SECOND: u64 = TICKS_PER_SECOND as u64;

fn settlement() -> WorldBundle {
    generate(RegionId {
        seed: 8,
        x: 0,
        z: 0,
    })
    .unwrap()
}

fn record(bundle: &WorldBundle, seconds: u64) -> (Simulation, NpcDecisionLog) {
    let mut sim = Simulation::new(bundle, 1).unwrap();
    let mut log = NpcDecisionLog::default();
    for _ in 0..seconds * SECOND {
        sim.step_with_decisions(&[], NpcDecisionSource::Record(&mut log))
            .unwrap();
    }
    assert_eq!(log.records.len(), seconds as usize * sim.residents().len());
    (sim, log)
}

fn replay(bundle: &WorldBundle, bytes: &[u8], seconds: u64) -> (Simulation, NpcReplay) {
    let mut sim = Simulation::new(bundle, 1).unwrap();
    let mut replay = NpcReplay::from_json(&sim, bytes);
    for _ in 0..seconds * SECOND {
        sim.step_with_decisions(&[], NpcDecisionSource::Recorded(&mut replay))
            .unwrap();
    }
    let restored = Simulation::restore(bundle, &sim.save().unwrap()).unwrap();
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
    (sim, replay)
}

#[test]
fn seeded_recording_replays_offline_even_in_reverse_file_order() {
    let bundle = settlement();
    let (recorded, log) = record(&bundle, 8);
    let wire = serde_json::to_vec(&log).unwrap();
    let mut decoded: NpcDecisionLog = serde_json::from_slice(&wire).unwrap();
    assert_eq!(decoded, log);
    let mut plain = Simulation::new(&bundle, 1).unwrap();
    for _ in 0..recorded.tick() {
        plain.step(&[]).unwrap();
    }
    assert_eq!(plain.save().unwrap(), recorded.save().unwrap());
    decoded.records.reverse();
    for bytes in [wire, serde_json::to_vec(&decoded).unwrap()] {
        let (offline, replay) = replay(&bundle, &bytes, 8);
        assert_eq!(offline.digest().unwrap(), recorded.digest().unwrap());
        assert_eq!(replay.report().applied, log.records.len() as u64);
        assert_eq!(replay.report().fallbacks(), 0);
        assert_eq!(replay.report().invalid_rows, 0);
    }
}

#[test]
fn an_allowed_recorded_choice_changes_the_world() {
    let bundle = settlement();
    // The first completed activity gives a known decision boundary.
    let seconds = u64::from(ACTIVITY_SECONDS);
    let (authored, mut log) = record(&bundle, seconds);
    let id = authored
        .residents()
        .iter()
        .find(|r| r.routine.completed.contains(&1))
        .unwrap()
        .profile
        .id;
    let row = log
        .records
        .iter_mut()
        .find(|r| r.resident == id && r.tick == seconds * SECOND)
        .unwrap();
    let alternate = if row.goal == Goal::Rest {
        Goal::Work
    } else {
        Goal::Rest
    };
    row.goal = alternate;
    let (offline, replay) = replay(&bundle, &serde_json::to_vec(&log).unwrap(), seconds);
    assert_eq!(replay.report().fallbacks(), 0);
    assert_eq!(
        offline
            .residents()
            .iter()
            .find(|r| r.profile.id == id)
            .unwrap()
            .routine
            .goal,
        alternate
    );
    assert_ne!(offline.digest().unwrap(), authored.digest().unwrap());
}

#[test]
fn recorded_goal_cannot_interrupt_an_activity() {
    let bundle = settlement();
    let (completed, log) = record(&bundle, u64::from(ACTIVITY_SECONDS));
    // Finishing at the earliest possible tick proves this resident spent
    // the first second on site and was committed for the next four.
    let id = completed
        .residents()
        .iter()
        .find(|r| r.routine.completed.contains(&1))
        .unwrap()
        .profile
        .id;
    let mut first = NpcDecisionLog {
        version: log.version,
        records: log
            .records
            .into_iter()
            .filter(|r| r.tick == SECOND)
            .collect(),
    };
    let row = first.records.iter_mut().find(|r| r.resident == id).unwrap();
    row.goal = if row.goal == Goal::Rest {
        Goal::Work
    } else {
        Goal::Rest
    };
    let (offline, replay) = replay(&bundle, &serde_json::to_vec(&first).unwrap(), 1);
    assert_eq!(replay.report().rejected, 1);
    assert_eq!(replay.report().fallbacks(), 1);
    let (authored, _) = record(&bundle, 1);
    assert_eq!(offline.digest().unwrap(), authored.digest().unwrap());
}

#[test]
fn bad_rows_fall_back_once_per_expected_choice_and_keep_valid_neighbours() {
    let bundle = settlement();
    let (authored, log) = record(&bundle, 1);
    let mut wire = serde_json::to_value(&log).unwrap();
    let rows = wire["records"].as_array_mut().unwrap();
    rows[0]["resident"] = json!("Unknown");
    rows[1]["resident"]["Resident"]["slot"] = json!(255);
    rows[2]["goal"] = json!("Deliver");
    rows[3]["goal"] = json!({"Move":[0,0,9000]});
    rows[4]["tick"] = json!(SECOND - 1);
    rows.push(rows[5].clone());
    rows[5]["goal"] = json!("Rest");
    rows[7]["resident"]["Resident"]["region"]["unknown"] = json!(true);
    rows.remove(6);
    let (offline, replay) = replay(&bundle, &serde_json::to_vec(&wire).unwrap(), 1);
    assert_eq!(offline.save().unwrap(), authored.save().unwrap());
    assert_eq!(
        *replay.report(),
        NpcDecisionReport {
            applied: log.records.len() as u64 - 8,
            missing: 5,
            rejected: 3,
            incompatible: 0,
            invalid_rows: 4
        }
    );
    assert_eq!(replay.report().fallbacks(), 8);
}

#[test]
fn corrupt_or_version_mismatched_logs_never_apply_choices() {
    let bundle = settlement();
    let (authored, mut log) = record(&bundle, 1);
    let n = log.records.len() as u64;
    log.records[0].goal = Goal::Rest;
    for bytes in [
        b"{".to_vec(),
        serde_json::to_vec(&Value::Null).unwrap(),
        {
            log.version = 0;
            serde_json::to_vec(&log).unwrap()
        },
        {
            log.version = NPC_DECISION_VERSION + 1;
            serde_json::to_vec(&log).unwrap()
        },
    ] {
        let (offline, replay) = replay(&bundle, &bytes, 1);
        assert_eq!(replay.report().incompatible, n);
        assert_eq!(replay.report().fallbacks(), n);
        assert_eq!(offline.digest().unwrap(), authored.digest().unwrap());
    }
}

#[test]
fn rejected_frame_consumes_nothing_and_storm_forbids_outdoor_goals() {
    let seed = (0..1000)
        .find(|&s| WorldClock::at(s, SECOND).weather == Weather::Storm)
        .unwrap();
    let bundle = generate(RegionId { seed, x: 0, z: 0 }).unwrap();
    let (authored, mut log) = record(&bundle, 1);
    assert!(!log.records.is_empty());
    for row in &mut log.records {
        row.goal = Goal::Explore;
    }
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    let mut replay = NpcReplay::from_json(&sim, &serde_json::to_vec(&log).unwrap());
    for _ in 1..SECOND {
        sim.step(&[]).unwrap();
    }
    let before = sim.digest().unwrap();
    assert!(
        sim.step_with_decisions(
            &[RegionIntent::Move([999, 0, 0])],
            NpcDecisionSource::Recorded(&mut replay)
        )
        .is_err()
    );
    assert_eq!(sim.digest().unwrap(), before);
    assert_eq!(*replay.report(), NpcDecisionReport::default());
    sim.step_with_decisions(&[], NpcDecisionSource::Recorded(&mut replay))
        .unwrap();
    assert_eq!(replay.report().rejected, log.records.len() as u64);
    assert_eq!(sim.digest().unwrap(), authored.digest().unwrap());
}

#[test]
fn duplicate_fields_in_either_order_discard_only_the_malformed_row() {
    let bundle = settlement();
    let (authored, mut log) = record(&bundle, 1);
    log.records[0].goal = Goal::Explore;
    let wire = serde_json::to_string(&log).unwrap();
    for (field, duplicate) in [
        (r#""goal":"Explore""#, r#""goal":"Explore","goal":"Rest""#),
        (r#""goal":"Explore""#, r#""goal":"Rest","goal":"Explore""#),
        (
            r#""goal":"Explore""#,
            r#""goal":"Explore","go\u0061l":"Rest""#,
        ),
        (r#""tick":60"#, r#""tick":60,"tick":60"#),
        (r#""Resident":{"#, r#""Resident":null,"Resident":{"#),
        (r#""slot":"#, r#""slot":255,"slot":"#),
        (r#""seed":8"#, r#""seed":999,"seed":8"#),
        (r#""goal":"Explore""#, r#""goal":[{"x":0,"x":1}]"#),
    ] {
        let bad = wire.replacen(field, duplicate, 1);
        assert_ne!(bad, wire);
        let (offline, replay) = replay(&bundle, bad.as_bytes(), 1);
        assert_eq!(
            *replay.report(),
            NpcDecisionReport {
                applied: log.records.len() as u64 - 1,
                invalid_rows: 1,
                missing: 1,
                ..Default::default()
            },
            "{duplicate}"
        );
        assert_eq!(replay.report().fallbacks(), 1);
        assert_eq!(offline.digest().unwrap(), authored.digest().unwrap());
    }
}

#[test]
fn duplicate_envelope_fields_reject_the_whole_log() {
    let bundle = settlement();
    let (authored, log) = record(&bundle, 1);
    let wire = serde_json::to_string(&log).unwrap();
    for prefix in [r#"{"version":1,"#, r#"{"records":[],"#] {
        let bad = wire.replacen('{', prefix, 1);
        let (offline, replay) = replay(&bundle, bad.as_bytes(), 1);
        assert_eq!(
            *replay.report(),
            NpcDecisionReport {
                incompatible: log.records.len() as u64,
                ..Default::default()
            }
        );
        assert_eq!(offline.digest().unwrap(), authored.digest().unwrap());
    }
}

#[test]
fn incompatible_recording_version_rejects_frame_before_mutation() {
    let bundle = settlement();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    for _ in 1..SECOND {
        sim.step(&[]).unwrap();
    }
    let before = sim.digest().unwrap();
    for version in [0, NPC_DECISION_LOG_VERSION + 1] {
        let mut log = NpcDecisionLog {
            version,
            ..Default::default()
        };
        assert!(
            sim.step_with_decisions(&[], NpcDecisionSource::Record(&mut log))
                .is_err()
        );
        assert!(log.records.is_empty());
        assert_eq!(sim.digest().unwrap(), before);
    }
}
