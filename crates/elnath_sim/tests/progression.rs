//! Acceptance suite for Live-Wiring Slice 1A (Classes & Focus).
#[path = "support/village.rs"]
#[allow(dead_code)]
mod village;

use elnath_core::craft_session::{
    Catalyst as CraftCatalyst, CraftSession, CraftSessionConfig, InputPurities,
};
use elnath_core::specialization::{
    ActivityLock, CharacterSpecialization, SpecializationError, discipline_dedication_level,
};
use elnath_sim::*;
use elnath_worldgen::generate;
use village::{COTTAGE, FORGE, toward, village};

fn village_source(id: RegionId) -> Result<WorldBundle, &'static str> {
    village(id).map_err(|_| "invalid village")
}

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

fn walk_to(atlas: &mut Atlas, target: [i32; 2]) {
    for _ in 0..800 {
        let at = atlas.whereabouts(0).unwrap().0;
        let Some(step) = toward(atlas.region(at).unwrap(), target) else {
            return;
        };
        atlas.step(&[step]).unwrap();
    }
    panic!("actor 0 never reached {target:?}");
}

fn gather_once(atlas: &mut Atlas) {
    let at = atlas.whereabouts(0).unwrap().0;
    let duration = atlas
        .region(at)
        .unwrap()
        .task_ticks(0, Task::Gather)
        .unwrap();
    for _ in 0..duration {
        atlas.step(&[RegionIntent::Gather]).unwrap();
    }
}

fn craft_once(atlas: &mut Atlas, kind: ItemKind) {
    let at = atlas.whereabouts(0).unwrap().0;
    let duration = atlas
        .region(at)
        .unwrap()
        .task_ticks(0, Task::Craft(kind))
        .unwrap();
    for _ in 0..duration {
        atlas.step(&[RegionIntent::Craft(kind)]).unwrap();
    }
}

/// Build a living-enabled standalone `Simulation` whose actor 0 starts with
/// the given `Crafter` state (used to seed `DISCIPLINE_COMBAT`, which awaits
/// Slice 2A, and combat/craft activity locks).
fn sim_with_crafter(bundle: &WorldBundle, crafter: &Crafter) -> Simulation {
    let mut sim = Simulation::new(bundle, 2).unwrap();
    sim.enable_living();
    let saved = sim.save().unwrap();
    let payload = unseal_payload(&saved);
    let orig = serde_json::to_string(&Crafter::default()).unwrap();
    let populated = serde_json::to_string(crafter).unwrap();
    assert!(payload.contains(&orig));
    let replaced = payload.replacen(&orig, &populated, 1);
    let bytes = reseal_raw(replaced);
    Simulation::restore(bundle, &bytes).unwrap()
}

fn crafter_with(
    disciplines: &Disciplines,
    specialization: &CharacterSpecialization,
    session: Option<CraftSession>,
    fighter: Fighter,
) -> Crafter {
    let mut val = serde_json::to_value(Crafter::default()).unwrap();
    val["disciplines"] = serde_json::to_value(disciplines).unwrap();
    val["specialization"] = serde_json::to_value(specialization).unwrap();
    if let Some(session) = session {
        val["session"] = serde_json::to_value(session).unwrap();
        // The inputs of a running session stay in the pack.
        let mut pack = Inventory::default();
        for kind in [ItemKind::Ore, ItemKind::Reed] {
            pack.add(Item::raw_with_purity(kind, 50)).unwrap();
        }
        val["inventory"] = serde_json::to_value(pack).unwrap();
    }
    val["fighter"] = serde_json::to_value(fighter).unwrap();
    serde_json::from_value(val).unwrap()
}

