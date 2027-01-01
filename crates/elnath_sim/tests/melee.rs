//! Acceptance suite for Live-Wiring Slice 2A: PvE Melee Combat.
#[path = "support/heap.rs"]
mod heap;

use elnath_core::specialization::{ActivityLock, CharacterSpecialization, SpecializationError};
use elnath_sim::combat::{
    COUNTER_HIT_HITSTUN_BONUS_TICKS, CombatActionState, GUARD_BROKEN_DURATION_TICKS,
    POST_STAGGER_IMMUNITY_TICKS, STAGGER_DURATION_TICKS,
};
use elnath_sim::fighter::{
    BufferedMeleeAction, BufferedMeleeKind, DODGE_CANCEL_RECOVERY_TICKS, Fighter,
    LONGEST_FLINCH_TICKS, LONGEST_HITSTOP_TICKS, MELEE_INPUT_BUFFER_TICKS, SPIRIT_DAMAGE,
    SPIRIT_LEASH_MM, SPIRIT_MAX_HP, SPIRIT_RECOVERY_TICKS, SPIRIT_TELEGRAPH_TICKS, SpiritPhase,
};
use elnath_sim::*;
use elnath_worldgen::generate;

const IDLE: RegionIntent = RegionIntent::Move([0; 3]);

/// Flat 64 m region with one small cottage at (12 m, 12 m) so sanctuary covers
/// the northwest corner while the eastern half is wide open non-sanctuary ground.
fn clearing_bundle(seed: u64) -> WorldBundle {
    clearing_region(RegionId { seed, x: 0, z: 0 })
}

fn clearing_region(id: RegionId) -> WorldBundle {
    let lot = LotId {
        region: id,
        slot: 0,
    };
    let cottage = Building {
        id: lot,
        base: PositionMm([12_000, 0, 12_000]),
        kind: BuildingKind::Cottage,
        size_mm: [4_000, 3_000, 4_000],
        layers: Vec::new(),
        resident: elnath_core::Resident {
            npc: Npc {
                id: NpcId::Resident(lot),
                personality: Personality::Patient,
                background: Background::RiverPotter,
                motivation: Motivation::TeachAnApprentice,
                memories: vec![Memory::Settled(lot)],
            },
            name: "Ren".to_string(),
            secondary_trait: Personality::Curious,
            history: "Tends the kiln.".to_string(),
            daily_drive: "Fires clay.".to_string(),
            home: lot,
            workplace: lot,
        },
    };
    WorldBundle::new(Region {
        schema: 2,
        generator: 2,
        id,
        side: 9,
        spacing_mm: 8_000,
        water_mm: vec![None; 81],
        heights_mm: vec![0; 81],
        biome_weights: vec![[255, 0, 0, 0]; 81],
        scatter: Vec::new(),
        settlement: Settlement {
            centre: PositionMm([12_000, 0, 12_000]),
            plaza: None,
            roads: Vec::new(),
            buildings: vec![cottage],
        },
    })
    .unwrap()
}

/// Walk `slot` along X/Z to within 50 mm of `goal`.
fn walk_to(sim: &mut Simulation, slot: usize, goal: [i32; 2]) {
    let actors = sim.fighter(1).map_or(1, |_| 2);
    for _ in 0..2_000 {
        let pos = sim.actor(slot).unwrap();
        let dx = i64::from(goal[0] - pos.0[0]);
        let dz = i64::from(goal[1] - pos.0[2]);
        let dist = (dx * dx + dz * dz).isqrt() + 1;
        if dist <= 50 {
            return;
        }
        let step = dist.min(i64::from(MM_PER_TICK));
        let delta = [(dx * step / dist) as i16, 0, (dz * step / dist) as i16];
        let mut frame = vec![IDLE; actors];
        frame[slot] = RegionIntent::Move(delta);
        sim.step(&frame).unwrap();
    }
    panic!(
        "actor {slot} did not reach {goal:?}; ended at {:?}",
        sim.actor(slot)
    );
}

#[test]
fn a_strike_first_connects_on_tick_t_plus_12() {
    let bundle = clearing_bundle(11);
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    // Rev-0 gate stays untouched before enabling living_rev.
    let clearing = [36_000, 36_000];
    walk_to(&mut sim, 0, clearing);
    assert!(!sim.in_sanctuary(clearing));
    assert_eq!(
        sim.check(
            0,
            RegionIntent::UseSkill {
                skill: PRIMITIVE_LIGHT_STRIKE,
                target: None,
                aim: [1_000, 0],
            }
        ),
        Err(NOT_YET_IMPLEMENTED)
    );

    sim.enable_living();
    assert_eq!(sim.living_rev(), LIVING_REV);
    assert!(sim.training_spirit(0).is_none());

    // Submit Light Strike on tick T (step commits tick T = t_enter).
    sim.step(&[RegionIntent::UseSkill {
        skill: PRIMITIVE_LIGHT_STRIKE,
        target: None,
        aim: [1_000, 0],
    }])
    .unwrap();
    let t_enter = sim.tick();
    assert_eq!(sim.fighter(0).unwrap().action, CombatActionState::Startup);
    let spirit = sim
        .training_spirit(0)
        .expect("strike in clearing wakes the training spirit");
    assert_eq!(spirit.hp, SPIRIT_MAX_HP);
    let spirit_start = spirit.body.position;

    // Ticks T+1 ..= T+11 remain in startup: zero damage dealt.
    for offset in 1..=11 {
        sim.step(&[IDLE]).unwrap();
        assert_eq!(sim.tick(), t_enter + offset);
        assert_eq!(
            sim.fighter(0).unwrap().action,
            CombatActionState::Startup,
            "tick T+{offset}"
        );
        assert_eq!(
            sim.training_spirit(0).unwrap().hp,
            SPIRIT_MAX_HP,
            "must not connect before T+12 (tick T+{offset})"
        );
    }

    // Tick T+12: strike enters Active and connects for the first time!
    sim.step(&[IDLE]).unwrap();
    assert_eq!(sim.tick(), t_enter + 12);
    assert_eq!(sim.fighter(0).unwrap().action, CombatActionState::Active);
    let spirit_after = sim.training_spirit(0).unwrap();
    assert!(
        spirit_after.hp < SPIRIT_MAX_HP,
        "expected first contact on tick T+12, hp stayed {}",
        spirit_after.hp
    );
    // Pushback moved the spirit along +X through terrain.walk.
    assert!(
        spirit_after.body.position.0[0] > spirit_start.0[0],
        "expected terrain.walk pushback: before {:?} after {:?}",
        spirit_start,
        spirit_after.body.position
    );
}

#[test]
fn simultaneous_strikes_trade_regardless_of_slot_order() {
    let bundle = clearing_bundle(12);
    let clearing = [36_000, 36_000];
    let bystander = [36_000, 50_000];

    let run_in_slot = |fighter_slot: usize| {
        let mut sim = Simulation::new(&bundle, 2).unwrap();
        sim.enable_living();
        let other_slot = 1 - fighter_slot;
        walk_to(&mut sim, fighter_slot, clearing);
        walk_to(&mut sim, other_slot, bystander);

        // Tick T: wake Training Spirit with first strike; spirit starts its 60-tick telegraph on tick T.
        let mut frame = [IDLE; 2];
        frame[fighter_slot] = RegionIntent::UseSkill {
            skill: PRIMITIVE_LIGHT_STRIKE,
            target: None,
            aim: [1_000, 0],
        };
        sim.step(&frame).unwrap();
        let t_enter = sim.tick();
        assert!(matches!(
            sim.training_spirit(fighter_slot).unwrap().phase,
            SpiritPhase::Telegraph {
                remaining_ticks: SPIRIT_TELEGRAPH_TICKS,
                ..
            }
        ));

        // The first strike lands on T+12 and holds both sides for three ticks, so
        // the telegraph ends on T+63. Advance to T+50, past the first recovery.
        for _ in 0..50 {
            sim.step(&[IDLE; 2]).unwrap();
        }
        assert_eq!(sim.tick(), t_enter + 50);
        let spirit_hp_before_trade = sim.training_spirit(fighter_slot).unwrap().hp;
        let player_hp_before_trade = sim.fighter(fighter_slot).unwrap().hp;
        assert_eq!(player_hp_before_trade, MAX_FIGHTER_HP);
        assert!(spirit_hp_before_trade < SPIRIT_MAX_HP);

        // Tick T+51: player enters 12-tick startup so player Active lands on T+63,
        // the exact tick the spirit's telegraph transitions to Active.
        let mut strike_frame = [IDLE; 2];
        strike_frame[fighter_slot] = RegionIntent::UseSkill {
            skill: PRIMITIVE_LIGHT_STRIKE,
            target: None,
            aim: [1_000, 0],
        };
        sim.step(&strike_frame).unwrap();
        for _ in 0..11 {
            sim.step(&[IDLE; 2]).unwrap();
        }
        assert_eq!(sim.tick(), t_enter + 62);
        assert_eq!(
            sim.fighter(fighter_slot).unwrap().hp,
            player_hp_before_trade
        );
        assert_eq!(
            sim.training_spirit(fighter_slot).unwrap().hp,
            spirit_hp_before_trade
        );

        // Tick T+63: simultaneous trade!
        sim.step(&[IDLE; 2]).unwrap();
        assert_eq!(sim.tick(), t_enter + 63);

        let f = *sim.fighter(fighter_slot).unwrap();
        let s = *sim.training_spirit(fighter_slot).unwrap();
        let pos = sim.actor(fighter_slot).unwrap();
        assert!(
            f.hp < player_hp_before_trade,
            "slot {fighter_slot}: player should take spirit trade damage on T+63"
        );
        assert!(
            s.hp < spirit_hp_before_trade,
            "slot {fighter_slot}: spirit should take player trade damage on T+63"
        );
        assert!(
            matches!(s.phase, SpiritPhase::Active { .. }) || s.staggered_ticks > 0,
            "spirit should be Active or staggered from simultaneous trade on T+63: {s:?}"
        );
        (
            player_hp_before_trade - f.hp,
            spirit_hp_before_trade - s.hp,
            f.poise_damage,
            s.poise_damage,
            pos,
            s.body.position,
        )
    };

    let slot0 = run_in_slot(0);
    let slot1 = run_in_slot(1);
    assert_eq!(
        slot0, slot1,
        "simultaneous trade outcome must not depend on actor slot order"
    );
}

