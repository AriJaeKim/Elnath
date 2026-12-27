//! Acceptance suite for Live-Wiring Slice S0 (behaviour-neutral sim seam).
#[path = "support/village.rs"]
#[allow(dead_code)]
mod village;

use elnath_core::agronomy::{Cultivar, TeaPlot};
use elnath_core::chronicle::{
    BroadsheetArchive, BroadsheetIssue, BroadsheetTemplate, EditionKind, HeadlineEntry,
    HeadlineList,
};
use elnath_core::craft_session::{
    Catalyst as CraftCatalyst, CraftSession, CraftSessionConfig, InputPurities, StepOption,
};
use elnath_core::notice::{NoticeAuthor, NoticeBoard, NoticeCard, NoticeKind};
use elnath_core::skill_forge::{
    Catalyst as ForgeCatalyst, Delivery, FollowUp, Footwork, SkillRecipe, TechniqueScroll, Trigger,
};
use elnath_core::specialization::{ActivityLock, CharacterSpecialization};
use elnath_sim::arc::{
    ActiveArc, ClueChannel, ClueId, ClueSpec, FactId, RegionArcSlot, ResolutionPath,
};
use elnath_sim::ecology::{HarvestPressure, RegionEcology};
use elnath_sim::pve::{WildlifeSnapshot, WildlifeState, WildlifeStateDelta};
use elnath_sim::*;
use elnath_worldgen::generate;
use std::collections::BTreeMap;
use std::path::Path;
use village::village;

fn hamlet_seed3() -> WorldBundle {
    village(RegionId {
        seed: 3,
        x: 0,
        z: 0,
    })
    .unwrap()
}

fn reseal_raw(payload_json: String) -> Vec<u8> {
    let raw = serde_json::value::RawValue::from_string(payload_json).unwrap();
    seal(&raw, 0).unwrap().1
}

/// Extract the inner JSON payload from a sealed `["<64-hex>",<payload>]` envelope.
fn unseal_payload(bytes: &[u8]) -> &str {
    let s = std::str::from_utf8(bytes).unwrap();
    &s[68..s.len() - 1]
}

fn sample_living_region(region_id: RegionId, tick: u64, day: u64) -> LivingRegion {
    let ecology =
        RegionEcology::at_carrying_capacity(elnath_worldgen::BiomeKind::MeadowValley, day as u32);
    let mut wildlife = BTreeMap::new();
    wildlife.insert(
        0,
        WildlifeStateDelta {
            state: WildlifeState::Alert,
            phase_ticks: 12,
            calm_ticks: 0,
            threat_level: 3_500,
            target_actor: Some(0),
            alarm_active: false,
        },
    );
    let mut plots_map = BTreeMap::new();
    plots_map.insert(0, TeaPlot::new(Cultivar::Yabukita, day as u32));

    let mut notices = NoticeBoard::new();
    notices
        .post(
            NoticeCard {
                id: 1,
                kind: NoticeKind::Commission,
                author: NoticeAuthor::Player(0),
                item: ItemKind::Pot,
                quantity: 2,
                min_quality: 50,
                price_coins: 200,
                region_id,
                origin_biome: None,
                posted_day: day,
                expiry_day: day + 3,
            },
            day,
        )
        .unwrap();

    let mut broadsheets = BroadsheetArchive::new();
    let headlines = HeadlineList::from_slice(&[HeadlineEntry {
        template: BroadsheetTemplate::CraftMasterwork,
        subject: 0,
        secondary: 1,
        value: 85,
        salience: 720,
    }])
    .unwrap();
    broadsheets
        .push(BroadsheetIssue {
            issue: 1,
            day,
            region: [region_id.x, region_id.z],
            edition: EditionKind::Daily,
            headlines,
        })
        .unwrap();

    let clues = vec![
        ClueSpec {
            id: ClueId(1),
            channel: ClueChannel::Dialogue,
            fact_id: FactId(1),
            prerequisite: None,
            unlocks_twist: true,
        },
        ClueSpec {
            id: ClueId(2),
            channel: ClueChannel::CraftInspection,
            fact_id: FactId(2),
            prerequisite: None,
            unlocks_twist: true,
        },
        ClueSpec {
            id: ClueId(3),
            channel: ClueChannel::EnvironmentObservation,
            fact_id: FactId(3),
            prerequisite: None,
            unlocks_twist: true,
        },
    ];
    let active_arc = ActiveArc::start(
        1,
        [region_id.x, region_id.z],
        day,
        clues,
        ResolutionPath::Dialogue.bit() | ResolutionPath::Craft.bit(),
        2,
        &[],
    )
    .unwrap();
    let mut arc = RegionArcSlot::default();
    arc.set_active(active_arc).unwrap();

    let duels = Duels {
        next_duel_id: 2,
        offers: vec![DuelOfferRecord {
            duel_id: 2,
            challenger: 0,
            opponent: 1,
            expires_tick: tick + 600,
        }],
        active: vec![ActiveDuel {
            duel_id: 1,
            challenger: 0,
            opponent: 1,
            started_tick: tick,
        }],
    };

    LivingRegion {
        rev: LIVING_REV,
        wilds: Wilds {
            ecology: Some(ecology),
            pressure_today: HarvestPressure::default(),
            moved: BTreeMap::new(),
            states: WildlifeSnapshot {
                active_deltas: wildlife,
            },
        },
        plots: Plots {
            plots: plots_map,
            owners: BTreeMap::from([(0, 0)]),
        },
        civics: Civics {
            notices,
            broadsheets,
            arc,
            notice_escrows: BTreeMap::from([(
                1,
                NoticeEscrow {
                    poster: 0,
                    coins: 200,
                    delivered: 0,
                },
            )]),
            next_notice_id: 1,
            ..Civics::default()
        },
        duels,
    }
}