#[test]
fn a_new_character_picks_a_tier_1_class_and_focus() {
    let mut atlas = Atlas::new(3, 1, village_source).unwrap();
    atlas.enable_living();
    assert_eq!(atlas.living_rev(), LIVING_REV);
    assert_eq!(atlas.region([0, 0]).unwrap().living_rev(), LIVING_REV);

    // Pick Tier-1 Vanguard without needing permanent confirmation.
    atlas
        .step(&[RegionIntent::AdvanceClass {
            class: CLASS_VANGUARD,
            confirm: false,
        }])
        .unwrap();
    let mastery = atlas.region([0, 0]).unwrap().owner_mastery(0).unwrap();
    assert_eq!(
        mastery
            .progression
            .specialization
            .class_progress
            .active_class(),
        Some(CLASS_VANGUARD)
    );
    assert!(
        mastery
            .progression
            .specialization
            .class_progress
            .permanent_lineage()
            .is_empty()
    );

    // Switch freely to Tier-1 Artisan.
    atlas
        .step(&[RegionIntent::AdvanceClass {
            class: CLASS_ARTISAN,
            confirm: false,
        }])
        .unwrap();
    let mastery = atlas.region([0, 0]).unwrap().owner_mastery(0).unwrap();
    assert_eq!(
        mastery
            .progression
            .specialization
            .class_progress
            .active_class(),
        Some(CLASS_ARTISAN)
    );

    // Equip all three focus slots (including data-only Hairstyling), then clear slot 2.
    for (slot, disc) in [
        (0u8, Some(DISCIPLINE_FORAGING)),
        (1u8, Some(DISCIPLINE_SMITHING)),
        (2u8, Some(DISCIPLINE_HAIRSTYLING)),
    ] {
        atlas
            .step(&[RegionIntent::SetFocus {
                slot,
                discipline: disc,
            }])
            .unwrap();
    }
    let slots = *atlas
        .region([0, 0])
        .unwrap()
        .owner_mastery(0)
        .unwrap()
        .progression
        .specialization
        .focus
        .slots();
    assert_eq!(
        slots,
        [
            Some(DISCIPLINE_FORAGING),
            Some(DISCIPLINE_SMITHING),
            Some(DISCIPLINE_HAIRSTYLING),
        ]
    );

    atlas
        .step(&[RegionIntent::SetFocus {
            slot: 2,
            discipline: None,
        }])
        .unwrap();
    assert_eq!(
        *atlas
            .region([0, 0])
            .unwrap()
            .owner_mastery(0)
            .unwrap()
            .progression
            .specialization
            .focus
            .slots(),
        [Some(DISCIPLINE_FORAGING), Some(DISCIPLINE_SMITHING), None]
    );

    // Plain Gather at living_rev >= 1 awards 1 Foraging discipline XP.
    walk_to(&mut atlas, [16_000, 16_000]); // grass -> Reed
    gather_once(&mut atlas);
    assert_eq!(
        atlas
            .region([0, 0])
            .unwrap()
            .disciplines(0)
            .unwrap()
            .xp(DISCIPLINE_FORAGING),
        1
    );

    // Gather Ore + Reed and plain-craft a Blade at the Forge -> +1 Smithing XP,
    // without applying compute_discipline_modifiers to plain Craft quality.
    walk_to(&mut atlas, [24_000, 16_000]); // rock -> Ore
    gather_once(&mut atlas);
    walk_to(&mut atlas, [FORGE[0], FORGE[1] + 3_500]);
    craft_once(&mut atlas, ItemKind::Blade);

    let sim = atlas.region([0, 0]).unwrap();
    assert_eq!(sim.disciplines(0).unwrap().xp(DISCIPLINE_FORAGING), 2);
    assert_eq!(sim.disciplines(0).unwrap().xp(DISCIPLINE_SMITHING), 1);
    assert_eq!(
        discipline_dedication_level(
            sim.disciplines(0).unwrap(),
            DISCIPLINE_FORAGING,
            RulesRegistry::builtin(),
        ),
        1
    );
    let blade = sim
        .inventory(0)
        .unwrap()
        .items()
        .iter()
        .find(|item| item.kind == ItemKind::Blade)
        .expect("crafted blade");
    // Plain Craft quality stays on the legacy baseline formula (streak 1, skill lv 0).
    let expected = Item::crafted(ItemKind::Blade, Maker::Actor(0), 0, 0, 1);
    assert_eq!(
        blade.provenance.unwrap().quality,
        expected.provenance.unwrap().quality
    );

    // Gather Clay + Reed and plain-craft an HerbalTonic at the Cottage -> +1 Alchemy XP.
    walk_to(&mut atlas, [8_000, 16_000]); // dirt -> Clay
    gather_once(&mut atlas);
    walk_to(&mut atlas, [16_000, 16_000]); // grass -> Reed
    gather_once(&mut atlas);
    walk_to(&mut atlas, [COTTAGE[0], COTTAGE[1] + 3_500]);
    craft_once(&mut atlas, ItemKind::HerbalTonic);
    assert_eq!(
        atlas
            .region([0, 0])
            .unwrap()
            .disciplines(0)
            .unwrap()
            .xp(DISCIPLINE_ALCHEMY),
        1
    );

    assert_eq!(atlas.digest().unwrap(), atlas.digest_uncached().unwrap());
}

