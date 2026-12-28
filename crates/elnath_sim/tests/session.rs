//! Persisted tick-zero sessions and the real headless CLI.
use elnath_sim::{RegionId, RegionIntent::*, SessionJournal, TICKS_PER_SECOND};
use elnath_worldgen::generate;
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command};

fn path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("elnath-{name}-{}.json", std::process::id()))
}

#[test]
fn schema_one_session_bytes_and_digests() {
    let file = path("schema-one");
    let bundle = generate(RegionId {
        seed: 8,
        x: 0,
        z: 0,
    })
    .unwrap();
    // Recorded with the original per-entry vectors on 54fbdcf6.
    for (actors, expected_digest) in [
        (
            1,
            "93a90eb9b2fb1a952c4a4d07001dc69721b4e86219298ebc8dc690cc58dfebaf",
        ),
        (
            4,
            "35b461ab5dd1ca4113a3dfd5bfa340b470949c7046856944e8edfcd437ff6b39",
        ),
        (
            16,
            "57d3e05768d87d17fb57ef6ea5ebeb884b03f9c2be02200e83fcc9374556adfa",
        ),
    ] {
        let mut journal = SessionJournal::new_region(&bundle, actors).unwrap();
        let frame: Vec<_> = (0..actors).map(|i| Move([i as i16 + 1, 0, 0])).collect();
        journal.step(&[]).unwrap();
        journal.step(&frame).unwrap();
        let before = journal.digest().unwrap();
        assert!(journal.step(&[Move([76, 0, 0])]).is_err());
        assert_eq!(journal.digest().unwrap(), before);
        journal.enable_living();
        journal.step(&frame).unwrap();
        journal.step(&[]).unwrap();
        journal.step(&[Gather]).unwrap();
        journal.step(&[Gather]).unwrap();
        journal.save(&file).unwrap();
        let bytes = fs::read(&file).unwrap();
        let inputs = serde_json::to_string(&frame).unwrap();
        let expected = format!(
            r#"{{"session":{{"schema":1,"mode":"Region","seed":8,"initial_region":[0,0],"actors":{actors},"final_tick":6,"entries":[{{"tick":0,"inputs":[]}},{{"tick":1,"inputs":{inputs}}},{{"tick":3,"inputs":[]}},{{"tick":4,"inputs":["Gather"]}}],"living_rev":1,"living_since":2}},"expected_digest":"{expected_digest}"}}"#
        );
        assert_eq!(bytes, expected.as_bytes());
        let replay = SessionJournal::load_verified(&file, generate).unwrap();
        assert_eq!(replay.digest().unwrap(), expected_digest);
        replay.save(&file).unwrap();
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }
    fs::remove_file(file).unwrap();
}