#[test]
fn legacy_checkpoints_and_e24e76e_recording_stay_byte_identical() {
    let region_bytes = include_bytes!("fixtures/248fc13-region.json");
    let atlas_bytes = include_bytes!("fixtures/248fc13-atlas.json");

    let sim = Simulation::restore(&hamlet_seed3(), region_bytes).unwrap();
    assert_eq!(sim.living_rev(), 0);
    assert!(sim.living().is_empty());
    assert_eq!(sim.save().unwrap(), region_bytes);

    let atlas = Atlas::restore(village, atlas_bytes).unwrap();
    assert_eq!(atlas.living_rev(), 0);
    assert_eq!(atlas.region([0, 0]).unwrap().save().unwrap(), region_bytes);
    assert_eq!(atlas.save().unwrap(), atlas_bytes);

    let fixture_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/e24e76e-session.json");
    let original_session = std::fs::read(&fixture_path).unwrap();
    let replayed = SessionJournal::load_verified(&fixture_path, generate).unwrap();
    assert!(replayed.tick() >= 15_000);
    assert_eq!(replayed.living_rev(), 0);
    let tmp = std::env::temp_dir().join(format!(
        "elnath-s0-e24e76e-roundtrip-{}.json",
        std::process::id()
    ));
    replayed.save(&tmp).unwrap();
    let resaved = std::fs::read(&tmp).unwrap();
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(resaved, original_session);
}