#[test]
fn permanent_class_needs_confirmation() {
    let bundle = hamlet_seed3();
    let reg = RulesRegistry::builtin();

    // Seed DISCIPLINE_SMITHING Lv 2 (5 XP) and DISCIPLINE_COMBAT Lv 1 (2 XP)
    // because live Combat XP arrives in Slice 2A.
    let mut disciplines = Disciplines::default();
    disciplines.practise(DISCIPLINE_SMITHING, 5, reg).unwrap();
    disciplines.practise(DISCIPLINE_COMBAT, 2, reg).unwrap();
    let crafter = crafter_with(
        &disciplines,
        &CharacterSpecialization::default(),
        None,
        Fighter::default(),
    );
    let mut sim = sim_with_crafter(&bundle, &crafter);

    // Pick Tier-1 parent Artisan first.
    sim.step(&[RegionIntent::AdvanceClass {
        class: CLASS_ARTISAN,
        confirm: false,
    }])
    .unwrap();
    assert_eq!(
        sim.owner_mastery(0)
            .unwrap()
            .progression
            .specialization
            .class_progress
            .active_class(),
        Some(CLASS_ARTISAN)
    );

    // Tier-2 Bladesmith without confirm: true must fail and mutate nothing.
    let before_digest = sim.digest().unwrap();
    let before_tick = sim.tick();
    assert_eq!(
        sim.step(&[RegionIntent::AdvanceClass {
            class: CLASS_BLADESMITH,
            confirm: false,
        }]),
        Err(SpecializationError::ConfirmationRequired.as_str())
    );
    assert_eq!(sim.tick(), before_tick);
    assert_eq!(sim.digest().unwrap(), before_digest);
    assert_eq!(
        sim.owner_mastery(0)
            .unwrap()
            .progression
            .specialization
            .class_progress
            .active_class(),
        Some(CLASS_ARTISAN)
    );

    // Second explicit press with confirm: true succeeds permanently.
    sim.step(&[RegionIntent::AdvanceClass {
        class: CLASS_BLADESMITH,
        confirm: true,
    }])
    .unwrap();
    let progress = sim
        .owner_mastery(0)
        .unwrap()
        .progression
        .specialization
        .class_progress;
    assert_eq!(progress.active_class(), Some(CLASS_BLADESMITH));
    assert_eq!(
        progress.permanent_lineage(),
        &[CLASS_ARTISAN, CLASS_BLADESMITH]
    );

    // Switching back to Tier-1 is now permanently locked and mutates nothing.
    let locked_digest = sim.digest().unwrap();
    let locked_tick = sim.tick();
    assert_eq!(
        sim.step(&[RegionIntent::AdvanceClass {
            class: CLASS_VANGUARD,
            confirm: true,
        }]),
        Err(SpecializationError::AlreadyAtTier2Plus.as_str())
    );
    assert_eq!(sim.tick(), locked_tick);
    assert_eq!(sim.digest().unwrap(), locked_digest);
}