#[test]
fn sanctuary_rejects_strikes_already_in_flight() {
    let bundle = clearing_bundle(13);
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();

    // Find the exact eastern sanctuary edge along z = 12_000.
    let mut edge_x = 12_000;
    while sim.in_sanctuary([edge_x, 12_000]) {
        edge_x += 100;
    }
    // Stand just outside sanctuary (~120 mm past the edge).
    let just_outside = [edge_x + 120, 12_000];
    assert!(!sim.in_sanctuary(just_outside));
    assert!(sim.in_sanctuary([edge_x - 100, 12_000]));
    walk_to(&mut sim, 0, just_outside);
    assert!(!sim.in_sanctuary([sim.actor(0).unwrap().0[0], sim.actor(0).unwrap().0[2]]));

    // Start strike while outside sanctuary (wakes spirit to the east, outside sanctuary).
    sim.step(&[RegionIntent::UseSkill {
        skill: PRIMITIVE_LIGHT_STRIKE,
        target: None,
        aim: [1_000, 0],
    }])
    .unwrap();
    assert_eq!(sim.training_spirit(0).unwrap().hp, SPIRIT_MAX_HP);

    // During startup ticks T+1..=T+5 of twelve, walk west back INTO sanctuary!
    for _ in 0..5 {
        sim.step(&[RegionIntent::Move([-(MM_PER_TICK as i16), 0, 0])])
            .unwrap();
    }
    let pos = sim.actor(0).unwrap();
    assert!(
        sim.in_sanctuary([pos.0[0], pos.0[2]]),
        "actor must be inside sanctuary before T+12 impact: {pos:?}"
    );

    // Active ticks T+12..=T+17: in-flight strike must be rejected by sanctuary!
    for _ in 6..=18 {
        sim.step(&[IDLE]).unwrap();
        assert_eq!(
            sim.training_spirit(0).unwrap().hp,
            SPIRIT_MAX_HP,
            "sanctuary must reject in-flight strike at impact"
        );
    }
    assert_eq!(
        sim.disciplines(0).unwrap().xp(DISCIPLINE_COMBAT),
        0,
        "suppressed in-flight strike must award 0 Combat XP"
    );
}

#[test]
fn one_swing_hits_a_target_once() {
    let bundle = clearing_bundle(14);
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();
    walk_to(&mut sim, 0, [36_000, 36_000]);

    sim.step(&[RegionIntent::UseSkill {
        skill: PRIMITIVE_LIGHT_STRIKE,
        target: None,
        aim: [1_000, 0],
    }])
    .unwrap();
    for _ in 0..11 {
        sim.step(&[IDLE]).unwrap();
    }
    // Tick T+12: Active tick 1 -> connects once.
    sim.step(&[IDLE]).unwrap();
    let hp_after_first = sim.training_spirit(0).unwrap().hp;
    let xp_after_first = sim.disciplines(0).unwrap().xp(DISCIPLINE_COMBAT);
    assert!(hp_after_first < SPIRIT_MAX_HP);
    assert_eq!(xp_after_first, 1);
    assert_eq!(sim.fighter(0).unwrap().active_contacts.len, 1);

    // Three ticks of hitstop and active ticks 2 to 6: same swing must NOT hit again!
    for tick_idx in 2..=3 + 6 {
        sim.step(&[IDLE]).unwrap();
        assert_eq!(
            sim.fighter(0).unwrap().action,
            CombatActionState::Active,
            "still Active on active tick {tick_idx}"
        );
        assert_eq!(
            sim.training_spirit(0).unwrap().hp,
            hp_after_first,
            "one swing must not hit the same target twice on active tick {tick_idx}"
        );
        assert_eq!(
            sim.disciplines(0).unwrap().xp(DISCIPLINE_COMBAT),
            xp_after_first
        );
        assert_eq!(sim.fighter(0).unwrap().active_contacts.len, 1);
    }

    // Tick T+21: transitions to Recovery and clears active_contacts.
    sim.step(&[IDLE]).unwrap();
    assert!(matches!(
        sim.fighter(0).unwrap().action,
        CombatActionState::Recovery { .. }
    ));
    assert_eq!(sim.fighter(0).unwrap().active_contacts.len, 0);
}

#[test]
fn defeat_resets_without_item_loss() {
    let bundle = clearing_bundle(15);
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();

    // Gather an item first via FORAGE_HARVEST so inventory is non-empty.
    sim.step(&[RegionIntent::UseSkill {
        skill: PRIMITIVE_FORAGE_HARVEST,
        target: None,
        aim: [1_000, 0],
    }])
    .unwrap();
    let items_before = sim.inventory(0).unwrap().items().to_vec();
    assert_eq!(items_before.len(), 1);
    assert_eq!(sim.disciplines(0).unwrap().xp(DISCIPLINE_FORAGING), 1);

    // Walk to the clearing (cooldown also drains during the walk).
    walk_to(&mut sim, 0, [36_000, 36_000]);
    let entrance_pos = sim.actor(0).unwrap();

    // Wake the Training Spirit and stand idle until defeated.
    sim.step(&[RegionIntent::UseSkill {
        skill: PRIMITIVE_LIGHT_STRIKE,
        target: None,
        aim: [1_000, 0],
    }])
    .unwrap();
    assert!(sim.training_spirit(0).is_some());

    let mut saw_damage = false;
    let mut defeated_and_reset = false;
    // Spirit deals 20..23 dmg every ~157 ticks; 1000 HP falls within ~8000 ticks.
    for _ in 0..10_000 {
        sim.step(&[IDLE]).unwrap();
        let f = sim.fighter(0).unwrap();
        if f.hp < MAX_FIGHTER_HP {
            saw_damage = true;
        }
        if saw_damage && f.training_spirit.is_none() && f.hp == MAX_FIGHTER_HP {
            defeated_and_reset = true;
            break;
        }
    }
    assert!(saw_damage, "training spirit must deal damage to idle actor");
    assert!(
        defeated_and_reset,
        "actor must be defeated and reset cleanly inside the 6 m leash"
    );

    // Verify clean reset at entrance with ZERO item/loot/durability loss.
    assert_eq!(sim.actor(0).unwrap(), entrance_pos);
    assert_eq!(sim.fighter(0).unwrap(), &Fighter::default());
    assert_eq!(sim.inventory(0).unwrap().items(), items_before.as_slice());

    // Save/restore round-trip after defeat must remain strictly valid.
    let saved = sim.save().unwrap();
    let restored = Simulation::restore(&bundle, &saved).unwrap();
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
    assert_eq!(
        restored.inventory(0).unwrap().items(),
        items_before.as_slice()
    );
}

#[test]
fn combat_state_survives_save_mid_swing() {
    let bundle = clearing_bundle(16);
    let mut continuous = Simulation::new(&bundle, 1).unwrap();
    continuous.enable_living();
    walk_to(&mut continuous, 0, [36_000, 36_000]);

    // Enter Light Strike at tick T, advance 3 ticks into Startup.
    continuous
        .step(&[RegionIntent::UseSkill {
            skill: PRIMITIVE_LIGHT_STRIKE,
            target: None,
            aim: [1_000, 0],
        }])
        .unwrap();
    for _ in 0..3 {
        continuous.step(&[IDLE]).unwrap();
    }
    assert_eq!(
        continuous.fighter(0).unwrap().action,
        CombatActionState::Startup
    );

    // Save mid-startup and restore into a second simulation.
    let mid_startup_bytes = continuous.save().unwrap();
    let mut restored = Simulation::restore(&bundle, &mid_startup_bytes).unwrap();
    assert_eq!(restored.digest().unwrap(), continuous.digest().unwrap());

    // Advance 9 more ticks to T+12 (first contact), then save mid-Active too!
    for _ in 0..9 {
        continuous.step(&[IDLE]).unwrap();
        restored.step(&[IDLE]).unwrap();
    }
    assert_eq!(
        restored.fighter(0).unwrap().action,
        CombatActionState::Active
    );
    assert_eq!(restored.fighter(0).unwrap().active_contacts.len, 1);
    assert_eq!(restored.digest().unwrap(), continuous.digest().unwrap());

    let mid_active_bytes = restored.save().unwrap();
    let mut restored_active = Simulation::restore(&bundle, &mid_active_bytes).unwrap();
    assert_eq!(
        restored_active.digest().unwrap(),
        continuous.digest().unwrap()
    );

    // Finish active window, recovery, and a spirit telegraph/strike cycle.
    for _ in 0..(SPIRIT_TELEGRAPH_TICKS as usize + SPIRIT_RECOVERY_TICKS as usize + 5) {
        continuous.step(&[IDLE]).unwrap();
        restored_active.step(&[IDLE]).unwrap();
    }
    assert_eq!(
        restored_active.digest().unwrap(),
        continuous.digest().unwrap()
    );
}

#[test]
fn bladesmith_becomes_reachable() {
    let bundle = clearing_bundle(17);
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();
    walk_to(&mut sim, 0, [36_000, 36_000]);

    let reg = RulesRegistry::builtin();
    // Before combat: Artisan with Smithing Lv 2 cannot advance to Tier-2 Bladesmith
    // because Combat is still Lv 0.
    let mut pre_disciplines = sim.disciplines(0).unwrap().clone();
    pre_disciplines
        .practise(DISCIPLINE_SMITHING, 5, reg)
        .unwrap();
    let mut spec = CharacterSpecialization::default();
    spec.class_progress
        .switch_tier1(CLASS_ARTISAN, &pre_disciplines, ActivityLock::None, reg)
        .unwrap();
    assert_eq!(
        spec.class_progress.preview_transition(
            CLASS_BLADESMITH,
            &pre_disciplines,
            ActivityLock::None,
            reg,
        ),
        Err(SpecializationError::InsufficientDisciplineLevel {
            discipline: DISCIPLINE_COMBAT,
            required: 1,
            current: 0,
        })
    );

    // Fight the Training Spirit with Light Strikes until Combat reaches Lv 1 (>= 2 XP).
    for _ in 0..3 {
        sim.step(&[RegionIntent::UseSkill {
            skill: PRIMITIVE_LIGHT_STRIKE,
            target: None,
            aim: [1_000, 0],
        }])
        .unwrap();
        // Wait for the strike to finish before queuing the next one so the loop
        // does not merely overwrite a buffered press inside late recovery.
        while sim.fighter(0).unwrap().action != CombatActionState::Neutral
            || sim.check(0, skill(PRIMITIVE_LIGHT_STRIKE)).is_err()
        {
            sim.step(&[IDLE]).unwrap();
        }
    }
    let combat_xp = sim.disciplines(0).unwrap().xp(DISCIPLINE_COMBAT);
    assert!(
        combat_xp >= 2,
        "expected >= 2 Combat XP (Lv 1) from melee hits, got {combat_xp}"
    );

    // Combining live-earned Combat XP with Smithing Lv 2 unlocks Tier-2 Bladesmith!
    let mut post_disciplines = sim.disciplines(0).unwrap().clone();
    post_disciplines
        .practise(DISCIPLINE_SMITHING, 5, reg)
        .unwrap();
    let preview = spec
        .class_progress
        .preview_transition(CLASS_BLADESMITH, &post_disciplines, ActivityLock::None, reg)
        .expect("Tier-2 Bladesmith must now be reachable");
    assert_eq!(preview.target_class, CLASS_BLADESMITH);
    assert_eq!(preview.tier, 2);
    let transition = spec
        .class_progress
        .advance_class(
            CLASS_BLADESMITH,
            &post_disciplines,
            ActivityLock::None,
            true,
            reg,
        )
        .unwrap();
    assert_eq!(transition.active_class, CLASS_BLADESMITH);
    assert!(
        transition
            .newly_granted_primitives
            .contains(&PRIMITIVE_HEAVY_STRIKE)
    );
}