#[test]
#[ignore = "steps through the full Schema 1 entry limit"]
fn full_recording_accepts_holds_and_rejects_changes() {
    const LIMIT: u64 = 16_384;
    let file = path("full-session");
    let bundle = generate(RegionId {
        seed: 8,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut journal = SessionJournal::new_region(&bundle, 1).unwrap();
    for _ in 0..LIMIT / 2 {
        journal.step(&[]).unwrap();
        journal.step(&[Gather]).unwrap();
    }
    let before = journal.digest().unwrap();
    assert_eq!(
        journal.step(&[]).unwrap_err().to_string(),
        "Too many session entries"
    );
    assert_eq!(journal.digest().unwrap(), before);
    journal.step(&[Gather]).unwrap();
    assert_eq!(journal.tick(), LIMIT + 1);
    journal.save(&file).unwrap();
    let bytes = fs::read(&file).unwrap();
    assert_eq!(
        journal.digest().unwrap(),
        "0ab886295b77b85e0eada8d1fd8d94a6e11a70e5e6cdb3c508b396b8ea18bf19"
    );
    assert_eq!(
        elnath_core::digest(&bytes).unwrap(),
        "9e47b0bd4671c06b66d232476cddefb99a866a9d2a6fd06397dfb9a1cff3d831"
    );
    let replay = SessionJournal::load_verified(&file, generate).unwrap();
    replay.save(&file).unwrap();
    assert_eq!(fs::read(&file).unwrap(), bytes);
    fs::remove_file(file).unwrap();
}

#[test]
fn region_preserves_slot_order_and_checkpoint_bytes() {
    let file = path("region");
    let bundle = generate(RegionId {
        seed: 8,
        x: 1,
        z: -1,
    })
    .unwrap();
    let mut session = SessionJournal::new_region(&bundle, 2).unwrap();
    session.save(&file).unwrap();
    assert_eq!(
        SessionJournal::load_verified(&file, generate)
            .unwrap()
            .tick(),
        0
    );
    for _ in 0..TICKS_PER_SECOND {
        session.step(&[Move([0; 3]), Gather]).unwrap();
    }
    assert!(session.step(&[Gather, Move([76, 0, 0])]).is_err());
    assert_eq!(session.tick(), 60);
    session.step(&[Move([0, 75, 0])]).unwrap();
    session.save(&file).unwrap();
    let original = fs::read(&file).unwrap();
    let replay = SessionJournal::load_verified(&file, generate).unwrap();
    assert!(replay.atlas().is_none());
    assert_eq!(session.digest().unwrap(), replay.digest().unwrap());
    let region = replay.region([1, -1]).unwrap();
    assert_eq!(region.inventory(1).unwrap().items().len(), 1);
    assert_eq!(
        region.save().unwrap(),
        session.region([1, -1]).unwrap().save().unwrap()
    );
    replay.save(&file).unwrap();
    assert_eq!(fs::read(&file).unwrap(), original);
    fs::remove_file(file).unwrap();
}

#[test]
fn generated_atlas_replays_two_active_regions() {
    let file = path("crossing");
    let mut session = SessionJournal::new_atlas(8, 2, generate).unwrap();
    let crossing = (0..7200)
        .find_map(|_| session.step(&[Move([75, 0, 0])]).unwrap().pop())
        .unwrap();
    assert_eq!((crossing.to, crossing.outcome), ([1, 0], Ok(())));
    for _ in 0..TICKS_PER_SECOND {
        session.step(&[Move([0; 3]), Gather]).unwrap();
    }
    session.save(&file).unwrap();
    let replay = SessionJournal::load_verified(&file, generate).unwrap();
    fs::remove_file(file).unwrap();
    assert_eq!(session.digest().unwrap(), replay.digest().unwrap());
    assert_eq!(
        session.atlas().unwrap().save().unwrap(),
        replay.atlas().unwrap().save().unwrap()
    );
}

#[test]
fn a_recorded_dodge_replays_and_a_held_one_is_refused() {
    let file = path("dodge");
    let mut session = SessionJournal::new_atlas(8, 1, generate).unwrap();
    session.step(&[Dodge([3, -4])]).unwrap();
    assert!(session.step(&[Dodge([3, -4])]).is_err());
    assert_eq!(session.tick(), 1);
    for _ in 0..15 {
        session.step(&[Move([0; 3])]).unwrap();
    }
    session.save(&file).unwrap();
    let replay = SessionJournal::load_verified(&file, generate).unwrap();
    fs::remove_file(file).unwrap();
    assert_eq!(session.digest().unwrap(), replay.digest().unwrap());
    let region = replay.region([0, 0]).unwrap();
    assert_eq!(region.stamina(0).unwrap().current(), 420);
    assert_eq!(region.dodge(0).unwrap().remaining_ticks(), 28);
}

/// An airborne body ignores upward input, so both values reach the same state.
/// Only the recorded input tells the two sessions apart.
#[test]
fn one_byte_move_tamper_with_identical_final_state_fails_verification() {
    let file = path("move-tamper");
    let bundle = generate(RegionId {
        seed: 8,
        x: 0,
        z: 0,
    })
    .unwrap();
    for atlas in [false, true] {
        let record = |up| {
            let mut session = if atlas {
                SessionJournal::new_atlas(8, 1, generate).unwrap()
            } else {
                SessionJournal::new_region(&bundle, 1).unwrap()
            };
            session.step(&[Move([0, 75, 0])]).unwrap();
            session.step(&[Move([0, up, 0])]).unwrap();
            session.step(&[]).unwrap();
            session
        };
        let state = |session: &SessionJournal| match session.atlas() {
            Some(atlas) => atlas.digest().unwrap(),
            None => session.region([0, 0]).unwrap().digest().unwrap(),
        };
        let (original, edited) = (record(10), record(11));
        assert_eq!(state(&original), state(&edited));

        original.save(&file).unwrap();
        SessionJournal::load_verified(&file, generate).unwrap();
        let mut bytes = fs::read(&file).unwrap();
        let recorded = br#"{"Move":[0,10,0]}"#;
        let mut found = bytes
            .windows(recorded.len())
            .enumerate()
            .filter_map(|(at, window)| (window == recorded).then_some(at));
        let at = found.next().unwrap();
        assert!(found.next().is_none());
        let digit = at + br#"{"Move":[0,1"#.len();
        assert_eq!(bytes[digit], b'0');
        bytes[digit] = b'1';
        fs::write(&file, bytes).unwrap();
        let error = SessionJournal::load_verified(&file, generate)
            .err()
            .expect("tampered move passed verification")
            .to_string();
        assert_eq!(error, "Session digest mismatch");
        let cli = Command::new(env!("CARGO_BIN_EXE_elnath_journal"))
            .arg("verify")
            .arg(&file)
            .output()
            .unwrap();
        assert_eq!(cli.status.code(), Some(1), "{cli:?}");
        assert!(cli.stdout.is_empty());
    }
    fs::remove_file(file).unwrap();
}

/// Replay merges equal neighbors, so the digest alone cannot see these edits.
#[test]
fn redundant_entry_with_original_digest_fails_verification() {
    let file = path("redundant-entry");
    let bundle = generate(RegionId {
        seed: 8,
        x: 0,
        z: 0,
    })
    .unwrap();
    for atlas in [false, true] {
        let mut session = if atlas {
            SessionJournal::new_atlas(8, 1, generate).unwrap()
        } else {
            SessionJournal::new_region(&bundle, 1).unwrap()
        };
        for inputs in [&[Gather][..], &[Gather], &[Gather], &[], &[]] {
            session.step(inputs).unwrap();
        }
        session.save(&file).unwrap();
        SessionJournal::load_verified(&file, generate).unwrap();
        let original: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        let entries = original["session"]["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        // Split the first hold, then the last one.
        for (at, tick) in [(1, 1), (2, 4)] {
            let mut doc = original.clone();
            let mut entry = entries[at - 1].clone();
            entry["tick"] = json!(tick);
            doc["session"]["entries"]
                .as_array_mut()
                .unwrap()
                .insert(at, entry);
            assert_eq!(doc["expected_digest"], original["expected_digest"]);
            fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
            let error = SessionJournal::load_verified(&file, |_| -> Result<_, ()> {
                panic!("generated before validation")
            })
            .err()
            .expect("redundant entry passed verification")
            .to_string();
            assert_eq!(error, "Redundant session entry");
            let cli = Command::new(env!("CARGO_BIN_EXE_elnath_journal"))
                .arg("verify")
                .arg(&file)
                .output()
                .unwrap();
            assert_eq!(cli.status.code(), Some(1), "{cli:?}");
            assert!(cli.stdout.is_empty());
            assert!(
                String::from_utf8(cli.stderr)
                    .unwrap()
                    .contains("Redundant session entry")
            );
        }
    }
    fs::remove_file(file).unwrap();
}

fn fixture() -> Value {
    json!({
        "session": {
            "schema": 1, "mode": "Atlas", "seed": 8, "initial_region": [0, 0],
            "actors": 1, "final_tick": 3,
            "entries": [{"tick":0, "inputs":["Gather"]}, {"tick":2, "inputs":[]}]
        },
        "expected_digest": "0".repeat(64)
    })
}

#[test]
fn malformed_or_excessive_journals_fail_before_generation() {
    let file = path("malformed");
    let reject = |bytes: &[u8], reason: &str| {
        fs::write(&file, bytes).unwrap();
        let result = SessionJournal::load_verified(&file, |_| -> Result<_, ()> {
            panic!("generated before validation")
        });
        let error = result.err().unwrap().to_string();
        assert!(error.contains(reason), "{error}");
    };
    reject(b"{", "EOF");
    reject(format!("{} garbage", fixture()).as_bytes(), "trailing");
    reject(&vec![b' '; 4 * 1024 * 1024 + 1], "Oversized");
    for (field, value, reason) in [
        ("/expected_digest", json!("bad"), "Invalid session digest"),
        (
            "/expected_digest",
            json!("A".repeat(64)),
            "Invalid session digest",
        ),
        ("/session/schema", json!(2), "schema"),
        ("/session/actors", json!(0), "limit"),
        ("/session/actors", json!(17), "limit"),
        ("/session/initial_region", json!([1, 0]), "origin"),
        ("/session/final_tick", json!(u64::MAX), "limit"),
        ("/session/entries", json!([]), "tick zero"),
        ("/session/entries/0/tick", json!(1), "tick zero"),
        ("/session/entries/1/tick", json!(0), "Out-of-order"),
        ("/session/entries/1/tick", json!(3), "Out-of-order"),
        (
            "/session/entries/1/inputs",
            json!(["Gather", "Gather"]),
            "Unknown actor",
        ),
        (
            "/session/entries/1/inputs",
            json!(["Keyboard"]),
            "unknown variant",
        ),
    ] {
        let mut doc = fixture();
        *doc.pointer_mut(field).unwrap() = value;
        reject(&serde_json::to_vec(&doc).unwrap(), reason);
    }
    let mut doc = fixture();
    doc["session"]["actors"] = json!(16);
    doc["session"]["final_tick"] = json!(9001);
    reject(&serde_json::to_vec(&doc).unwrap(), "limit");
    doc = fixture();
    doc["session"]["final_tick"] = json!(16_385);
    doc["session"]["entries"] = (0..16_385)
        .map(|tick| json!({"tick":tick,"inputs":[]}))
        .collect();
    reject(&serde_json::to_vec(&doc).unwrap(), "Too many");
    fs::remove_file(file).unwrap();
}

#[test]
fn every_held_tick_must_pass_the_authority() {
    let file = path("invalid-input");
    for (inputs, reason) in [
        (json!([{"Move":[75,0,1]}]), "Movement exceeds"),
        (json!([{"UseItem":16}]), "No item"),
        (json!([{"Greet":"Potter"}]), "Unknown resident"),
    ] {
        let mut doc = fixture();
        doc["session"]["entries"][1]["inputs"] = inputs;
        fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
        let error = SessionJournal::load_verified(&file, generate)
            .err()
            .unwrap()
            .to_string();
        assert!(error.starts_with(&format!("Tick 2: {reason}")), "{error}");
    }
    // Gathering starts valid but the 17th task cannot start with a full pack.
    let mut doc = fixture();
    doc["session"]["entries"]
        .as_array_mut()
        .unwrap()
        .truncate(1);
    doc["session"]["final_tick"] = json!(1000);
    fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
    let error = SessionJournal::load_verified(&file, generate)
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("Inventory full"), "{error}");
    fs::remove_file(file).unwrap();
}

#[test]
fn failed_replacement_preserves_previous_recording_and_foreign_temp() {
    let file = path("atomic");
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let mut session = SessionJournal::new_atlas(8, 1, generate).unwrap();
    session.save(&file).unwrap();
    let original = fs::read(&file).unwrap();
    session.step(&[Gather]).unwrap();
    fs::File::create_new(&tmp).unwrap();
    assert!(session.save(&file).is_err());
    assert_eq!(fs::read(&file).unwrap(), original);
    assert!(fs::read(&tmp).unwrap().is_empty());
    fs::remove_file(tmp).unwrap();
    fs::remove_file(file).unwrap();
}

#[test]
fn cli_records_verifies_and_reports_tampering() {
    let file = path("cli");
    let run = |command: &str| {
        Command::new(env!("CARGO_BIN_EXE_elnath_journal"))
            .arg(command)
            .arg(&file)
            .output()
            .unwrap()
    };
    let sample = run("record-sample");
    assert_eq!(sample.status.code(), Some(0), "{sample:?}");
    let verified = run("verify");
    assert_eq!(verified.status.code(), Some(0), "{verified:?}");
    assert!(verified.stderr.is_empty());
    assert_eq!(verified.stdout, sample.stdout);
    let mut doc: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let digest = doc["expected_digest"].as_str().unwrap();
    assert_eq!(
        String::from_utf8(verified.stdout).unwrap().trim(),
        format!("tick=61 digest={digest}")
    );
    assert_eq!(doc["session"]["entries"].as_array().unwrap().len(), 2);
    doc["expected_digest"] = json!("0".repeat(64));
    fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
    let failed = run("verify");
    assert_eq!(failed.status.code(), Some(1));
    assert!(failed.stdout.is_empty());
    assert!(
        String::from_utf8(failed.stderr)
            .unwrap()
            .contains("digest mismatch")
    );
    fs::remove_file(file).unwrap();
}

/// Serde's derived structs accept arrays in field order. Those decode to the
/// same recording and digest, so only an explicit object check rejects them.
#[test]
fn positional_arrays_cannot_stand_in_for_schema_objects() {
    let file = path("positional");
    let mut session = SessionJournal::new_atlas(8, 1, generate).unwrap();
    session.step(&[Gather]).unwrap();
    session.save(&file).unwrap();
    let saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    for (pointer, fields) in [
        ("", &["session", "expected_digest"][..]),
        (
            "/session",
            &[
                "schema",
                "mode",
                "seed",
                "initial_region",
                "actors",
                "final_tick",
                "entries",
            ],
        ),
        ("/session/entries/0", &["tick", "inputs"]),
    ] {
        let mut doc = saved.clone();
        let target = doc.pointer_mut(pointer).unwrap();
        assert_eq!(target.as_object().unwrap().len(), fields.len());
        *target = fields.iter().map(|field| target[*field].clone()).collect();
        if pointer == "/session/entries/0" {
            assert_eq!(*target, json!([0, ["Gather"]]));
        }
        fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
        let error = SessionJournal::load_verified(&file, |_| -> Result<_, ()> {
            panic!("generated before validation")
        })
        .err()
        .expect(pointer)
        .to_string();
        assert!(
            error.contains("expected a JSON object"),
            "{pointer:?}: {error}"
        );
    }
    fs::remove_file(file).unwrap();
}

#[test]
fn session_journal_rejects_mismatched_rules_digest_and_omits_default() {
    let file = path("rules-digest");
    let mut session = SessionJournal::new_atlas(8, 1, generate).unwrap();
    assert_eq!(session.rules_digest(), elnath_core::builtin_rules_digest());
    session.step(&[Gather]).unwrap();
    session.save(&file).unwrap();
    let raw = fs::read_to_string(&file).unwrap();
    assert!(!raw.contains("rules_digest"));

    let mut doc: Value = serde_json::from_str(&raw).unwrap();
    doc["session"]["rules_digest"] = json!("0".repeat(64));
    fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
    let error = SessionJournal::load_verified(&file, generate)
        .err()
        .expect("mismatched rules digest")
        .to_string();
    assert!(error.contains("Rules digest mismatch"), "{error}");
    fs::remove_file(file).unwrap();
}

/// Living rules enabled part-way through a recording replay from that tick on,
/// even inside one run of equal input, and not from tick zero.
#[test]
fn living_rules_enabled_late_replay_from_their_own_tick() {
    let bundle = generate(RegionId {
        seed: 8,
        x: 0,
        z: 0,
    })
    .unwrap();
    let file = path("late-living");
    let recording = |session: &SessionJournal| -> String {
        session.save(&file).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        let replay = SessionJournal::load_verified(&file, generate).unwrap();
        assert_eq!(replay.digest().unwrap(), session.digest().unwrap());
        assert_eq!(replay.tick(), session.tick());
        replay.save(&file).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
        text
    };
    for atlas in [false, true] {
        let new = || match atlas {
            true => SessionJournal::new_atlas(8, 1, generate).unwrap(),
            false => SessionJournal::new_region(&bundle, 1).unwrap(),
        };
        let mut session = new();
        for _ in 0..TICKS_PER_SECOND {
            session.step(&[Gather]).unwrap();
        }
        let legacy = recording(&session);
        assert!(!legacy.contains("living_"), "{legacy}");

        session.enable_living();
        let late = recording(&session);
        assert!(late.contains("\"living_since\":60"), "{late}");
        // The same input goes on, so one run spans the change.
        for _ in 0..30 {
            session.step(&[Gather]).unwrap();
        }
        // Enabling again changes nothing.
        session.enable_living();
        let later = recording(&session);
        assert!(later.contains("\"living_since\":60"), "{later}");
        assert_eq!(session.region([0, 0]).unwrap().living_rev(), 1);

        for forged in [
            "\"living_since\":91",
            "\"living_since\":18446744073709551615",
        ] {
            fs::write(&file, later.replace("\"living_since\":60", forged)).unwrap();
            assert!(SessionJournal::load_verified(&file, generate).is_err());
        }

        // From tick zero there is no tick to record.
        let mut living = new();
        living.enable_living();
        living.step(&[Gather]).unwrap();
        let living = recording(&living);
        assert!(living.contains("\"living_rev\":1"), "{living}");
        assert!(!living.contains("living_since"), "{living}");
    }
    fs::remove_file(file).unwrap();
}