#[test]
fn rejected_class_change_mutates_nothing() {
    let bundle = hamlet_seed3();
    let reg = RulesRegistry::builtin();

    // 1. Rev-0 gate still refuses valid AdvanceClass and SetFocus.
    let mut rev0 = Simulation::new(&bundle, 2).unwrap();
    let rev0_digest = rev0.digest().unwrap();
    assert_eq!(
        rev0.step(&[RegionIntent::AdvanceClass {
            class: CLASS_VANGUARD,
            confirm: false,
        }]),
        Err(NOT_YET_IMPLEMENTED)
    );
    assert_eq!(
        rev0.step(&[RegionIntent::SetFocus {
            slot: 0,
            discipline: Some(DISCIPLINE_FORAGING),
        }]),
        Err(NOT_YET_IMPLEMENTED)
    );
    assert_eq!(rev0.tick(), 0);
    assert_eq!(rev0.digest().unwrap(), rev0_digest);

    // 2. Unknown class, missing parent, insufficient prerequisites, bad/duplicate focus.
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    sim.enable_living();

    let assert_unchanged = |sim: &mut Simulation, intent: RegionIntent, expected: &'static str| {
        let before_tick = sim.tick();
        let before_digest = sim.digest().unwrap();
        let before_mastery = sim.owner_mastery(0).unwrap();
        assert_eq!(sim.check(0, intent), Err(expected), "{intent:?}");
        assert_eq!(sim.step(&[intent]), Err(expected), "{intent:?}");
        assert_eq!(sim.tick(), before_tick);
        assert_eq!(sim.digest().unwrap(), before_digest);
        assert_eq!(sim.owner_mastery(0).unwrap(), before_mastery);
    };

    assert_unchanged(
        &mut sim,
        RegionIntent::AdvanceClass {
            class: ClassId(999),
            confirm: true,
        },
        "Unknown class",
    );
    assert_unchanged(
        &mut sim,
        RegionIntent::AdvanceClass {
            class: CLASS_BLADESMITH,
            confirm: true,
        },
        SpecializationError::MissingParentClass {
            required: CLASS_ARTISAN,
            current: None,
        }
        .as_str(),
    );

    // Pick Artisan, then try Bladesmith without required discipline levels.
    sim.step(&[RegionIntent::AdvanceClass {
        class: CLASS_ARTISAN,
        confirm: false,
    }])
    .unwrap();
    assert_unchanged(
        &mut sim,
        RegionIntent::AdvanceClass {
            class: CLASS_BLADESMITH,
            confirm: true,
        },
        SpecializationError::InsufficientDisciplineLevel {
            discipline: DISCIPLINE_SMITHING,
            required: 2,
            current: 0,
        }
        .as_str(),
    );

    // Duplicate focus slot and out-of-range focus slot mutate nothing.
    sim.step(&[RegionIntent::SetFocus {
        slot: 0,
        discipline: Some(DISCIPLINE_FORAGING),
    }])
    .unwrap();
    assert_unchanged(
        &mut sim,
        RegionIntent::SetFocus {
            slot: 1,
            discipline: Some(DISCIPLINE_FORAGING),
        },
        SpecializationError::DuplicateFocusDiscipline(DISCIPLINE_FORAGING).as_str(),
    );
    assert_unchanged(
        &mut sim,
        RegionIntent::SetFocus {
            slot: 3,
            discipline: Some(DISCIPLINE_SMITHING),
        },
        "Focus slot out of range",
    );

    // 3. ActivityLock::Combat (in active duel / non-neutral combat action) blocks both intents.
    let combat_crafter = crafter_with(
        &Disciplines::default(),
        &CharacterSpecialization::default(),
        None,
        Fighter {
            duel_id: Some(1),
            ..Default::default()
        },
    );
    let mut combat_sim = sim_with_crafter(&bundle, &combat_crafter);
    let locked_err = SpecializationError::ActivityLocked(ActivityLock::Combat).as_str();
    assert_unchanged(
        &mut combat_sim,
        RegionIntent::AdvanceClass {
            class: CLASS_VANGUARD,
            confirm: false,
        },
        locked_err,
    );
    assert_unchanged(
        &mut combat_sim,
        RegionIntent::SetFocus {
            slot: 0,
            discipline: Some(DISCIPLINE_FORAGING),
        },
        locked_err,
    );

    // 4. ActivityLock::Craft (active CraftSession) blocks both intents.
    let session = CraftSession::start(
        CraftSessionConfig {
            recipe_id: RECIPE_BLADE,
            maker_id: Maker::Actor(0),
            started_tick: 0,
            dedication_level: 0,
            input_purities: InputPurities::new(&[50, 50]).unwrap(),
            streak: 0,
            catalyst: CraftCatalyst::None,
        },
        reg,
    )
    .unwrap();
    let craft_crafter = crafter_with(
        &Disciplines::default(),
        &CharacterSpecialization::default(),
        Some(session),
        Fighter::default(),
    );
    let mut craft_sim = sim_with_crafter(&bundle, &craft_crafter);
    assert_unchanged(
        &mut craft_sim,
        RegionIntent::AdvanceClass {
            class: CLASS_ARTISAN,
            confirm: false,
        },
        locked_err,
    );
    assert_unchanged(
        &mut craft_sim,
        RegionIntent::SetFocus {
            slot: 0,
            discipline: Some(DISCIPLINE_SMITHING),
        },
        locked_err,
    );
}