#[test]
fn fighter_dodge_validation_and_unimplemented_primitive_refusals() {
    // Dodge offset must be strictly < DODGE_TICKS (0..=19; 20 is recovery).
    let valid_dodge = Fighter {
        action: CombatActionState::Dodge {
            offset: DODGE_TICKS - 1,
        },
        ..Fighter::default()
    };
    assert!(valid_dodge.valid());
    let invalid_dodge = Fighter {
        action: CombatActionState::Dodge {
            offset: DODGE_TICKS,
        },
        ..Fighter::default()
    };
    assert!(!invalid_dodge.valid());

    // Unimplemented primitives at living_rev >= 1 return specific descriptive reasons,
    // never NOT_YET_IMPLEMENTED.
    let bundle = clearing_bundle(18);
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();
    for primitive in [
        PRIMITIVE_FORGE_TEMPER,
        PRIMITIVE_ALCHEMIC_DISTILL,
        PRIMITIVE_HAIR_STYLE,
    ] {
        let err = sim
            .check(
                0,
                RegionIntent::UseSkill {
                    skill: primitive,
                    target: None,
                    aim: [1_000, 0],
                },
            )
            .unwrap_err();
        assert_ne!(err, NOT_YET_IMPLEMENTED, "{primitive:?}");
    }

    // Combat skills are refused inside sanctuary.
    let sanctuary_err = sim
        .check(
            0,
            RegionIntent::UseSkill {
                skill: PRIMITIVE_LIGHT_STRIKE,
                target: None,
                aim: [1_000, 0],
            },
        )
        .unwrap_err();
    assert_eq!(sanctuary_err, "Cannot use combat skill in sanctuary");
}