#[test]
fn untouched_living_region_adds_zero_bytes() {
    let bundle = generate(RegionId {
        seed: 8,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    for _ in 0..TICKS_PER_SECOND {
        sim.step(&[RegionIntent::Gather, RegionIntent::Move([50, 0, 0])])
            .unwrap();
    }
    sim.step(&[RegionIntent::Dodge([1, 0])]).unwrap();
    let sim_json = String::from_utf8(sim.save().unwrap()).unwrap();
    for forbidden in [
        "\"living\"",
        "\"living_rev\"",
        "\"specialization\"",
        "\"session\"",
        "\"fighter\"",
        "\"belt\"",
    ] {
        assert!(
            !sim_json.contains(forbidden),
            "unexpected {forbidden} in region save"
        );
    }

    let mut atlas = Atlas::new(8, 2, generate).unwrap();
    assert_eq!(atlas.living_rev(), 0);
    for _ in 0..TICKS_PER_SECOND {
        atlas.step(&[RegionIntent::Gather]).unwrap();
    }
    let atlas_json = String::from_utf8(atlas.save().unwrap()).unwrap();
    assert!(!atlas_json.contains("\"living\""));
    assert!(!atlas_json.contains("\"living_rev\""));
    assert_eq!(atlas.digest().unwrap(), atlas.digest_uncached().unwrap());

    // Opting in via Atlas::enable_living() persists living_rev and rejects unknown revisions.
    atlas.enable_living();
    assert_eq!(atlas.living_rev(), LIVING_REV);
    let opted_bytes = atlas.save().unwrap();
    let opted_str = String::from_utf8(opted_bytes.clone()).unwrap();
    assert!(opted_str.contains("\"living_rev\":1"));
    let restored = Atlas::restore(generate, &opted_bytes).unwrap();
    assert_eq!(restored.living_rev(), LIVING_REV);
    assert_eq!(restored.save().unwrap(), opted_bytes);

    let forged_payload = unseal_payload(&opted_bytes).replacen(
        "\"living_rev\":1",
        &format!("\"living_rev\":{}", LIVING_REV + 1),
        1,
    );
    let forged = reseal_raw(forged_payload);
    assert_eq!(
        Atlas::restore(generate, &forged).err(),
        Some("Unsupported living revision")
    );
}

#[test]
fn every_new_intent_still_returns_not_yet_implemented() {
    let bundle = hamlet_seed3();
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    let before_digest = sim.digest().unwrap();

    let all_stubbed = [
        RegionIntent::UseSkill {
            skill: PRIMITIVE_LIGHT_STRIKE,
            target: Some(Target::Actor(1)),
            aim: [1, 0],
        },
        RegionIntent::CraftAction {
            recipe: RECIPE_BLADE,
            step: CraftStep::Start,
            option: StepOption::None,
            catalyst: CraftCatalyst::None,
        },
        RegionIntent::AdvanceClass {
            class: CLASS_VANGUARD,
            confirm: true,
        },
        RegionIntent::SetFocus {
            slot: 0,
            discipline: Some(DISCIPLINE_SMITHING),
        },
        RegionIntent::DuelAccept {
            challenger: 1,
            duel_id: 1,
        },
        RegionIntent::TogglePvp { enabled: true },
        RegionIntent::DuelOffer { opponent: 1 },
        RegionIntent::InscribeScroll {
            belt: 0,
            delivery: Delivery::Thrust,
            footwork: Footwork::Planted,
            trigger: Trigger::Immediate,
            catalyst: ForgeCatalyst::None,
            follow_up: FollowUp::None,
        },
        RegionIntent::UseTechnique {
            belt: 0,
            target: Some(Target::Actor(1)),
            aim: [1, 0],
        },
        RegionIntent::TendPlot {
            plot: 0,
            action: PlotAction::Plant(Cultivar::Yabukita),
        },
        RegionIntent::TendPlot {
            plot: 1,
            action: PlotAction::Shade(true),
        },
        RegionIntent::InvestigateClue { clue: ClueId(1) },
        RegionIntent::ResolveArc {
            path: ResolutionPath::SharedTea,
        },
        RegionIntent::PostNotice {
            kind: NoticeKind::Commission,
            wanted: ItemKind::Pot,
            quantity: 2,
            min_quality: 40,
        },
    ];

    for intent in all_stubbed {
        assert_eq!(intent.cadence(), IntentCadence::OneShot);
        assert!(intent.is_one_shot());
        assert_eq!(sim.check(0, intent), Err(NOT_YET_IMPLEMENTED), "{intent:?}");
        assert_eq!(sim.step(&[intent]), Err(NOT_YET_IMPLEMENTED), "{intent:?}");
    }
    assert_eq!(sim.tick(), 0);
    assert_eq!(sim.digest().unwrap(), before_digest);

    // Payload bounds are validated before NOT_YET_IMPLEMENTED.
    let invalid = [
        (
            RegionIntent::SetFocus {
                slot: 3,
                discipline: None,
            },
            "Focus slot out of range",
        ),
        (
            RegionIntent::DuelOffer { opponent: 0 },
            "Invalid duel opponent",
        ),
        (
            RegionIntent::DuelOffer { opponent: 9 },
            "Invalid duel opponent",
        ),
        (
            RegionIntent::InscribeScroll {
                belt: 4,
                delivery: Delivery::Thrust,
                footwork: Footwork::Planted,
                trigger: Trigger::Immediate,
                catalyst: ForgeCatalyst::None,
                follow_up: FollowUp::None,
            },
            "Technique belt slot out of range",
        ),
        (
            RegionIntent::UseTechnique {
                belt: 4,
                target: None,
                aim: [1, 0],
            },
            "Technique belt slot out of range",
        ),
        (
            RegionIntent::UseTechnique {
                belt: 0,
                target: None,
                aim: [0, 0],
            },
            "Technique aim needs a direction",
        ),
        (
            RegionIntent::TendPlot {
                plot: 8,
                action: PlotAction::Water,
            },
            "Plot index out of range",
        ),
        (
            RegionIntent::InvestigateClue { clue: ClueId(0) },
            "Invalid clue id",
        ),
        (
            RegionIntent::PostNotice {
                kind: NoticeKind::Commission,
                wanted: ItemKind::Pot,
                quantity: 0,
                min_quality: 50,
            },
            "Notice quantity out of range",
        ),
        (
            RegionIntent::PostNotice {
                kind: NoticeKind::TeaGathering,
                wanted: ItemKind::Pot,
                quantity: 1,
                min_quality: 0,
            },
            "Notice quantity out of range",
        ),
        (
            RegionIntent::PostNotice {
                kind: NoticeKind::Commission,
                wanted: ItemKind::Pot,
                quantity: 1,
                min_quality: MAX_QUALITY + 1,
            },
            "Notice quality out of range",
        ),
    ];
    for (intent, expected) in invalid {
        assert_eq!(sim.check(0, intent), Err(expected), "{intent:?}");
    }

    // Views compose cleanly on an untouched simulation.
    let mastery = sim.owner_mastery(0).unwrap();
    assert!(mastery.fighter.in_sanctuary);
    assert_eq!(mastery.fighter.hp, MAX_FIGHTER_HP);
    assert_eq!(sim.owner_mastery(9), None);
    let board = sim.region_board();
    assert_eq!(board, RegionBoard::default());
}

fn with_living(payload: &str, living_json: &str) -> String {
    format!(
        "{},\"living\":{living_json}}}",
        payload.strip_suffix('}').unwrap()
    )
}

#[test]
fn region_board_into_reuses_buffers_across_populated_and_empty_regions() {
    let region_id = RegionId {
        seed: 8,
        x: 0,
        z: 0,
    };
    let bundle = generate(region_id).unwrap();
    let empty = Simulation::new(&bundle, 2).unwrap();
    let living = sample_living_region(region_id, empty.tick(), empty.clock().day);
    let saved = empty.save().unwrap();
    let payload = with_living(
        unseal_payload(&saved),
        &serde_json::to_string(&living).unwrap(),
    );
    let populated = Simulation::restore(&bundle, &reseal_raw(payload)).unwrap();
    let expected = populated.region_board();
    assert_eq!(expected.wilds.wildlife[0].threat_level, 3_500);
    assert_eq!(expected.plots.plots[0].1, living.plots.plots[&0]);
    assert_eq!(expected.plots.owners, [(0, 0)]);
    assert_eq!(expected.duels.offers, living.duels.offers);
    assert_eq!(expected.duels.active, living.duels.active);
    assert_eq!(expected.civics.notices, living.civics.notices.cards());
    assert_eq!(
        expected.civics.latest_broadsheet.as_ref(),
        living.civics.broadsheets.latest()
    );
    assert!(expected.civics.arc_phase.is_some());

    let buffers = |board: &RegionBoard| {
        (
            board.wilds.wildlife.as_ptr(),
            board.plots.plots.as_ptr(),
            board.plots.owners.as_ptr(),
            board.duels.offers.as_ptr(),
            board.duels.active.as_ptr(),
            board.civics.notices.as_ptr(),
        )
    };
    let mut out = RegionBoard::default();
    populated.region_board_into(&mut out);
    assert_eq!(out, expected);
    let warmed = buffers(&out);
    for sim in [&populated, &empty, &populated] {
        sim.region_board_into(&mut out);
        assert_eq!(out, sim.region_board());
        assert_eq!(buffers(&out), warmed);
    }
}

#[test]
fn region_delta_and_encoded_delta_match_with_living_state() {
    let region_id = RegionId {
        seed: 8,
        x: 0,
        z: 0,
    };
    let bundle = generate(region_id).unwrap();
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    for _ in 0..TICKS_PER_SECOND {
        sim.step(&[]).unwrap();
    }
    let tick = sim.tick();
    let day = sim.clock().day;
    let living = sample_living_region(region_id, tick, day);

    // Populate Crafter's new fields too (specialization, craft session, fighter, belt).
    let reg = RulesRegistry::builtin();
    let mut specialization = CharacterSpecialization::default();
    let mut disciplines = Disciplines::default();
    disciplines.practise(DISCIPLINE_SMITHING, 4, reg).unwrap();
    specialization
        .class_progress
        .switch_tier1(CLASS_ARTISAN, &disciplines, ActivityLock::None, reg)
        .unwrap();
    specialization
        .focus
        .set_slot(0, Some(DISCIPLINE_SMITHING), ActivityLock::None, reg)
        .unwrap();

    let session = CraftSession::start(
        CraftSessionConfig {
            recipe_id: RECIPE_BLADE,
            maker_id: Maker::Actor(0),
            started_tick: tick,
            dedication_level: 1,
            input_purities: InputPurities::new(&[60, 60]).unwrap(),
            streak: 0,
            catalyst: CraftCatalyst::None,
        },
        reg,
    )
    .unwrap();

    let fighter = Fighter {
        pvp_opted_in: true,
        duel_id: Some(1),
        hp: 850,
        ..Default::default()
    };

    let scroll = TechniqueScroll::inscribe(
        SkillRecipe::from_slots(
            Delivery::Thrust,
            Footwork::Planted,
            Trigger::Immediate,
            ForgeCatalyst::None,
            FollowUp::None,
        ),
        Maker::Actor(0),
        tick,
        reg,
    )
    .unwrap();
    let mut belt = TechniqueBelt::default();
    belt.set(0, Some(scroll)).unwrap();

    // Build a canonical Crafter JSON via serde_json::from_value -> Crafter -> to_string
    // so field serialization order matches Crafter::serialize exactly.
    let sim_saved = sim.save().unwrap();
    let sim_payload = unseal_payload(&sim_saved);
    let orig_crafter0 = serde_json::to_string(&Crafter::default()).unwrap();
    let mut crafter_val = serde_json::to_value(Crafter::default()).unwrap();
    crafter_val["disciplines"] = serde_json::to_value(&disciplines).unwrap();
    crafter_val["specialization"] = serde_json::to_value(&specialization).unwrap();
    crafter_val["session"] = serde_json::to_value(session).unwrap();
    // The inputs of a running session stay in the pack.
    let mut pack = Inventory::default();
    for kind in [ItemKind::Ore, ItemKind::Reed] {
        pack.add(Item::raw_with_purity(kind, 60)).unwrap();
    }
    crafter_val["inventory"] = serde_json::to_value(pack).unwrap();
    crafter_val["fighter"] = serde_json::to_value(fighter).unwrap();
    crafter_val["belt"] = serde_json::to_value(&belt).unwrap();
    let populated_crafter: Crafter = serde_json::from_value(crafter_val).unwrap();
    let populated_crafter_json = serde_json::to_string(&populated_crafter).unwrap();
    assert!(sim_payload.contains(&orig_crafter0));

    let living_json = serde_json::to_string(&living).unwrap();
    let with_crafter = sim_payload.replacen(&orig_crafter0, &populated_crafter_json, 1);
    let state_with_living = with_living(&with_crafter, &living_json);
    let bytes = reseal_raw(state_with_living.clone());
    let restored = Simulation::restore(&bundle, &bytes).unwrap();
    assert_eq!(restored.living(), &living);
    assert_eq!(restored.save().unwrap(), bytes);

    // Check views reflect the populated state.
    let mastery = restored.owner_mastery(0).unwrap();
    assert_eq!(mastery.progression.specialization, specialization);
    assert_eq!(mastery.mastery.active_recipe, Some(RECIPE_BLADE));
    assert_eq!(mastery.fighter.hp, 850);
    assert!(mastery.fighter.pvp_opted_in);
    assert!(mastery.belt.slots[0].is_some());
    let board = restored.region_board();
    assert_eq!(board.living_rev, LIVING_REV);
    assert_eq!(board.wilds.wildlife.len(), 1);
    assert_eq!(board.plots.plots.len(), 1);
    assert_eq!(board.civics.notices.len(), 1);
    assert!(board.civics.latest_broadsheet.is_some());
    assert_eq!(board.duels.active.len(), 1);

    // Inject the populated living state into an Atlas save so RegionDelta and EncodedDelta
    // are both exercised across active stepping, unload_dormant, and rebuild.
    let mut atlas = Atlas::new(8, 2, generate).unwrap();
    for _ in 0..TICKS_PER_SECOND {
        atlas.step(&[]).unwrap();
    }
    atlas.enable_living();
    let atlas_saved = atlas.save().unwrap();
    let atlas_payload = unseal_payload(&atlas_saved);
    let atlas_with_crafter = atlas_payload.replacen(&orig_crafter0, &populated_crafter_json, 1);
    let marker = "}]],\"living_rev\":1}";
    assert!(atlas_with_crafter.ends_with(marker));
    let atlas_with_living = format!(
        "{},\"living\":{living_json}}}]],\"living_rev\":1}}",
        atlas_with_crafter.strip_suffix(marker).unwrap()
    );
    let atlas_bytes = reseal_raw(atlas_with_living);

    let mut loaded = Atlas::restore(generate, &atlas_bytes).unwrap();
    assert_eq!(loaded.digest().unwrap(), loaded.digest_uncached().unwrap());
    assert_eq!(loaded.save().unwrap(), atlas_bytes);
    assert_eq!(loaded.region([0, 0]).unwrap().living(), &living);

    // Step across ticks (including a full second) and verify EncodedDelta == RegionDelta.
    for _ in 0..(TICKS_PER_SECOND + 5) {
        loaded.step(&[]).unwrap();
        assert_eq!(loaded.digest().unwrap(), loaded.digest_uncached().unwrap());
    }
    let after_bytes = loaded.save().unwrap();
    let reloaded = Atlas::restore(generate, &after_bytes).unwrap();
    assert_eq!(reloaded.digest().unwrap(), loaded.digest().unwrap());
    assert_eq!(reloaded.save().unwrap(), after_bytes);
    // Loading the stored region leaves no stale digest behind.
    assert!(reloaded.region([0, 0]).is_some());
    assert_eq!(
        reloaded.digest().unwrap(),
        reloaded.digest_uncached().unwrap()
    );
    let again = Atlas::restore(generate, &reloaded.save().unwrap()).unwrap();
    assert_eq!(again.digest().unwrap(), reloaded.digest_uncached().unwrap());
    // Living state from a revision that has none, alone and inside an atlas.
    let (from, to) = ("\"living\":{\"rev\":1,", "\"living\":{");
    for saved in [&bytes, &after_bytes] {
        assert_eq!(unseal_payload(saved).matches(from).count(), 1);
    }
    let forged = reseal_raw(unseal_payload(&bytes).replace(from, to));
    assert_eq!(
        Simulation::restore(&bundle, &forged).err(),
        Some("Invalid checkpoint population")
    );
    let forged = reseal_raw(unseal_payload(&after_bytes).replace(from, to));
    assert_eq!(
        Atlas::restore(generate, &forged).err(),
        Some("Mismatched living revision")
    );

    // Verify adopt() rejects forged living/fighter/belt fields (never silent repair).
    for (label, from, to) in [
        (
            "bad living rev",
            format!("\"living\":{{\"rev\":{LIVING_REV}"),
            format!("\"living\":{{\"rev\":{}", LIVING_REV + 1),
        ),
        (
            "future plot day",
            format!("\"last_updated_day\":{day}"),
            "\"last_updated_day\":99".to_string(),
        ),
        (
            "bad duel opponent",
            "\"duel_id\":2,\"challenger\":0,\"opponent\":1".to_string(),
            "\"duel_id\":2,\"challenger\":0,\"opponent\":0".to_string(),
        ),
        (
            "fighter hp over max",
            "\"hp\":850".to_string(),
            format!("\"hp\":{}", MAX_FIGHTER_HP + 1),
        ),
        (
            "future belt scroll",
            format!("\"tick_inscribed\":{tick}"),
            "\"tick_inscribed\":99999".to_string(),
        ),
    ] {
        assert!(
            state_with_living.contains(&from),
            "test setup pattern {from:?} not found for {label}"
        );
        let bad = state_with_living.replacen(&from, &to, 1);
        let bad_bytes = reseal_raw(bad);
        assert_eq!(
            Simulation::restore(&bundle, &bad_bytes).err(),
            Some("Invalid checkpoint population"),
            "expected rejection for {label}"
        );
    }
}

#[test]
fn sanctuary_covers_every_building_stall_and_bridge_seed_sweep() {
    assert_eq!(SANCTUARY_MARGIN_MM, 8_000);
    let mut saw_settlement = 0usize;
    let mut saw_wilderness_point = 0usize;

    for seed in 0..16u64 {
        for coord in [[0, 0], [1, 0]] {
            let id = RegionId {
                seed,
                x: coord[0],
                z: coord[1],
            };
            let bundle = generate(id).unwrap();
            let sim = Simulation::new(&bundle, 1).unwrap();
            let settlement = &bundle.region.settlement;

            // Every building centre, corners, doorstep, bench, and 8 m margin.
            for (slot, building) in settlement.buildings.iter().enumerate() {
                saw_settlement += 1;
                let [bx, _, bz] = building.base.0;
                let hx = (building.size_mm[0] / 2) as i32;
                let hz = (building.size_mm[2] / 2) as i32;
                for pt in [
                    [bx, bz],
                    [bx - hx, bz - hz],
                    [bx + hx, bz + hz],
                    [bx + hx + SANCTUARY_MARGIN_MM, bz],
                    [bx, bz - hz - SANCTUARY_MARGIN_MM],
                ] {
                    assert!(
                        sim.in_sanctuary(pt),
                        "seed {seed} {coord:?}: building {slot} point {pt:?} outside sanctuary"
                    );
                }
                if let Some(door) = sim.doorstep(slot) {
                    assert!(sim.in_sanctuary(door), "seed {seed}: doorstep {door:?}");
                }
                if let Some(bench) = sim.bench(slot) {
                    assert!(sim.in_sanctuary(bench), "seed {seed}: bench {bench:?}");
                }
            }

            // Every road and plaza.
            for road in &settlement.roads {
                let [rx, _, rz] = road.centre.0;
                let hx = (road.size_xz_mm[0] / 2) as i32;
                let hz = (road.size_xz_mm[1] / 2) as i32;
                assert!(sim.in_sanctuary([rx, rz]));
                assert!(sim.in_sanctuary([rx - hx, rz - hz]));
                assert!(sim.in_sanctuary([rx + hx, rz + hz]));
            }
            if let Some(plaza) = &settlement.plaza {
                let [px, _, pz] = plaza.centre.0;
                let hx = (plaza.size_xz_mm[0] / 2) as i32;
                let hz = (plaza.size_xz_mm[1] / 2) as i32;
                assert!(sim.in_sanctuary([px, pz]));
                assert!(sim.in_sanctuary([px + hx + SANCTUARY_MARGIN_MM, pz]));
                assert!(sim.in_sanctuary([px, pz - hz - SANCTUARY_MARGIN_MM]));
            }

            // Stall and its exact 8 m margin.
            let [sx, _, sz] = sim.stall().0;
            assert!(sim.in_sanctuary([sx, sz]));
            assert!(sim.in_sanctuary([sx + SANCTUARY_MARGIN_MM, sz]));
            assert!(sim.in_sanctuary([sx, sz - SANCTUARY_MARGIN_MM]));

            // Flooded-road / bridge footprint in region [0, 0] only.
            if coord == [0, 0] {
                let bridge = sim
                    .flooded_road_footprint()
                    .expect("origin region [0, 0] must have flooded-road footprint");
                let mid = [
                    bridge.min[0] + (bridge.max[0] - bridge.min[0]) / 2,
                    bridge.min[1] + (bridge.max[1] - bridge.min[1]) / 2,
                ];
                for pt in [
                    bridge.min,
                    bridge.max,
                    mid,
                    [bridge.max[0] + SANCTUARY_MARGIN_MM, mid[1]],
                ] {
                    assert!(
                        sim.in_sanctuary(pt),
                        "seed {seed}: bridge point {pt:?} outside sanctuary"
                    );
                }
                let [cx, _, cz] = settlement.centre.0;
                assert!(sim.in_sanctuary([cx, cz]));
            } else {
                assert_eq!(sim.flooded_road_footprint(), None);
            }

            // Verify sanctuary does not trivially cover the entire 128 m region:
            // at least one far corner lies in non-sanctuary wilds.
            let max_edge = (i32::from(bundle.region.side) - 1) * bundle.region.spacing_mm as i32;
            let corners = [[0, 0], [max_edge, 0], [0, max_edge], [max_edge, max_edge]];
            if corners.iter().any(|&c| !sim.in_sanctuary(c)) {
                saw_wilderness_point += 1;
            }
        }
    }

    assert!(
        saw_settlement > 0,
        "expected generated settlements in seed sweep"
    );
    assert_eq!(
        saw_wilderness_point, 32,
        "every 128 m generated region should retain non-sanctuary wilderness outside town"
    );
}

/// A save from before living rules, restored by a server that turns them on.
#[test]
fn an_upgraded_atlas_keeps_its_cached_digest_equal_to_a_full_one() {
    let mut legacy = Atlas::new(8, 1, generate).unwrap();
    for _ in 0..TICKS_PER_SECOND {
        legacy.step(&[RegionIntent::Gather]).unwrap();
    }
    let mut atlas = Atlas::restore(generate, &legacy.save().unwrap()).unwrap();
    let check = |atlas: &Atlas, when: &str| {
        let cached = atlas.digest().unwrap();
        assert_eq!(cached, atlas.digest_uncached().unwrap(), "{when}");
        let restored = Atlas::restore(generate, &atlas.save().unwrap()).unwrap();
        assert_eq!(restored.digest().unwrap(), cached, "{when}");
        assert!(restored.region([0, 0]).is_some());
        assert_eq!(restored.digest().unwrap(), cached, "{when}, loaded");
        assert_eq!(restored.digest_uncached().unwrap(), cached, "{when}");
    };
    check(&atlas, "restored");
    atlas.enable_living();
    check(&atlas, "enabled");
    assert_eq!(atlas.region([0, 0]).unwrap().living_rev(), LIVING_REV);
    check(&atlas, "loaded");
    for _ in 0..TICKS_PER_SECOND {
        atlas.step(&[RegionIntent::Move([0; 3])]).unwrap();
    }
    check(&atlas, "stepped");
}