#[test]
fn class_and_focus_survive_save_and_border_crossing() {
    let mut atlas = Atlas::new(3, 1, village_source).unwrap();
    atlas.enable_living();

    // Pick class, set all 3 focus slots, and earn 1 Foraging XP.
    atlas
        .step(&[RegionIntent::AdvanceClass {
            class: CLASS_ARTISAN,
            confirm: false,
        }])
        .unwrap();
    atlas
        .step(&[RegionIntent::SetFocus {
            slot: 0,
            discipline: Some(DISCIPLINE_FORAGING),
        }])
        .unwrap();
    atlas
        .step(&[RegionIntent::SetFocus {
            slot: 1,
            discipline: Some(DISCIPLINE_SMITHING),
        }])
        .unwrap();
    atlas
        .step(&[RegionIntent::SetFocus {
            slot: 2,
            discipline: Some(DISCIPLINE_ALCHEMY),
        }])
        .unwrap();

    // Atlas save omits `"living"` in region delta while keeping `"living_rev":1` at Atlas level.
    let saved = atlas.save().unwrap();
    let saved_str = std::str::from_utf8(&saved).unwrap();
    assert!(saved_str.contains("\"living_rev\":1"));
    assert!(
        !saved_str.contains("\"living\":"),
        "rev-only region delta must add 0 bytes: {saved_str}"
    );

    // Gathering adds the day's flora pressure and no other living state.
    gather_once(&mut atlas);
    let saved = atlas.save().unwrap();
    let saved_str = std::str::from_utf8(&saved).unwrap();
    let pressure = concat!(
        r#""living":{"rev":1,"wilds":{"pressure_today":"#,
        r#"{"flora_bp":250,"prey_bp":0,"predator_bp":0}}}"#
    );
    assert!(saved_str.contains(pressure), "{saved_str}");
    assert_eq!(saved_str.matches("\"living\":").count(), 1);
    assert_eq!(atlas.digest().unwrap(), atlas.digest_uncached().unwrap());

    // Restore Atlas and confirm living_rev + progression state survived identically.
    let mut restored = Atlas::restore(village_source, &saved).unwrap();
    assert_eq!(restored.living_rev(), LIVING_REV);
    assert_eq!(restored.region([0, 0]).unwrap().living_rev(), LIVING_REV);
    assert_eq!(restored.save().unwrap(), saved);
    assert_eq!(
        restored.digest().unwrap(),
        restored.digest_uncached().unwrap()
    );
    let check_state = |atlas: &Atlas, expected_class, expected_foraging_xp| {
        let coord = atlas.whereabouts(0).unwrap().0;
        let sim = atlas.region(coord).unwrap();
        assert_eq!(sim.living_rev(), LIVING_REV);
        let spec = &sim.owner_mastery(0).unwrap().progression.specialization;
        assert_eq!(spec.class_progress.active_class(), Some(expected_class));
        assert_eq!(
            *spec.focus.slots(),
            [
                Some(DISCIPLINE_FORAGING),
                Some(DISCIPLINE_SMITHING),
                Some(DISCIPLINE_ALCHEMY),
            ]
        );
        assert_eq!(
            sim.disciplines(0).unwrap().xp(DISCIPLINE_FORAGING),
            expected_foraging_xp
        );
    };
    check_state(&restored, CLASS_ARTISAN, 1);

    // Step clear of the Forge row (z = 12 m), then walk east across the border into [1, 0].
    walk_to(&mut restored, [16_000, 20_000]);
    let east = RegionIntent::Move([MM_PER_TICK as i16, 0, 0]);
    for _ in 0..1_200 {
        if restored.whereabouts(0).unwrap().0 == [1, 0] {
            break;
        }
        restored.step(&[east]).unwrap();
    }
    assert_eq!(restored.whereabouts(0).unwrap().0, [1, 0]);
    assert!(matches!(
        restored.status([0, 0]),
        Some(RegionStatus::Dormant { .. })
    ));

    // Newly generated region [1, 0] must inherit living_rev == LIVING_REV and actor progression.
    check_state(&restored, CLASS_ARTISAN, 1);

    // Progression intents and discipline XP work immediately in [1, 0].
    restored
        .step(&[RegionIntent::AdvanceClass {
            class: CLASS_VANGUARD,
            confirm: false,
        }])
        .unwrap();
    gather_once(&mut restored);
    check_state(&restored, CLASS_VANGUARD, 2);

    // Evict dormant [0, 0] to Slot::Stored, verify only wilds state is kept, save/restore,
    // then cross back west into [0, 0] and confirm rebuilt [0, 0] also inherits living_rev == 1.
    restored.unload_dormant();
    let after_cross = restored.save().unwrap();
    let after_str = std::str::from_utf8(&after_cross).unwrap();
    // Each region was gathered in once. Walking past wildlife may add its alert state too,
    // but no other living system may appear.
    let gathered = pressure.strip_suffix("}}").unwrap();
    assert_eq!(after_str.matches(gathered).count(), 2, "{after_str}");
    assert_eq!(after_str.matches("\"living\":").count(), 2);
    for other in ["plots", "civics", "duels"] {
        assert!(!after_str.contains(&format!("\"{other}\":")), "{other}");
    }
    assert_eq!(
        restored.digest().unwrap(),
        restored.digest_uncached().unwrap()
    );
    let mut returned = Atlas::restore(village_source, &after_cross).unwrap();
    assert_eq!(returned.save().unwrap(), after_cross);

    let west = RegionIntent::Move([-(MM_PER_TICK as i16), 0, 0]);
    for _ in 0..1_200 {
        if returned.whereabouts(0).unwrap().0 == [0, 0] {
            break;
        }
        returned.step(&[west]).unwrap();
    }
    assert_eq!(returned.whereabouts(0).unwrap().0, [0, 0]);
    check_state(&returned, CLASS_VANGUARD, 2);
    returned
        .step(&[RegionIntent::SetFocus {
            slot: 2,
            discipline: Some(DISCIPLINE_HAIRSTYLING),
        }])
        .unwrap();
    assert_eq!(
        returned
            .region([0, 0])
            .unwrap()
            .owner_mastery(0)
            .unwrap()
            .progression
            .specialization
            .focus
            .slots()[2],
        Some(DISCIPLINE_HAIRSTYLING)
    );
    assert_eq!(
        returned.digest().unwrap(),
        returned.digest_uncached().unwrap()
    );

    // Standalone Simulation::save / restore keeps region living_rev intact too.
    let bundle = hamlet_seed3();
    let mut standalone = Simulation::new(&bundle, 1).unwrap();
    standalone.enable_living();
    standalone
        .step(&[RegionIntent::AdvanceClass {
            class: CLASS_VANGUARD,
            confirm: false,
        }])
        .unwrap();
    let sim_bytes = standalone.save().unwrap();
    let sim_restored = Simulation::restore(&bundle, &sim_bytes).unwrap();
    assert_eq!(sim_restored.living_rev(), LIVING_REV);
    assert_eq!(
        sim_restored
            .owner_mastery(0)
            .unwrap()
            .progression
            .specialization
            .class_progress
            .active_class(),
        Some(CLASS_VANGUARD)
    );
}