#[test]
fn target_lock_aim_and_leash_break_and_zero_alloc_steady_tick() {
    let bundle = generate(RegionId {
        seed: 8,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    sim.enable_living();

    let clearing = sim
        .training_clearing()
        .expect("128 m region must have a clearing outside sanctuary");
    assert!(!sim.in_sanctuary([clearing.0[0], clearing.0[2]]));
    walk_to(&mut sim, 0, [clearing.0[0], clearing.0[2]]);
    walk_to(&mut sim, 1, [clearing.0[0] + 1_500, clearing.0[2]]);

    // Target-lock adapter: target = Some(Target::Actor(1)), aim = [0, 0] is accepted.
    sim.step(&[
        RegionIntent::UseSkill {
            skill: PRIMITIVE_LIGHT_STRIKE,
            target: Some(Target::Actor(1)),
            aim: [0, 0],
        },
        IDLE,
    ])
    .unwrap();
    assert!(sim.training_spirit(0).is_some());

    // Warm up one resolve tick, then assert 0 heap allocations during steady combat
    // stepping on a zero-resident flat arena (isolating melee::resolve from resident routing).
    let mut flat = clearing_bundle(19).region;
    flat.settlement.buildings.clear();
    let flat_bundle = WorldBundle::new(flat).unwrap();
    let mut perf_sim = Simulation::new(&flat_bundle, 2).unwrap();
    perf_sim.enable_living();
    walk_to(&mut perf_sim, 0, [36_000, 36_000]);
    walk_to(&mut perf_sim, 1, [37_500, 36_000]);
    perf_sim
        .step(&[
            RegionIntent::UseSkill {
                skill: PRIMITIVE_LIGHT_STRIKE,
                target: Some(Target::Actor(1)),
                aim: [0, 0],
            },
            IDLE,
        ])
        .unwrap();
    // Advance past first contact so DISCIPLINE_COMBAT map entry is warm.
    for _ in 0..14 {
        perf_sim.step(&[IDLE, IDLE]).unwrap();
    }
    let (_, used) = heap::allocated(|| {
        for _ in 0..10 {
            perf_sim.step(&[IDLE, IDLE]).unwrap();
        }
    });
    assert_eq!(
        used.calls, 0,
        "steady-state melee::resolve must allocate 0 heap: {used:?}"
    );

    // Wait for strike to finish, then walk beyond the 6 m leash so the spirit despawns.
    for _ in 0..45 {
        sim.step(&[IDLE, IDLE]).unwrap();
    }
    let marker = sim.training_spirit(0).unwrap().marker.position;
    let far = [
        (marker.0[0] + (SPIRIT_LEASH_MM as i32) + 1_000).min(120_000),
        marker.0[2],
    ];
    for _ in 0..2_000 {
        if sim.training_spirit(0).is_none() {
            break;
        }
        let pos = sim.actor(0).unwrap();
        let dx = i64::from(far[0] - pos.0[0]);
        let dz = i64::from(far[1] - pos.0[2]);
        let dist = (dx * dx + dz * dz).isqrt() + 1;
        let step = dist.min(i64::from(MM_PER_TICK));
        let walk = RegionIntent::Move([(dx * step / dist) as i16, 0, (dz * step / dist) as i16]);
        let intent = if sim.check(0, walk).is_ok() {
            walk
        } else {
            IDLE
        };
        sim.step(&[intent, IDLE]).unwrap();
    }
    assert!(
        sim.training_spirit(0).is_none(),
        "spirit must despawn when actor leaves 6 m leash"
    );
    let _ = SPIRIT_DAMAGE;
}

const CLEARING: [i32; 2] = [36_000, 36_000];
const DODGE: RegionIntent = RegionIntent::Dodge([0, 1_000]);

fn skill(skill: SkillPrimitiveId) -> RegionIntent {
    RegionIntent::UseSkill {
        skill,
        target: None,
        aim: [1_000, 0],
    }
}

/// One actor with living rules on, standing in the clearing.
fn duelist(bundle: &WorldBundle) -> Simulation {
    let mut sim = Simulation::new(bundle, 1).unwrap();
    sim.enable_living();
    walk_to(&mut sim, 0, CLEARING);
    sim
}

/// The payload of a save, without its digest envelope.
fn payload(saved: &[u8]) -> &str {
    let text = std::str::from_utf8(saved).unwrap();
    &text[68..text.len() - 1]
}

/// Seal an edited payload again, so that only validation can refuse it.
fn resealed(payload: String) -> Vec<u8> {
    let raw = serde_json::value::RawValue::from_string(payload).unwrap();
    seal(&raw, 0).unwrap().1
}

/// Restore `sim` with one piece of its save replaced.
fn forged(
    bundle: &WorldBundle,
    sim: &Simulation,
    from: &str,
    to: &str,
) -> Result<Simulation, &'static str> {
    let saved = sim.save().unwrap();
    let text = payload(&saved);
    assert_eq!(text.matches(from).count(), 1, "{from}");
    Simulation::restore(bundle, &resealed(text.replace(from, to)))
}

fn round_trip(bundle: &WorldBundle, sim: &Simulation) {
    let restored = Simulation::restore(bundle, &sim.save().unwrap())
        .unwrap_or_else(|reason| panic!("tick {}: {reason}: {:?}", sim.tick(), sim.fighter(0)));
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
}

/// Idle until every timer has run out, then expect a save without a fighter.
fn settles_to_zero_bytes(sim: &mut Simulation) {
    for _ in 0..60 {
        sim.step(&[IDLE]).unwrap();
    }
    assert_eq!(sim.fighter(0).unwrap(), &Fighter::default());
    assert!(!payload(&sim.save().unwrap()).contains("\"fighter\""));
}

#[test]
fn stagger_and_guard_break_refuse_every_escape() {
    let bundle = clearing_bundle(20);
    let mut sim = duelist(&bundle);
    // Any cooldown keeps the fighter in the save, where the edit finds it.
    sim.step(&[skill(PRIMITIVE_FORAGE_HARVEST)]).unwrap();
    for (action, ticks, reason) in [
        ("Staggered", STAGGER_DURATION_TICKS, "Staggered"),
        ("GuardBroken", GUARD_BROKEN_DURATION_TICKS, "Guard broken"),
    ] {
        let held = format!("\"action\":{{\"{action}\":{{\"remaining_ticks\":{ticks}}}}}");
        let mut held = forged(&bundle, &sim, "\"action\":\"Neutral\"", &held).unwrap();
        for tick in 0..ticks {
            for escape in [
                DODGE,
                RegionIntent::Move([1, 0, 0]),
                RegionIntent::Gather,
                skill(PRIMITIVE_FORAGE_HARVEST),
                skill(PRIMITIVE_LIGHT_STRIKE),
                skill(PRIMITIVE_HEAVY_STRIKE),
                skill(PRIMITIVE_GUARD_STANCE),
            ] {
                assert_eq!(held.check(0, escape), Err(reason), "{tick}: {escape:?}");
            }
            let before = held.digest().unwrap();
            assert_eq!(held.step(&[DODGE]), Err(reason));
            assert_eq!(held.digest().unwrap(), before);
            held.step(&[IDLE]).unwrap();
        }
        for freed in [DODGE, RegionIntent::Move([1, 0, 0]), RegionIntent::Gather] {
            assert_eq!(held.check(0, freed), Ok(()), "{freed:?}");
        }
    }

    // A dodge already under way does not freeze the stagger's countdown.
    sim.step(&[DODGE]).unwrap();
    let held =
        format!("\"action\":{{\"Staggered\":{{\"remaining_ticks\":{STAGGER_DURATION_TICKS}}}}}");
    let mut held = forged(&bundle, &sim, "\"action\":\"Neutral\"", &held).unwrap();
    for _ in 0..STAGGER_DURATION_TICKS {
        assert_ne!(held.fighter(0).unwrap().action, CombatActionState::Neutral);
        held.step(&[IDLE]).unwrap();
    }
    assert_eq!(held.fighter(0).unwrap().action, CombatActionState::Neutral);
}

#[test]
fn a_dodge_starts_only_from_ready_or_late_recovery() {
    let bundle = clearing_bundle(21);
    for (strike, hitstop) in [(PRIMITIVE_LIGHT_STRIKE, 3), (PRIMITIVE_HEAVY_STRIKE, 6)] {
        let mut sim = duelist(&bundle);
        assert_eq!(sim.check(0, DODGE), Ok(()));
        sim.step(&[skill(strike)]).unwrap();
        let (mut startup, mut active, mut early, mut buffered_window) = (0, 0, 0, 0);
        loop {
            let fighter = *sim.fighter(0).unwrap();
            let refusal = match fighter.action {
                CombatActionState::Startup => {
                    startup += 1;
                    "Already mid-strike"
                }
                CombatActionState::Active => {
                    active += 1;
                    "Already mid-strike"
                }
                CombatActionState::Recovery { .. }
                    if fighter.phase_ticks
                        > DODGE_CANCEL_RECOVERY_TICKS + MELEE_INPUT_BUFFER_TICKS =>
                {
                    early += 1;
                    "Still recovering from a strike"
                }
                CombatActionState::Recovery { .. }
                    if fighter.phase_ticks > DODGE_CANCEL_RECOVERY_TICKS =>
                {
                    buffered_window += 1;
                    // Inside the 6-tick buffer window: accepted, queued, and fires
                    // only once recovery reaches DODGE_CANCEL_RECOVERY_TICKS.
                    assert_eq!(sim.check(0, DODGE), Ok(()), "{fighter:?}");
                    let mut queued = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
                    let wait = fighter.phase_ticks - DODGE_CANCEL_RECOVERY_TICKS;
                    queued.step(&[DODGE]).unwrap();
                    assert!(queued.dodge(0).is_none(), "must not cut recovery early");
                    assert_eq!(
                        queued.fighter(0).unwrap().buffered_action,
                        Some(BufferedMeleeAction {
                            kind: BufferedMeleeKind::Dodge {
                                direction: [0, 1_000],
                            },
                            remaining_ticks: MELEE_INPUT_BUFFER_TICKS,
                        })
                    );
                    for _ in 1..wait {
                        queued.step(&[IDLE]).unwrap();
                        assert!(queued.dodge(0).is_none());
                    }
                    queued.step(&[IDLE]).unwrap();
                    assert!(
                        queued.dodge(0).is_some(),
                        "buffered dodge must fire at phase_ticks == {DODGE_CANCEL_RECOVERY_TICKS}"
                    );
                    assert_eq!(queued.fighter(0).unwrap().buffered_action, None);
                    sim.step(&[IDLE]).unwrap();
                    continue;
                }
                _ => break,
            };
            assert_eq!(sim.check(0, DODGE), Err(refusal), "{fighter:?}");
            assert_eq!(sim.step(&[DODGE]), Err(refusal));
            sim.step(&[IDLE]).unwrap();
        }
        // The hitstop of the contact is spent inside the active window.
        assert_eq!(
            (startup, active, early, buffered_window),
            (
                12,
                6 + hitstop,
                12 - MELEE_INPUT_BUFFER_TICKS,
                MELEE_INPUT_BUFFER_TICKS
            )
        );
        // Every one of the last twelve recovery ticks lets a dodge start immediately.
        for left in (1..=DODGE_CANCEL_RECOVERY_TICKS).rev() {
            let fighter = sim.fighter(0).unwrap();
            assert!(matches!(fighter.action, CombatActionState::Recovery { .. }));
            assert_eq!(fighter.phase_ticks, left);
            let mut dodging = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
            dodging.step(&[DODGE]).unwrap();
            assert!(dodging.dodge(0).is_some());
            assert_eq!(
                dodging.fighter(0).unwrap().action,
                CombatActionState::Neutral
            );
            round_trip(&bundle, &dodging);
            sim.step(&[IDLE]).unwrap();
        }
        assert_eq!(sim.check(0, DODGE), Ok(()));
    }
}

#[test]
fn a_raised_guard_refuses_a_dodge_and_a_second_guard() {
    let bundle = clearing_bundle(22);
    let mut sim = duelist(&bundle);
    let guard = skill(PRIMITIVE_GUARD_STANCE);
    sim.step(&[guard]).unwrap();
    let mut raised = 0;
    while let CombatActionState::Guard { guard_ticks, .. } = sim.fighter(0).unwrap().action {
        assert_eq!(guard_ticks, raised, "the stance is never renewed");
        raised += 1;
        assert_eq!(sim.check(0, guard), Err("Already guarding"));
        assert_eq!(sim.check(0, DODGE), Err("Already guarding"));
        sim.step(&[IDLE]).unwrap();
    }
    assert_eq!(raised, 22);
    assert_eq!(sim.check(0, guard), Ok(()));
    assert_eq!(sim.check(0, DODGE), Ok(()));
}

#[test]
fn a_target_locked_guard_faces_the_locked_actor() {
    let bundle = clearing_bundle(23);
    for (guard, other) in [(0, 1), (1, 0)] {
        for (offset, expected) in [([0, 2_000], [0, 1]), ([-1_500, -1_500], [-1, -1])] {
            let mut sim = Simulation::new(&bundle, 2).unwrap();
            sim.enable_living();
            walk_to(&mut sim, guard, CLEARING);
            walk_to(
                &mut sim,
                other,
                [CLEARING[0] + offset[0], CLEARING[1] + offset[1]],
            );
            let mut frame = [IDLE; 2];
            frame[guard] = RegionIntent::UseSkill {
                skill: PRIMITIVE_GUARD_STANCE,
                target: Some(Target::Actor(other)),
                aim: [0, 0],
            };
            sim.step(&frame).unwrap();
            let CombatActionState::Guard { facing, .. } = sim.fighter(guard).unwrap().action else {
                panic!("guard not raised");
            };
            // Both walks stop within 50 mm, so compare to within a few degrees.
            let length = if expected[0] == 0 { 1_000 } else { 707 };
            for axis in 0..2 {
                let off = i32::from(facing[axis]) - expected[axis] * length;
                assert!(off.abs() < 60, "slot {guard}: {facing:?} for {offset:?}");
            }
        }
    }
}

#[test]
fn every_tick_after_a_bystander_just_guard_saves_and_restores() {
    let bundle = clearing_bundle(24);
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    sim.enable_living();
    walk_to(&mut sim, 0, CLEARING);
    walk_to(&mut sim, 1, [CLEARING[0], CLEARING[1] + 600]);
    // Actor 0 wakes a spirit whose first swing lands 63 ticks later: a
    // 60-tick telegraph and the three ticks its own strike holds the spirit.
    sim.step(&[skill(PRIMITIVE_LIGHT_STRIKE), IDLE]).unwrap();
    for _ in 1..59 {
        sim.step(&[IDLE; 2]).unwrap();
    }
    sim.step(&[IDLE, skill(PRIMITIVE_GUARD_STANCE)]).unwrap();
    let mut before = sim.stamina(1).unwrap().current();
    let (mut blocked, mut marked) = (false, false);
    for _ in 0..90 {
        sim.step(&[IDLE; 2]).unwrap();
        round_trip(&bundle, &sim);
        let stamina = sim.stamina(1).unwrap();
        let fighter = *sim.fighter(1).unwrap();
        blocked |= stamina.current() < before;
        before = stamina.current();
        assert_eq!(fighter.hp, MAX_FIGHTER_HP, "a Just Guard takes no chip");
        // Nothing but the marker accounts for the delay on these ticks.
        marked |= fighter.combat_recovery_ticks > 0
            && fighter
                == Fighter {
                    combat_recovery_ticks: fighter.combat_recovery_ticks,
                    ..Fighter::default()
                };
    }
    assert!(blocked, "the spirit must reach the bystander's guard");
    assert!(
        marked,
        "the guard must end before the delay is short enough"
    );
    assert_eq!(sim.fighter(1).unwrap(), &Fighter::default());
}

#[test]
fn restore_refuses_a_spirit_off_valid_ground() {
    let bundle = clearing_bundle(25);
    let mut sim = duelist(&bundle);
    sim.step(&[skill(PRIMITIVE_LIGHT_STRIKE)]).unwrap();
    round_trip(&bundle, &sim);
    let spirit = *sim.training_spirit(0).unwrap();
    for (name, body) in [
        ("marker", spirit.marker),
        ("entrance", spirit.entrance),
        ("body", spirit.body),
    ] {
        let [x, y, z] = body.position.0;
        let at = |[x, y, z]: [i32; 3]| format!("\"{name}\":{{\"position\":[{x},{y},{z}]");
        // Outside the region, under the ground, hanging and inside the cottage.
        for bad in [
            [-5_000, y, z],
            [x, y - 2_000, z],
            [x, y + 2_000, z],
            [12_000, y, 12_000],
        ] {
            assert_eq!(
                forged(&bundle, &sim, &at([x, y, z]), &at(bad)).err(),
                Some("Invalid checkpoint population"),
                "{name} at {bad:?}"
            );
        }
    }
}

#[test]
fn crossing_a_border_leaves_the_spirit_behind() {
    let source = |id| Ok::<_, &'static str>(clearing_region(id));
    let mut atlas = Atlas::new(26, 1, source).unwrap();
    atlas.step(&[IDLE]).unwrap();
    atlas.enable_living();

    let stride = MM_PER_TICK as i16;
    let position = |atlas: &Atlas| atlas.whereabouts(0).unwrap().1.0;
    while position(&atlas)[2] < 36_000 {
        atlas.step(&[RegionIntent::Move([0, 0, stride])]).unwrap();
    }
    while position(&atlas)[0] < 61_500 {
        atlas.step(&[RegionIntent::Move([stride, 0, 0])]).unwrap();
    }
    atlas.step(&[skill(PRIMITIVE_LIGHT_STRIKE)]).unwrap();
    let fighter = |atlas: &Atlas| {
        let at = atlas.whereabouts(0).unwrap().0;
        *atlas.region(at).unwrap().fighter(0).unwrap()
    };
    let mut crossed = false;
    for _ in 0..60 {
        assert!(fighter(&atlas).training_spirit.is_some());
        let crossings = atlas.step(&[RegionIntent::Move([stride, 0, 0])]).unwrap();
        if let Some(crossing) = crossings.first() {
            assert_eq!(crossing.outcome, Ok(()));
            crossed = true;
            break;
        }
    }
    assert!(crossed);
    assert_eq!(atlas.whereabouts(0).unwrap().0, [1, 0]);
    assert!(fighter(&atlas).training_spirit.is_none());
    let left = atlas.region([0, 0]).unwrap();
    assert_eq!(left.fighter(0).unwrap(), &Fighter::default());
    for _ in 0..40 {
        let restored = Atlas::restore(source, &atlas.save().unwrap()).unwrap();
        assert_eq!(restored.digest().unwrap(), atlas.digest().unwrap());
        atlas.step(&[IDLE]).unwrap();
    }
    assert_eq!(fighter(&atlas), Fighter::default());
}

#[test]
fn a_leash_break_resets_both_combatants() {
    let bundle = clearing_bundle(27);
    let mut sim = duelist(&bundle);
    sim.step(&[skill(PRIMITIVE_LIGHT_STRIKE)]).unwrap();
    while sim.fighter(0).unwrap().hp == MAX_FIGHTER_HP {
        sim.step(&[IDLE]).unwrap();
    }
    assert!(sim.fighter(0).unwrap().poise_damage > 0);
    assert!(sim.fighter(0).unwrap().flinch_ticks > 0);
    let retreat = RegionIntent::Move([-(MM_PER_TICK as i16), 0, 0]);
    while let Some(spirit) = sim.training_spirit(0) {
        assert!(spirit.hp < SPIRIT_MAX_HP);
        assert!(sim.fighter(0).unwrap().hp < MAX_FIGHTER_HP);
        let intent = if sim.check(0, retreat).is_ok() {
            retreat
        } else {
            IDLE
        };
        sim.step(&[intent]).unwrap();
        round_trip(&bundle, &sim);
    }
    assert!(!sim.in_sanctuary([sim.actor(0).unwrap().0[0], CLEARING[1]]));
    assert_eq!(sim.fighter(0).unwrap(), &Fighter::default());
    settles_to_zero_bytes(&mut sim);

    // The next strike meets a fresh spirit.
    sim.step(&[skill(PRIMITIVE_LIGHT_STRIKE)]).unwrap();
    assert_eq!(sim.training_spirit(0).unwrap().hp, SPIRIT_MAX_HP);
}

#[test]
fn heavy_strikes_stagger_and_defeat_the_spirit() {
    let bundle = clearing_bundle(28);
    let mut sim = duelist(&bundle);
    let heavy = skill(PRIMITIVE_HEAVY_STRIKE);
    sim.step(&[heavy]).unwrap();
    let mut staggered = false;
    let mut xp = 0;
    for _ in 0..2_000 {
        let Some(spirit) = sim.training_spirit(0) else {
            break;
        };
        staggered |= spirit.staggered_ticks > 0;
        xp = sim.disciplines(0).unwrap().xp(DISCIPLINE_COMBAT);
        let input = if sim.check(0, heavy).is_ok() {
            heavy
        } else {
            IDLE
        };
        sim.step(&[input]).unwrap();
        round_trip(&bundle, &sim);
    }
    assert!(staggered, "heavy strikes must break the spirit's poise");
    assert!(sim.training_spirit(0).is_none(), "the spirit must fall");
    // One for the last hit and two for the victory.
    assert_eq!(sim.disciplines(0).unwrap().xp(DISCIPLINE_COMBAT), xp + 3);
    let fighter = sim.fighter(0).unwrap();
    assert_eq!((fighter.hp, fighter.poise_damage), (MAX_FIGHTER_HP, 0));
    assert_eq!(fighter.action, CombatActionState::Neutral);
    settles_to_zero_bytes(&mut sim);
}

#[test]
fn the_spirit_staggers_an_idle_fighter_who_cannot_dodge_out() {
    let bundle = clearing_bundle(29);
    let mut sim = duelist(&bundle);
    sim.step(&[skill(PRIMITIVE_LIGHT_STRIKE)]).unwrap();
    let staggered = |sim: &Simulation| {
        matches!(
            sim.fighter(0).unwrap().action,
            CombatActionState::Staggered { .. }
        )
    };
    for _ in 0..600 {
        if staggered(&sim) {
            break;
        }
        sim.step(&[IDLE]).unwrap();
    }
    // The blow holds the fighter before the stagger counts down.
    let hitstop = sim.fighter(0).unwrap().hitstop_ticks;
    assert!(hitstop > 0);
    let mut ticks = 0;
    while staggered(&sim) {
        ticks += 1;
        assert_eq!(sim.check(0, DODGE), Err("Staggered"));
        sim.step(&[IDLE]).unwrap();
        round_trip(&bundle, &sim);
    }
    assert_eq!(ticks, STAGGER_DURATION_TICKS + hitstop);
    assert_eq!(sim.check(0, DODGE), Ok(()));
}

#[test]
fn a_saved_spirit_has_bounded_combo_and_immunity() {
    let bundle = clearing_bundle(30);
    let mut sim = duelist(&bundle);
    sim.step(&[skill(PRIMITIVE_LIGHT_STRIKE)]).unwrap();
    let fresh = *sim.training_spirit(0).unwrap();
    let with = |hp, combo_hits, post_stagger_immunity_ticks| {
        let mut spirit = fresh;
        spirit.hp = hp;
        spirit.combo_hits = combo_hits;
        spirit.post_stagger_immunity_ticks = post_stagger_immunity_ticks;
        spirit.valid()
    };
    assert!(with(SPIRIT_MAX_HP, 0, POST_STAGGER_IMMUNITY_TICKS));
    assert!(!with(SPIRIT_MAX_HP, 0, POST_STAGGER_IMMUNITY_TICKS + 1));
    // Each combo hit costs at least 1 HP.
    assert!(with(SPIRIT_MAX_HP - 2, 2, 0));
    assert!(!with(SPIRIT_MAX_HP - 2, 3, 0));
    assert!(!with(SPIRIT_MAX_HP, 1, 0));
}

#[test]
fn a_strike_aimed_at_the_most_negative_axis_wakes_a_spirit() {
    let bundle = clearing_bundle(31);
    for aim in [[i16::MIN, 0], [0, i16::MIN], [i16::MIN; 2]] {
        let mut sim = duelist(&bundle);
        let from = sim.actor(0).unwrap().0;
        sim.step(&[RegionIntent::UseSkill {
            skill: PRIMITIVE_LIGHT_STRIKE,
            target: None,
            aim,
        }])
        .unwrap();
        let spirit = sim.training_spirit(0).unwrap().body.position.0;
        for (axis, aim) in [(0, aim[0]), (2, aim[1])] {
            let away = (spirit[axis] - from[axis]).signum();
            assert_eq!(away, i32::from(aim.signum()), "{aim:?}: {spirit:?}");
        }
        round_trip(&bundle, &sim);
        for _ in 0..90 {
            sim.step(&[IDLE]).unwrap();
        }
        round_trip(&bundle, &sim);
    }
}

#[test]
fn class_and_focus_stay_locked_while_a_spirit_is_awake() {
    let bundle = clearing_bundle(32);
    let mut sim = duelist(&bundle);
    let changes = [
        RegionIntent::AdvanceClass {
            class: CLASS_VANGUARD,
            confirm: false,
        },
        RegionIntent::SetFocus {
            slot: 0,
            discipline: Some(DISCIPLINE_FORAGING),
        },
    ];
    for change in changes {
        assert_eq!(sim.check(0, change), Ok(()));
    }
    sim.step(&[skill(PRIMITIVE_LIGHT_STRIKE)]).unwrap();
    let locked = SpecializationError::ActivityLocked(ActivityLock::Combat).as_str();
    let mut only_the_spirit = 0;
    for _ in 0..SPIRIT_TELEGRAPH_TICKS {
        for change in changes {
            assert_eq!(sim.check(0, change), Err(locked), "tick {}", sim.tick());
        }
        only_the_spirit += u32::from(sim.fighter(0).unwrap().action == CombatActionState::Neutral);
        sim.step(&[IDLE]).unwrap();
        assert!(sim.training_spirit(0).is_some());
    }
    assert!(only_the_spirit > 0);
}

/// The compatibility boundary in `session.rs`: a recording that changes class or
/// focus beside an awake spirit, which was legal before H1, is refused there.
#[test]
fn a_recording_that_changes_class_beside_a_spirit_is_refused_at_its_tick() {
    let file = std::env::temp_dir().join(format!("elnath-spirit-{}.json", std::process::id()));
    let mut session = SessionJournal::new_region(&clearing_bundle(32), 1).unwrap();
    session.enable_living();
    let sheltered = |session: &SessionJournal| {
        let sim = session.region([0, 0]).unwrap();
        let at = sim.actor(0).unwrap().0;
        sim.in_sanctuary([at[0], at[2]])
    };
    for _ in 0..2_000 {
        if sheltered(&session) {
            session.step(&[RegionIntent::Move([50, 0, 50])]).unwrap();
        }
    }
    assert!(!sheltered(&session));
    session.step(&[skill(PRIMITIVE_LIGHT_STRIKE)]).unwrap();
    // Until the strike is over and only the spirit is left to lock anything.
    let fighting = |session: &SessionJournal| {
        let sim = session.region([0, 0]).unwrap();
        assert!(sim.training_spirit(0).is_some());
        sim.fighter(0).unwrap().action != CombatActionState::Neutral
    };
    while fighting(&session) {
        session.step(&[IDLE]).unwrap();
    }
    let tick = session.tick();
    // A step that starts a new entry, for the edit below to replace.
    session.step(&[RegionIntent::Move([1, 0, 0])]).unwrap();
    session.save(&file).unwrap();
    let source = |id| Ok::<_, &str>(clearing_region(id));
    assert!(SessionJournal::load_verified(&file, source).is_ok());

    let text = std::fs::read(&file).unwrap();
    let locked = SpecializationError::ActivityLocked(ActivityLock::Combat).as_str();
    for change in [
        RegionIntent::AdvanceClass {
            class: CLASS_VANGUARD,
            confirm: false,
        },
        RegionIntent::SetFocus {
            slot: 0,
            discipline: Some(DISCIPLINE_FORAGING),
        },
    ] {
        let mut doc: serde_json::Value = serde_json::from_slice(&text).unwrap();
        let entries = doc["session"]["entries"].as_array_mut().unwrap();
        let last = entries.last_mut().unwrap();
        assert_eq!(last["tick"], tick);
        last["inputs"] = serde_json::to_value([change]).unwrap();
        std::fs::write(&file, doc.to_string()).unwrap();
        let error = SessionJournal::load_verified(&file, source).err().unwrap();
        assert_eq!(error.to_string(), format!("Tick {tick}: {locked}"));
    }
    std::fs::remove_file(&file).unwrap();
}

/// The remaining ticks of the spirit's telegraph.
fn telegraph(sim: &Simulation) -> u8 {
    match sim.training_spirit(0).unwrap().phase {
        SpiritPhase::Telegraph {
            remaining_ticks, ..
        } => remaining_ticks,
        phase => panic!("not in a telegraph: {phase:?}"),
    }
}

#[test]
fn each_side_of_a_contact_is_released_by_its_own_hitstop() {
    let bundle = clearing_bundle(33);
    let mut sim = duelist(&bundle);
    sim.step(&[skill(PRIMITIVE_LIGHT_STRIKE)]).unwrap();
    while sim.training_spirit(0).unwrap().hp == SPIRIT_MAX_HP {
        sim.step(&[IDLE]).unwrap();
    }
    let hit = *sim.fighter(0).unwrap();
    assert_eq!((hit.hitstop_ticks, hit.spirit_hitstop_ticks), (3, 3));
    let (was, warned) = (hit.phase_ticks, telegraph(&sim));
    let hp = sim.training_spirit(0).unwrap().hp;
    for (own, spirit) in [(3, 3), (3, 6), (3, 1)] {
        let mut sim = forged(
            &bundle,
            &sim,
            "\"spirit_hitstop_ticks\":3",
            &format!("\"spirit_hitstop_ticks\":{spirit}"),
        )
        .unwrap();
        for tick in 1..=8_u8 {
            sim.step(&[IDLE]).unwrap();
            round_trip(&bundle, &sim);
            let fighter = sim.fighter(0).unwrap();
            assert_eq!(fighter.hitstop_ticks, 3_u8.saturating_sub(tick));
            assert_eq!(
                fighter.spirit_hitstop_ticks,
                u8::saturating_sub(spirit, tick)
            );
            // Six active ticks, the first of them spent on the contact.
            let ran = tick.saturating_sub(own);
            assert_eq!(fighter.action, CombatActionState::Active);
            assert_eq!(fighter.phase_ticks, was - ran, "{own}/{spirit} at {tick}");
            assert_eq!(telegraph(&sim), warned - tick.saturating_sub(spirit));
            // The cooldown is not part of the action and never freezes.
            assert_eq!(
                fighter.cooldown_ticks,
                hit.cooldown_ticks - u16::from(tick),
                "{own}/{spirit} at {tick}"
            );
            assert_eq!(sim.training_spirit(0).unwrap().hp, hp, "hit twice");
        }
    }
}

#[test]
fn hitstop_holds_only_the_actors_in_the_contact() {
    let bundle = clearing_bundle(34);
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    sim.enable_living();
    walk_to(&mut sim, 0, CLEARING);
    walk_to(&mut sim, 1, [CLEARING[0], CLEARING[1] + 8_000]);
    sim.step(&[skill(PRIMITIVE_HEAVY_STRIKE), IDLE]).unwrap();
    while sim.fighter(0).unwrap().hitstop_ticks == 0 {
        sim.step(&[IDLE; 2]).unwrap();
    }
    assert_eq!(sim.fighter(0).unwrap().hitstop_ticks, 6);
    assert_eq!(sim.fighter(1).unwrap().hitstop_ticks, 0);
    assert_eq!(sim.check(1, DODGE), Ok(()));
}

#[test]
fn a_held_fighter_starts_nothing_and_a_longer_hold_is_no_save() {
    let bundle = clearing_bundle(35);
    let mut sim = duelist(&bundle);
    // Any cooldown keeps the fighter in the save, where the edit finds it.
    sim.step(&[skill(PRIMITIVE_FORAGE_HARVEST)]).unwrap();
    let tail = format!(
        "\"combat_recovery_ticks\":{}",
        sim.fighter(0).unwrap().combat_recovery_ticks
    );
    let with = |field: &str, ticks: u8| {
        forged(&bundle, &sim, &tail, &format!("{tail},\"{field}\":{ticks}"))
    };
    let mut held = with("hitstop_ticks", LONGEST_HITSTOP_TICKS).unwrap();
    for _ in 0..LONGEST_HITSTOP_TICKS {
        for action in [
            DODGE,
            skill(PRIMITIVE_LIGHT_STRIKE),
            skill(PRIMITIVE_GUARD_STANCE),
        ] {
            assert_eq!(held.check(0, action), Err("Held by hitstop"), "{action:?}");
        }
        let before = held.digest().unwrap();
        assert_eq!(held.step(&[DODGE]), Err("Held by hitstop"));
        assert_eq!(held.digest().unwrap(), before);
        // Walking is no action. It goes on.
        held.step(&[RegionIntent::Move([10, 0, 0])]).unwrap();
    }
    assert_eq!(held.check(0, DODGE), Ok(()));

    let invalid = Some("Invalid checkpoint population");
    assert_eq!(
        with("hitstop_ticks", LONGEST_HITSTOP_TICKS + 1).err(),
        invalid
    );
    // There is no spirit to hold.
    assert_eq!(with("spirit_hitstop_ticks", 1).err(), invalid);
}

/// A hold can outlast the cooldown, so the cooldown alone must not free a forage.
#[test]
fn a_held_fighter_forages_only_after_the_hold() {
    let bundle = clearing_bundle(37);
    let mut sim = duelist(&bundle);
    let forage = skill(PRIMITIVE_FORAGE_HARVEST);
    sim.step(&[forage]).unwrap();
    let fighter = sim.fighter(0).unwrap();
    let from = format!("\"cooldown_ticks\":{}", fighter.cooldown_ticks);
    let tail = format!(
        "\"combat_recovery_ticks\":{}",
        fighter.combat_recovery_ticks
    );
    let ready = forged(&bundle, &sim, &from, "\"cooldown_ticks\":0").unwrap();
    assert_eq!(ready.check(0, forage), Ok(()));

    let hold = format!("{tail},\"hitstop_ticks\":{LONGEST_HITSTOP_TICKS}");
    let mut held = forged(&bundle, &ready, &tail, &hold).unwrap();
    let carried = held.inventory(0).unwrap().clone();
    for _ in 0..LONGEST_HITSTOP_TICKS {
        assert_eq!(held.fighter(0).unwrap().cooldown_ticks, 0);
        // The digest covers stamina and inventory.
        let before = held.digest().unwrap();
        assert_eq!(held.step(&[forage]), Err("Held by hitstop"));
        assert_eq!(held.digest().unwrap(), before);
        held.step(&[IDLE]).unwrap();
    }
    assert_eq!(held.inventory(0).unwrap(), &carried);
    held.step(&[forage]).unwrap();
    assert_ne!(held.inventory(0).unwrap(), &carried);
}

/// The light cooldown runs out inside the strike it belongs to. Early recovery
/// refuses a new strike or guard; the last `MELEE_INPUT_BUFFER_TICKS` ticks
/// buffer it without cutting recovery short.
#[test]
fn a_strike_recovers_in_full_before_the_next_strike_or_guard() {
    let bundle = clearing_bundle(36);
    let mut sim = duelist(&bundle);
    let again = [
        skill(PRIMITIVE_LIGHT_STRIKE),
        skill(PRIMITIVE_HEAVY_STRIKE),
        skill(PRIMITIVE_GUARD_STANCE),
    ];
    sim.step(&[again[0]]).unwrap();
    let entered = sim.tick();
    let mut recovering = 0;
    while sim.check(0, again[0]).is_err() {
        if sim.fighter(0).unwrap().cooldown_ticks == 0
            && matches!(
                sim.fighter(0).unwrap().action,
                CombatActionState::Recovery { .. }
            )
        {
            recovering += 1;
            for intent in again {
                assert_eq!(sim.check(0, intent), Err("Still recovering from a strike"));
            }
        }
        sim.step(&[IDLE]).unwrap();
    }
    assert!(recovering > 0);
    // At the start of the buffer window (6 ticks before recovery ends), all three
    // are accepted for buffering, yet recovery still runs its full 24 ticks.
    assert_eq!(
        sim.fighter(0).unwrap().phase_ticks,
        MELEE_INPUT_BUFFER_TICKS + 1
    );
    for intent in again {
        assert_eq!(sim.check(0, intent), Ok(()));
    }
    // Buffer a light strike 6 ticks early and verify it starts at tick entered + 45.
    let mut buffered = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
    buffered.step(&[again[0]]).unwrap();
    assert!(matches!(
        buffered.fighter(0).unwrap().action,
        CombatActionState::Recovery { .. }
    ));
    assert!(buffered.fighter(0).unwrap().buffered_action.is_some());
    while buffered.fighter(0).unwrap().action != CombatActionState::Startup {
        buffered.step(&[IDLE]).unwrap();
    }
    assert_eq!(buffered.tick() - entered, 45);
    assert_eq!(buffered.fighter(0).unwrap().buffered_action, None);

    // Waiting out the remaining recovery ticks without buffering starts on the same tick 45.
    for _ in 0..MELEE_INPUT_BUFFER_TICKS {
        sim.step(&[IDLE]).unwrap();
    }
    sim.step(&[again[0]]).unwrap();
    assert_eq!(sim.tick() - entered, 45);
    assert_eq!(sim.digest().unwrap(), buffered.digest().unwrap());
}

#[test]
fn early_press_buffer_fires_for_strike_guard_dodge_and_overrides_with_newest() {
    let bundle = clearing_bundle(38);
    let light = skill(PRIMITIVE_LIGHT_STRIKE);
    let heavy = skill(PRIMITIVE_HEAVY_STRIKE);
    let guard = skill(PRIMITIVE_GUARD_STANCE);

    for (queued, expected_action) in [
        (light, CombatActionState::Startup),
        (heavy, CombatActionState::Startup),
        (
            guard,
            CombatActionState::Guard {
                facing: [1_000, 0],
                guard_ticks: 0,
            },
        ),
    ] {
        let mut sim = duelist(&bundle);
        sim.step(&[light]).unwrap();
        let entered = sim.tick();
        while sim.fighter(0).unwrap().phase_ticks != MELEE_INPUT_BUFFER_TICKS + 1
            || !matches!(
                sim.fighter(0).unwrap().action,
                CombatActionState::Recovery { .. }
            )
        {
            sim.step(&[IDLE]).unwrap();
        }
        // Buffer at the earliest legal tick (6 ticks before recovery completes).
        sim.step(&[queued]).unwrap();
        round_trip(&bundle, &sim);
        let mut restored = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
        for _ in 0..MELEE_INPUT_BUFFER_TICKS {
            sim.step(&[IDLE]).unwrap();
            restored.step(&[IDLE]).unwrap();
            assert_eq!(sim.digest().unwrap(), restored.digest().unwrap());
        }
        assert_eq!(sim.tick() - entered, 45);
        assert_eq!(sim.fighter(0).unwrap().action, expected_action);
        assert_eq!(sim.fighter(0).unwrap().buffered_action, None);
    }

    // Newest press replaces an earlier buffered press before firing.
    let mut sim = duelist(&bundle);
    sim.step(&[light]).unwrap();
    while sim.fighter(0).unwrap().phase_ticks != 5
        || !matches!(
            sim.fighter(0).unwrap().action,
            CombatActionState::Recovery { .. }
        )
    {
        sim.step(&[IDLE]).unwrap();
    }
    sim.step(&[light]).unwrap();
    sim.step(&[guard]).unwrap();
    for _ in 0..3 {
        sim.step(&[IDLE]).unwrap();
    }
    assert!(matches!(
        sim.fighter(0).unwrap().action,
        CombatActionState::Guard { .. }
    ));
    assert_eq!(sim.fighter(0).unwrap().buffered_action, None);
}

#[test]
fn buffered_press_expires_when_blocked_and_forged_buffers_are_rejected() {
    let bundle = clearing_bundle(39);
    let light = skill(PRIMITIVE_LIGHT_STRIKE);
    let mut sim = duelist(&bundle);
    sim.step(&[light]).unwrap();
    while sim.fighter(0).unwrap().phase_ticks != 5
        || !matches!(
            sim.fighter(0).unwrap().action,
            CombatActionState::Recovery { .. }
        )
    {
        sim.step(&[IDLE]).unwrap();
    }
    // Buffer a strike 4 ticks before recovery ends so the saved payload carries
    // a live `buffered_action` for the forged-restore checks below.
    sim.step(&[light]).unwrap();
    assert!(sim.fighter(0).unwrap().buffered_action.is_some());
    // Also verify walking into sanctuary prevents a buffered strike from firing and expires it.
    let mut edge_x = 12_000;
    while sim.in_sanctuary([edge_x, 12_000]) {
        edge_x += 100;
    }
    let mut sanc = duelist(&bundle);
    walk_to(&mut sanc, 0, [edge_x + 120, 12_000]);
    sanc.step(&[light]).unwrap();
    while sanc.fighter(0).unwrap().phase_ticks != 5
        || !matches!(
            sanc.fighter(0).unwrap().action,
            CombatActionState::Recovery { .. }
        )
    {
        sanc.step(&[IDLE]).unwrap();
    }
    sanc.step(&[light]).unwrap();
    // Walk west into sanctuary before recovery ends.
    for _ in 0..MELEE_INPUT_BUFFER_TICKS + 1 {
        sanc.step(&[RegionIntent::Move([-(MM_PER_TICK as i16), 0, 0])])
            .unwrap();
    }
    assert!(sanc.in_sanctuary([sanc.actor(0).unwrap().0[0], sanc.actor(0).unwrap().0[2]]));
    assert_eq!(sanc.fighter(0).unwrap().action, CombatActionState::Neutral);
    assert_eq!(sanc.fighter(0).unwrap().buffered_action, None);

    // Forged buffered_action validation on restore.
    let invalid = Some("Invalid checkpoint population");
    let saved_rem = format!("\"remaining_ticks\":{MELEE_INPUT_BUFFER_TICKS}");
    assert_eq!(
        forged(&bundle, &sim, &saved_rem, "\"remaining_ticks\":0").err(),
        invalid
    );
    assert_eq!(
        forged(
            &bundle,
            &sim,
            &saved_rem,
            &format!("\"remaining_ticks\":{}", MELEE_INPUT_BUFFER_TICKS + 1)
        )
        .err(),
        invalid
    );
    assert_eq!(
        forged(&bundle, &sim, "\"target\":null", "\"target\":{\"Actor\":9}").err(),
        invalid
    );
    assert_eq!(
        forged(
            &bundle,
            &sim,
            "\"target\":null",
            "\"target\":{\"Resident\":9}"
        )
        .err(),
        invalid
    );
}

#[test]
fn fighter_flinches_on_connecting_hit_and_buffers_late_flinch_escape() {
    let bundle = clearing_bundle(40);
    let mut sim = duelist(&bundle);
    let light = skill(PRIMITIVE_LIGHT_STRIKE);
    let guard = skill(PRIMITIVE_GUARD_STANCE);
    sim.step(&[light]).unwrap();

    // Wait for the Training Spirit's first unblocked blow (non-staggering: 35 < 100 poise).
    while sim.fighter(0).unwrap().hp == MAX_FIGHTER_HP {
        sim.step(&[IDLE]).unwrap();
    }
    let f = *sim.fighter(0).unwrap();
    assert_eq!(f.action, CombatActionState::Neutral);
    assert!(f.hitstop_ticks > 0);
    assert_eq!(f.flinch_ticks, HEAVY_FLINCH_TICKS);
    assert!(f.poise_damage > 0 && f.poise_damage < f.poise_threshold);
    round_trip(&bundle, &sim);

    // Hitstop freezes flinch; nothing may start during hitstop.
    for _ in 0..f.hitstop_ticks {
        assert_eq!(sim.fighter(0).unwrap().flinch_ticks, HEAVY_FLINCH_TICKS);
        assert_eq!(sim.check(0, light), Err("Held by hitstop"));
        assert_eq!(sim.check(0, DODGE), Err("Held by hitstop"));
        sim.step(&[IDLE]).unwrap();
        round_trip(&bundle, &sim);
    }

    // Early flinch refuses movement, gather, strikes, guard, and dodge.
    let early_ticks = HEAVY_FLINCH_TICKS - MELEE_INPUT_BUFFER_TICKS;
    for _ in 0..early_ticks {
        for blocked in [
            RegionIntent::Move([10, 0, 0]),
            RegionIntent::Gather,
            light,
            guard,
            DODGE,
        ] {
            assert_eq!(sim.check(0, blocked), Err("Flinching"), "{blocked:?}");
        }
        sim.step(&[IDLE]).unwrap();
        round_trip(&bundle, &sim);
    }

    // In the last MELEE_INPUT_BUFFER_TICKS ticks of flinch, movement is still
    // refused while a melee guard or dodge can be buffered and fires on the first free tick.
    assert_eq!(
        sim.fighter(0).unwrap().flinch_ticks,
        MELEE_INPUT_BUFFER_TICKS
    );
    assert_eq!(
        sim.check(0, RegionIntent::Move([10, 0, 0])),
        Err("Flinching")
    );
    assert_eq!(sim.check(0, guard), Ok(()));
    assert_eq!(sim.check(0, DODGE), Ok(()));

    let mut with_dodge = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
    with_dodge.step(&[DODGE]).unwrap();
    assert!(with_dodge.dodge(0).is_none());
    for _ in 1..MELEE_INPUT_BUFFER_TICKS {
        with_dodge.step(&[IDLE]).unwrap();
        assert!(with_dodge.dodge(0).is_none());
    }
    with_dodge.step(&[IDLE]).unwrap();
    assert!(with_dodge.dodge(0).is_some());
    assert_eq!(with_dodge.fighter(0).unwrap().flinch_ticks, 0);

    // Forged flinch_ticks validation on restore.
    let invalid = Some("Invalid checkpoint population");
    let flinch_field = format!("\"flinch_ticks\":{}", sim.fighter(0).unwrap().flinch_ticks);
    assert_eq!(
        forged(
            &bundle,
            &sim,
            &flinch_field,
            &format!("\"flinch_ticks\":{}", LONGEST_FLINCH_TICKS + 1)
        )
        .err(),
        invalid
    );
    assert_eq!(
        forged(
            &bundle,
            &sim,
            "\"action\":\"Neutral\"",
            "\"action\":{\"Staggered\":{\"remaining_ticks\":5}}"
        )
        .err(),
        invalid
    );
}

#[test]
fn connecting_hit_interrupts_startup_and_rear_guard_while_frontal_guard_avoids_flinch() {
    let bundle = clearing_bundle(41);
    let light = skill(PRIMITIVE_LIGHT_STRIKE);

    // Case 1: Fighter starts a strike 4 ticks before the spirit's blow lands -> CounterHit interrupts Startup into flinch!
    let mut sim = duelist(&bundle);
    sim.step(&[light]).unwrap();
    let t_enter = sim.tick();
    // First strike holds spirit for 3 ticks, so spirit's 60-tick telegraph lands on t_enter + 63.
    while sim.tick() < t_enter + 58 {
        sim.step(&[IDLE]).unwrap();
    }
    sim.step(&[light]).unwrap();
    assert_eq!(sim.fighter(0).unwrap().action, CombatActionState::Startup);
    while sim.tick() < t_enter + 63 {
        sim.step(&[IDLE]).unwrap();
    }
    let f = sim.fighter(0).unwrap();
    assert_eq!(f.action, CombatActionState::Neutral);
    assert!(f.pending_strike.is_none());
    // CounterHit adds +6 ticks to HEAVY_FLINCH_TICKS (36 + 6 = 42).
    assert_eq!(
        f.flinch_ticks,
        HEAVY_FLINCH_TICKS + COUNTER_HIT_HITSTUN_BONUS_TICKS
    );

    // Case 2: Frontal guard blocks without flinching.
    let mut frontal = duelist(&bundle);
    frontal.step(&[light]).unwrap();
    let t0 = frontal.tick();
    while frontal.tick() < t0 + 60 {
        frontal.step(&[IDLE]).unwrap();
    }
    frontal
        .step(&[RegionIntent::UseSkill {
            skill: PRIMITIVE_GUARD_STANCE,
            target: None,
            aim: [1_000, 0],
        }])
        .unwrap();
    while frontal.tick() < t0 + 63 {
        frontal.step(&[IDLE]).unwrap();
    }
    let fg = frontal.fighter(0).unwrap();
    assert!(matches!(fg.action, CombatActionState::Guard { .. }));
    assert_eq!(fg.flinch_ticks, 0);

    // Case 3: Guarding away from the spirit leaves the back open -> hit interrupts guard and applies flinch!
    let mut rear = duelist(&bundle);
    rear.step(&[light]).unwrap();
    let t1 = rear.tick();
    while rear.tick() < t1 + 60 {
        rear.step(&[IDLE]).unwrap();
    }
    rear.step(&[RegionIntent::UseSkill {
        skill: PRIMITIVE_GUARD_STANCE,
        target: None,
        aim: [-1_000, 0],
    }])
    .unwrap();
    while rear.tick() < t1 + 63 {
        rear.step(&[IDLE]).unwrap();
    }
    let rg = rear.fighter(0).unwrap();
    assert_eq!(rg.action, CombatActionState::Neutral);
    assert_eq!(rg.flinch_ticks, HEAVY_FLINCH_TICKS);
}

#[test]
fn rev_0_restore_rejects_forged_flinch_and_buffered_action() {
    let bundle = clearing_bundle(42);
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    assert_eq!(sim.living_rev(), 0);
    sim.step(&[IDLE]).unwrap();
    let invalid = Some("Invalid checkpoint population");

    let flinching = Fighter {
        flinch_ticks: 3,
        ..Fighter::default()
    };
    let flinch_json = format!(
        "\"progress\":0,\"fighter\":{}",
        serde_json::to_string(&flinching).unwrap()
    );
    assert_eq!(
        forged(&bundle, &sim, "\"progress\":0", &flinch_json).err(),
        invalid
    );

    let buffered = Fighter {
        buffered_action: Some(BufferedMeleeAction {
            kind: BufferedMeleeKind::Dodge {
                direction: [1_000, 0],
            },
            remaining_ticks: MELEE_INPUT_BUFFER_TICKS,
        }),
        ..Fighter::default()
    };
    let buffer_json = format!(
        "\"progress\":0,\"fighter\":{}",
        serde_json::to_string(&buffered).unwrap()
    );
    assert_eq!(
        forged(&bundle, &sim, "\"progress\":0", &buffer_json).err(),
        invalid
    );
}

#[test]
fn restore_rejects_buffered_action_in_unbufferable_states() {
    let bundle = clearing_bundle(43);
    let light = skill(PRIMITIVE_LIGHT_STRIKE);
    let mut sim = duelist(&bundle);
    sim.step(&[light]).unwrap();
    // Save a live buffered action during late recovery, then forge Staggered / GuardBroken
    // alongside it and confirm both Fighter::valid and Simulation::restore reject it.
    while sim.fighter(0).unwrap().phase_ticks != 5
        || !matches!(
            sim.fighter(0).unwrap().action,
            CombatActionState::Recovery { .. }
        )
    {
        sim.step(&[IDLE]).unwrap();
    }
    sim.step(&[light]).unwrap();
    assert!(sim.fighter(0).unwrap().buffered_action.is_some());

    let buf = sim.fighter(0).unwrap().buffered_action;
    for action in [
        CombatActionState::Staggered { remaining_ticks: 5 },
        CombatActionState::GuardBroken { remaining_ticks: 5 },
        CombatActionState::Startup,
        CombatActionState::Active,
    ] {
        let mut bad = *sim.fighter(0).unwrap();
        bad.action = action;
        bad.phase_ticks = 0;
        bad.buffered_action = buf;
        assert!(!bad.valid(), "must reject buffer during {action:?}");
    }

    let invalid = Some("Invalid checkpoint population");
    let rec_action = "\"action\":{\"Recovery\":{\"punishable\":true}}";
    let rec_phase = format!("\"phase_ticks\":{}", sim.fighter(0).unwrap().phase_ticks);
    for forged_action in [
        "\"action\":{\"Staggered\":{\"remaining_ticks\":5}}",
        "\"action\":{\"GuardBroken\":{\"remaining_ticks\":5}}",
    ] {
        let saved = sim.save().unwrap();
        let text = payload(&saved)
            .replace(rec_action, forged_action)
            .replace(&rec_phase, "\"phase_ticks\":0");
        assert_eq!(
            Simulation::restore(&bundle, &resealed(text)).err(),
            invalid,
            "{forged_action}"
        );
    }
}

#[test]
fn crossing_a_border_clears_a_pending_buffered_action() {
    let source = |id| Ok::<_, &'static str>(clearing_region(id));
    let mut atlas = Atlas::new(44, 1, source).unwrap();
    atlas.step(&[IDLE]).unwrap();
    atlas.enable_living();

    let stride = MM_PER_TICK as i16;
    let position = |atlas: &Atlas| atlas.whereabouts(0).unwrap().1.0;
    while position(&atlas)[2] < 36_000 {
        atlas.step(&[RegionIntent::Move([0, 0, stride])]).unwrap();
    }
    // Walk close to the eastern border (64_000 mm), then dodge east into recovery
    // with no awake Training Spirit and walk to the edge before buffering Guard Stance.
    while position(&atlas)[0] < 61_500 {
        atlas.step(&[RegionIntent::Move([stride, 0, 0])]).unwrap();
    }
    atlas.step(&[RegionIntent::Dodge([1_000, 0])]).unwrap();
    while atlas
        .region([0, 0])
        .unwrap()
        .dodge(0)
        .is_some_and(|d| d.remaining_ticks() > 4)
    {
        let step = if position(&atlas)[0] < 63_400 {
            RegionIntent::Move([stride, 0, 0])
        } else {
            IDLE
        };
        atlas.step(&[step]).unwrap();
    }
    assert_eq!(atlas.whereabouts(0).unwrap().0, [0, 0]);
    assert!(atlas.region([0, 0]).unwrap().training_spirit(0).is_none());
    atlas.step(&[skill(PRIMITIVE_GUARD_STANCE)]).unwrap();
    assert!(
        atlas
            .region([0, 0])
            .unwrap()
            .fighter(0)
            .unwrap()
            .buffered_action
            .is_some()
    );

    // Walk east across the border while the buffered action is still pending.
    let mut crossed = false;
    for _ in 0..3 {
        assert!(
            atlas
                .region([0, 0])
                .unwrap()
                .fighter(0)
                .unwrap()
                .buffered_action
                .is_some(),
            "buffered action must still be pending right before crossing"
        );
        let crossings = atlas.step(&[RegionIntent::Move([stride, 0, 0])]).unwrap();
        if crossings.first().is_some_and(|c| c.outcome.is_ok()) {
            crossed = true;
            break;
        }
    }
    assert!(crossed, "actor must cross into [1, 0]");
    assert_eq!(atlas.whereabouts(0).unwrap().0, [1, 0]);
    assert_eq!(
        atlas
            .region([1, 0])
            .unwrap()
            .fighter(0)
            .unwrap()
            .buffered_action,
        None
    );
}

/// Restore `sim` with its idle fighter flinching once `hitstop` ends. Zero
/// fields are left out, and the rest follow in the order a save has them.
fn flinching(bundle: &WorldBundle, sim: &Simulation, hitstop: u8, flinch: u8) -> Simulation {
    let delay = sim.fighter(0).unwrap().combat_recovery_ticks;
    let last = &format!("\"combat_recovery_ticks\":{delay}");
    let hitstop = match hitstop {
        0 => String::new(),
        ticks => format!(",\"hitstop_ticks\":{ticks}"),
    };
    let held = format!("{last}{hitstop},\"flinch_ticks\":{flinch}");
    forged(bundle, sim, last, &held).unwrap()
}

/// Ticks until `done`, stepping idle and saving and restoring at each one.
fn ticks_until(
    bundle: &WorldBundle,
    sim: &mut Simulation,
    done: impl Fn(&Simulation) -> bool,
) -> i32 {
    for tick in 0..200 {
        if done(sim) {
            return tick;
        }
        sim.step(&[IDLE]).unwrap();
        round_trip(bundle, sim);
    }
    panic!("never done: {:?}", sim.fighter(0));
}

/// Steps until the strike in `strike` connects, on its first active tick.
fn first_contact(bundle: &WorldBundle, strike: SkillPrimitiveId) -> Simulation {
    let mut sim = duelist(bundle);
    sim.step(&[skill(strike)]).unwrap();
    while sim.fighter(0).unwrap().action == CombatActionState::Startup {
        sim.step(&[IDLE]).unwrap();
    }
    let fighter = sim.fighter(0).unwrap();
    assert_eq!(fighter.action, CombatActionState::Active);
    assert!(fighter.hitstop_ticks > 0, "connects on the first tick");
    sim
}

/// Hit advantage is when the target can next strike, less when the attacker can.
#[test]
fn a_light_hit_is_minus_11_ticks_and_a_heavy_hit_plus_7() {
    let bundle = clearing_bundle(45);
    // The last tick of a cooldown keeps the target in the save, where the edit
    // finds it, and is over before any flinch.
    let mut target = duelist(&bundle);
    target.step(&[skill(PRIMITIVE_FORAGE_HARVEST)]).unwrap();
    while target.fighter(0).unwrap().cooldown_ticks > 1 {
        target.step(&[IDLE]).unwrap();
    }
    // A press that starts its strike at once, neither refused nor buffered.
    let can_strike = |sim: &Simulation| {
        let mut pressed = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
        pressed.step(&[skill(PRIMITIVE_LIGHT_STRIKE)]).is_ok()
            && pressed.fighter(0).unwrap().action == CombatActionState::Startup
    };
    for (strike, hitstop, flinch, advantage) in [
        (PRIMITIVE_LIGHT_STRIKE, 3, 18, -11),
        (PRIMITIVE_HEAVY_STRIKE, 6, 36, 7),
    ] {
        let mut attacker = first_contact(&bundle, strike);
        let hit = *attacker.fighter(0).unwrap();
        assert_eq!(hit.hitstop_ticks, hitstop);
        assert_eq!(hit.active_strike.unwrap().hitstun_ticks, flinch);
        let attacker = ticks_until(&bundle, &mut attacker, can_strike);
        // A fighter who took that hit on the same tick.
        let mut struck = flinching(&bundle, &target, hitstop, flinch);
        let struck = ticks_until(&bundle, &mut struck, can_strike);
        assert_eq!(struck, i32::from(hitstop + flinch));
        assert_eq!(struck - attacker, advantage);
    }
}

/// Saves from before the 60 Hz reaction counts hold lower ones. They load as
/// they are and run out on time.
#[test]
fn reactions_saved_under_the_old_counts_run_out_as_saved() {
    let bundle = clearing_bundle(46);
    let mut sim = duelist(&bundle);
    sim.step(&[skill(PRIMITIVE_FORAGE_HARVEST)]).unwrap();
    let step = RegionIntent::Move([1, 0, 0]);
    let runs_out = |mut old: Simulation, ticks: i32, reason| {
        round_trip(&bundle, &old);
        assert_eq!(old.check(0, step), Err(reason), "{ticks}");
        let left = ticks_until(&bundle, &mut old, |sim| sim.check(0, step).is_ok());
        assert_eq!(left, ticks, "{reason}");
    };
    // The last is the longest old flinch: a technique's 24 and a punish bonus of 5.
    for ticks in [9, 18, 29] {
        let old = flinching(&bundle, &sim, 0, ticks);
        assert_eq!(old.fighter(0).unwrap().flinch_ticks, ticks);
        runs_out(old, i32::from(ticks), "Flinching");
    }
    for (action, ticks, reason) in [
        ("Staggered", 18, "Staggered"),
        ("GuardBroken", 24, "Guard broken"),
    ] {
        let held = format!("\"action\":{{\"{action}\":{{\"remaining_ticks\":{ticks}}}}}");
        let old = forged(&bundle, &sim, "\"action\":\"Neutral\"", &held).unwrap();
        runs_out(old, ticks, reason);
    }
}

/// A swing holds its whole strike, so an old save's hitstun differs from
/// today's. It loads with today's at every active tick, before and after contact.
#[test]
fn a_strike_saved_mid_swing_under_the_old_hitstun_loads_with_todays() {
    let bundle = clearing_bundle(47);
    let invalid = Some("Invalid checkpoint population");
    for (strike, old, now) in [
        (PRIMITIVE_LIGHT_STRIKE, 9, LIGHT_FLINCH_TICKS),
        (PRIMITIVE_HEAVY_STRIKE, 18, HEAVY_FLINCH_TICKS),
    ] {
        let mut sim = first_contact(&bundle, strike);
        let today = format!("\"hitstun_ticks\":{now}");
        let with = |sim: &Simulation, ticks: u8| {
            forged(&bundle, sim, &today, &format!("\"hitstun_ticks\":{ticks}"))
        };
        let mut swings = 0;
        while sim.fighter(0).unwrap().action == CombatActionState::Active {
            let loaded = with(&sim, old).unwrap();
            assert_eq!(loaded.fighter(0), sim.fighter(0));
            assert_eq!(loaded.digest().unwrap(), sim.digest().unwrap());
            round_trip(&bundle, &loaded);
            // No other hitstun is let through.
            for wrong in [0, old - 1, old + 1, now + 1] {
                assert_eq!(with(&sim, wrong).err(), invalid, "{wrong}");
            }
            sim.step(&[IDLE]).unwrap();
            swings += 1;
        }
        assert!(swings > 5, "{swings}");
    }
}

/// The same for a world of regions, which also caches its save's digest.
#[test]
fn a_world_saved_mid_swing_under_the_old_hitstun_leaves_no_stale_digest() {
    let source = |id| Ok::<_, &'static str>(clearing_region(id));
    let mut atlas = Atlas::new(48, 1, source).unwrap();
    atlas.step(&[IDLE]).unwrap();
    atlas.enable_living();
    let stride = MM_PER_TICK as i16;
    for (axis, step) in [(2, [0, 0, stride]), (0, [stride, 0, 0])] {
        while atlas.whereabouts(0).unwrap().1.0[axis] < CLEARING[axis / 2] {
            atlas.step(&[RegionIntent::Move(step)]).unwrap();
        }
    }
    atlas.step(&[skill(PRIMITIVE_HEAVY_STRIKE)]).unwrap();
    let action = |atlas: &Atlas| atlas.region([0, 0]).unwrap().fighter(0).unwrap().action;
    while action(&atlas) == CombatActionState::Startup {
        atlas.step(&[IDLE]).unwrap();
    }
    assert_eq!(action(&atlas), CombatActionState::Active);
    let saved = atlas.save().unwrap();
    let today = format!("\"hitstun_ticks\":{HEAVY_FLINCH_TICKS}");
    assert_eq!(payload(&saved).matches(&today).count(), 1);
    let old = resealed(payload(&saved).replace(&today, "\"hitstun_ticks\":18"));
    let mut old = Atlas::restore(source, &old).unwrap();
    assert_eq!(old.digest().unwrap(), atlas.digest().unwrap());
    for _ in 0..60 {
        let again = Atlas::restore(source, &old.save().unwrap()).unwrap();
        assert_eq!(again.digest().unwrap(), old.digest().unwrap());
        old.step(&[IDLE]).unwrap();
        atlas.step(&[IDLE]).unwrap();
        assert_eq!(old.digest().unwrap(), atlas.digest().unwrap());
    }
}

/// An idle fighter takes blow after blow and is always free again well before
/// the next one, from a flinch or a stagger.
#[test]
fn repeated_spirit_strikes_never_stunlock_an_idle_fighter() {
    let bundle = clearing_bundle(49);
    let mut sim = duelist(&bundle);
    sim.step(&[skill(PRIMITIVE_LIGHT_STRIKE)]).unwrap();
    let (mut blows, mut staggers, mut locked, mut free) = (0, 0, 0_u8, 0_u32);
    let mut hp = sim.fighter(0).unwrap().hp;
    for _ in 0..3_600 {
        sim.step(&[IDLE]).unwrap();
        let fighter = sim.fighter(0).unwrap();
        if fighter.hp < hp {
            // The first blow follows the strike that woke the spirit.
            assert!(blows == 0 || free >= 60, "blow {blows}: {free} free ticks");
            hp = fighter.hp;
            blows += 1;
            free = 0;
            staggers += u32::from(matches!(
                fighter.action,
                CombatActionState::Staggered { .. }
            ));
        }
        if sim.check(0, RegionIntent::Move([1, 0, 0])).is_ok() {
            free += 1;
            locked = 0;
        } else {
            locked += 1;
            assert!(locked <= LONGEST_HITSTOP_TICKS + LONGEST_FLINCH_TICKS);
        }
    }
    assert!(blows >= 15, "{blows}");
    assert!(staggers >= 2 && staggers < blows, "{staggers} of {blows}");
}

/// Reaction lengths are simulation rules, not registry rules, so this digest
/// must not move with them.
#[test]
fn the_builtin_rules_digest_did_not_move_with_the_reaction_counts() {
    assert_eq!(
        elnath_core::rules_digest_hex(&elnath_core::builtin_rules_digest()),
        "7e2e222bddd6641860fcb1d0a06aa71416dde8853ddffdf1837fc8f50d633534"
    );
}