#[test]
fn legacy_gather_awards_no_discipline_xp_at_rev_0() {
    let mut atlas = Atlas::new(3, 1, village_source).unwrap();
    assert_eq!(atlas.living_rev(), 0);
    assert_eq!(atlas.region([0, 0]).unwrap().living_rev(), 0);

    // Gather Reed and Clay and craft HerbalTonic at rev 0.
    walk_to(&mut atlas, [16_000, 16_000]);
    gather_once(&mut atlas);
    walk_to(&mut atlas, [8_000, 16_000]);
    gather_once(&mut atlas);
    walk_to(&mut atlas, [COTTAGE[0], COTTAGE[1] + 3_500]);
    craft_once(&mut atlas, ItemKind::HerbalTonic);

    let sim = atlas.region([0, 0]).unwrap();
    assert_eq!(sim.skills(0).unwrap().xp(Skill::Foraging), 2);
    assert_eq!(sim.skills(0).unwrap().xp(Skill::Alchemy), 1);
    assert!(sim.disciplines(0).unwrap().is_empty());

    let saved = String::from_utf8(atlas.save().unwrap()).unwrap();
    for forbidden in [
        "\"disciplines\"",
        "\"specialization\"",
        "\"living\"",
        "\"living_rev\"",
    ] {
        assert!(!saved.contains(forbidden), "unexpected {forbidden}");
    }
    assert_eq!(atlas.digest().unwrap(), atlas.digest_uncached().unwrap());

    // Rev-0 worldgen Atlas stays byte-identical across border crossing too.
    let mut gen_atlas = Atlas::new(8, 1, generate).unwrap();
    for _ in 0..TICKS_PER_SECOND {
        gen_atlas.step(&[RegionIntent::Gather]).unwrap();
    }
    assert!(
        gen_atlas
            .region([0, 0])
            .unwrap()
            .disciplines(0)
            .unwrap()
            .is_empty()
    );
    let gen_saved = String::from_utf8(gen_atlas.save().unwrap()).unwrap();
    assert!(!gen_saved.contains("\"disciplines\""));
    assert!(!gen_saved.contains("\"living\""));
    assert!(!gen_saved.contains("\"living_rev\""));
}
