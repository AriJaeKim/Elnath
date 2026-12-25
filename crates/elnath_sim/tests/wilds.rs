//! Acceptance suite for Live-Wiring Slice 2B: Ecology & Wildlife.
use elnath_sim::ecology::{HarvestPressure, RegionEcology};
use elnath_sim::pve::{ALERT_TO_WARNING_TICKS, FLEE_COOLDOWN_TICKS, MAX_PACK_SIZE, WildlifeState};
use elnath_sim::*;
use elnath_worldgen::generate;

/// 64 m x 64 m flat wilderness test region with a small corner settlement,
/// one building wall, and a central pond, giving fast active 30-day stepping
/// and clear wildlife flee/charge/sanctuary geometry.
fn wilds_arena(seed: u64, with_pond: bool) -> WorldBundle {
    let id = RegionId { seed, x: 0, z: 0 };
    let side: u16 = 17; // 16 * 4_000 = 64_000 mm (64 m)
    let spacing_mm: u32 = 4_000;
    let count = usize::from(side) * usize::from(side);
    let mut heights_mm = vec![8_000i32; count];
    let mut water_mm = vec![None; count];

    if with_pond {
        // Place a 3x3 flooded basin around sample (8, 8) -> [32_000, 32_000].
        for z in 7..=9usize {
            for x in 7..=9usize {
                let idx = z * usize::from(side) + x;
                heights_mm[idx] = 6_000;
                water_mm[idx] = Some(7_000);
            }
        }
    }

    let lot = LotId {
        region: id,
        slot: 0,
    };
    let building = Building {
        id: lot,
        base: PositionMm([8_000, 8_000, 8_000]),
        kind: BuildingKind::Cottage,
        size_mm: [4_000, 3_000, 4_000],
        layers: Vec::new(),
        resident: elnath_core::Resident {
            npc: Npc {
                id: NpcId::Resident(lot),
                personality: Personality::Patient,
                background: Background::HillFarmer,
                motivation: Motivation::FeedNeighbours,
                memories: vec![Memory::Settled(lot)],
            },
            name: "Kana".to_string(),
            secondary_trait: Personality::Cautious,
            history: "Keeps watch near the wilds.".to_string(),
            daily_drive: "Tends the lane.".to_string(),
            home: lot,
            workplace: lot,
        },
    };

    WorldBundle::new(Region {
        schema: 2,
        generator: 2,
        id,
        side,
        spacing_mm,
        water_mm,
        heights_mm,
        biome_weights: vec![[255, 0, 0, 0]; count],
        scatter: Vec::new(),
        settlement: Settlement {
            centre: PositionMm([8_000, 8_000, 12_000]),
            plaza: None,
            roads: Vec::new(),
            buildings: vec![building],
        },
    })
    .unwrap()
}

/// 64 m x 64 m 0-resident wilderness region for rapid 30-day active stepping.
fn open_wilderness(seed: u64) -> WorldBundle {
    let id = RegionId { seed, x: 1, z: 0 };
    let side: u16 = 17;
    let spacing_mm: u32 = 4_000;
    let count = usize::from(side) * usize::from(side);
    WorldBundle::new(Region {
        schema: 2,
        generator: 2,
        id,
        side,
        spacing_mm,
        water_mm: vec![None; count],
        heights_mm: vec![8_000; count],
        biome_weights: vec![[255, 0, 0, 0]; count],
        scatter: Vec::new(),
        settlement: Settlement {
            centre: PositionMm([8_000, 8_000, 8_000]),
            plaza: None,
            roads: Vec::new(),
            buildings: Vec::new(),
        },
    })
    .unwrap()
}

/// Take one valid horizontal `RegionIntent::Move` step for actor 0 toward `goal_xz`,
/// returning `true` if already within `stop_within_mm` (and outside sanctuary when
/// `leave_sanctuary` is true).
fn step_actor_toward(
    sim: &mut Simulation,
    goal_xz: [i32; 2],
    stop_within_mm: i64,
    leave_sanctuary: bool,
) -> bool {
    let pos = sim.actor(0).unwrap().0;
    let dx = i64::from(goal_xz[0]) - i64::from(pos[0]);
    let dz = i64::from(goal_xz[1]) - i64::from(pos[2]);
    let dist = (dx * dx + dz * dz).isqrt();
    let in_sanc = sim.in_sanctuary([pos[0], pos[2]]);
    if dist <= stop_within_mm && (!leave_sanctuary || !in_sanc) {
        sim.step(&[]).unwrap();
        return true;
    }
    if dist == 0 {
        sim.step(&[]).unwrap();
        return true;
    }
    let step = (MM_PER_TICK as i64 - 1).min(dist);
    let mx = ((dx * step) / dist) as i16;
    let mz = ((dz * step) / dist) as i16;
    sim.step(&[RegionIntent::Move([mx, 0, mz])]).unwrap();
    false
}

fn assert_all_wildlife_safe(sim: &Simulation) {
    for c in sim.wilds_creatures() {
        let pos = [c.position.0[0], c.position.0[2]];
        assert!(
            !sim.is_submerged(pos),
            "creature {} entered water at {pos:?}",
            c.id
        );
        assert!(
            sim.is_clear_of_walls(pos),
            "creature {} embedded in wall at {pos:?}",
            c.id
        );
        assert!(
            !sim.in_sanctuary(pos),
            "creature {} entered sanctuary at {pos:?}",
            c.id
        );
    }
}

fn dist_mm_xz(a: [i32; 2], b: [i32; 2]) -> i64 {
    let dx = i64::from(a[0]) - i64::from(b[0]);
    let dz = i64::from(a[1]) - i64::from(b[1]);
    (dx * dx + dz * dz).isqrt()
}

#[test]
fn rev_0_worlds_never_spawn_wildlife_or_ecology() {
    let bundle = generate(RegionId {
        seed: 42,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    assert_eq!(sim.living_rev(), 0);
    assert!(sim.wilds_creatures().is_empty());
    assert!(sim.wilds_pack().is_empty());
    assert!(sim.wilds_ecology().is_none());
    assert!(sim.wilds_effective_ecology().is_none());
    assert!(sim.living().wilds.is_empty());

    // Complete a Gather at living_rev == 0: inventory grows, zero flora pressure recorded.
    let gather_ticks = sim.task_ticks(0, Task::Gather).unwrap();
    for _ in 0..gather_ticks {
        sim.step(&[RegionIntent::Gather]).unwrap();
    }
    assert_eq!(sim.inventory(0).unwrap().items().len(), 1);
    assert!(sim.living().wilds.pressure_today.is_zero());

    // Cross midnight both via fast_forward and active stepping: ecology stays None and 0 B.
    sim.fast_forward_dormant(DAY_TICKS - 1);
    sim.step(&[]).unwrap();
    assert_eq!(sim.clock().day, 1);
    assert!(sim.wilds_creatures().is_empty());
    assert!(sim.wilds_ecology().is_none());
    assert!(sim.living().wilds.is_empty());

    let saved = String::from_utf8(sim.save().unwrap()).unwrap();
    assert!(!saved.contains("\"living\""));
    assert!(!saved.contains("\"wilds\""));
}

#[test]
fn active_and_fast_forward_ecology_match_after_30_days() {
    let bundle = open_wilderness(17);
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();

    // Before any harvest pressure, ecology stays None across a midnight boundary.
    let mut undisturbed_active = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
    let mut undisturbed_dormant = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
    undisturbed_active.fast_forward_dormant(DAY_TICKS - 1);
    undisturbed_active.step(&[]).unwrap();
    undisturbed_dormant.fast_forward_dormant(DAY_TICKS);
    assert_eq!(undisturbed_active.wilds_ecology(), None);
    assert_eq!(undisturbed_dormant.wilds_ecology(), None);

    // Complete two Gather actions at living_rev >= 1.
    // Must add flora pressure WITHOUT reducing gather yield.
    let gather_ticks = sim.task_ticks(0, Task::Gather).unwrap();
    for _ in 0..2 {
        for _ in 0..gather_ticks {
            sim.step(&[RegionIntent::Gather]).unwrap();
        }
    }
    assert_eq!(
        sim.inventory(0).unwrap().items().len(),
        2,
        "gather yield must never be reduced by ecology pressure"
    );
    assert!(sim.living().wilds.pressure_today.flora_bp > 0);
    assert_eq!(
        sim.wilds_ecology(),
        None,
        "ecology stays None until the first midnight with non-zero pressure"
    );

    let checkpoint = sim.save().unwrap();
    let mut active = Simulation::restore(&bundle, &checkpoint).unwrap();
    let mut dormant = Simulation::restore(&bundle, &checkpoint).unwrap();

    // Advance 30 full days actively (432,000 fixed ticks across 30 midnights)
    // vs a single dormant fast_forward call.
    let target_tick = 30 * DAY_TICKS;
    while active.tick() < target_tick {
        active.step(&[]).unwrap();
    }
    dormant.fast_forward_dormant(target_tick);

    let active_eco = active
        .wilds_ecology()
        .expect("ecology must initialize after first pressured midnight");
    let dormant_eco = dormant
        .wilds_ecology()
        .expect("dormant fast_forward must initialize ecology identically");

    assert_eq!(
        active_eco, dormant_eco,
        "active 30-day stepping and single dormant fast_forward must match bit-for-bit"
    );
    assert_eq!(active_eco.last_updated_day, 30);
    assert_eq!(
        active.living().wilds.pressure_today,
        HarvestPressure::default()
    );
    assert_eq!(
        dormant.living().wilds.pressure_today,
        HarvestPressure::default()
    );
    assert_eq!(
        active.living().wilds,
        dormant.living().wilds,
        "full Wilds state must match bit-for-bit"
    );

    // Also verify a second 30-day undisturbed stretch starting from an already-initialized
    // ecology (zero pressure_today): 30 active days vs 1 fast_forward(30 days).
    let day30_checkpoint = active.save().unwrap();
    let mut active2 = Simulation::restore(&bundle, &day30_checkpoint).unwrap();
    let mut dormant2 = Simulation::restore(&bundle, &day30_checkpoint).unwrap();
    let day60_tick = 60 * DAY_TICKS;
    while active2.tick() < day60_tick {
        active2.step(&[]).unwrap();
    }
    dormant2.fast_forward_dormant(day60_tick);
    assert_eq!(active2.wilds_ecology(), dormant2.wilds_ecology());
    assert_eq!(active2.wilds_ecology().unwrap().last_updated_day, 60);

    // Verify expected equilibrium reference matches biome math.
    let expected_ref = {
        let mut e = RegionEcology::at_carrying_capacity(sim.wilds_biome(), 0);
        e.advance_days(1, sim.wilds_biome(), sim.living().wilds.pressure_today);
        e.advance_days(29, sim.wilds_biome(), HarvestPressure::default());
        e
    };
    assert_eq!(active_eco, expected_ref);
}

#[test]
fn calm_pack_persists_zero_bytes() {
    let bundle = generate(RegionId {
        seed: 42,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();

    let creatures = sim.wilds_creatures();
    assert!(!creatures.is_empty());
    assert!(creatures.len() <= MAX_PACK_SIZE);
    for c in &creatures {
        assert_eq!(c.member.delta.state, WildlifeState::Calm);
        assert!(!sim.in_sanctuary(c.home_xz));
        assert!(!sim.is_submerged(c.home_xz));
    }

    // Actor stands idle inside sanctuary for 2 seconds; pack stays Calm and unmoved.
    for _ in 0..(2 * TICKS_PER_SECOND) {
        sim.step(&[]).unwrap();
    }
    assert!(sim.living().wilds.is_empty());
    assert!(sim.living().wilds.moved.is_empty());
    assert!(sim.living().wilds.states.is_empty());
    assert_eq!(serde_json::to_string(&sim.living().wilds).unwrap(), "{}");

    // In the sealed save, `wilds` is omitted completely (`0 B` overhead for calm pack).
    let saved = String::from_utf8(sim.save().unwrap()).unwrap();
    assert!(
        !saved.contains("\"wilds\""),
        "calm pack must omit wilds field (0 B): {saved}"
    );
}

#[test]
fn flee_reaches_refuge_without_entering_water_or_walls() {
    let bundle = wilds_arena(7, true);
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();

    // Pick a skittish wildlife member whose refuge is distinct from its home.
    let target = sim
        .wilds_creatures()
        .into_iter()
        .find(|c| {
            c.member.resource_value_bp < c.member.profile.defensive_resource_bp
                && dist_mm_xz(c.home_xz, c.refuge_xz) >= 3_000
        })
        .expect("arena must spawn at least one skittish creature with distinct refuge");
    let target_id = target.id;
    let initial_refuge_dist = dist_mm_xz(target.home_xz, target.refuge_xz);

    // Approach the skittish creature tick-by-tick while asserting water/wall/sanctuary
    // invariants on every tick from the start of the encounter.
    let mut saw_flee = false;
    let mut reached_refuge = false;
    let mut best_refuge_dist = initial_refuge_dist;

    for _ in 0..(1_500 + ALERT_TO_WARNING_TICKS as usize + FLEE_COOLDOWN_TICKS as usize * 3) {
        let live_pos = sim
            .wilds_creatures()
            .into_iter()
            .find(|c| c.id == target_id)
            .map(|c| [c.position.0[0], c.position.0[2]])
            .unwrap();
        step_actor_toward(&mut sim, live_pos, 2_000, true);
        assert_all_wildlife_safe(&sim);

        if let Some(c) = sim
            .wilds_creatures()
            .into_iter()
            .find(|c| c.id == target_id)
        {
            let pos = [c.position.0[0], c.position.0[2]];
            if c.member.delta.state == WildlifeState::Flee {
                saw_flee = true;
            }
            let d = dist_mm_xz(pos, c.refuge_xz);
            best_refuge_dist = best_refuge_dist.min(d);
            if saw_flee && d <= 500 {
                reached_refuge = true;
                break;
            }
        }
    }

    let final_c = sim
        .wilds_creatures()
        .into_iter()
        .find(|c| c.id == target_id)
        .unwrap();
    let actor_pos = sim.actor(0).unwrap().0;
    assert!(
        saw_flee,
        "skittish creature must enter WildlifeState::Flee (actor={actor_pos:?}, in_sanc={}, creature={:?}, state={:?}, res={}, def={})",
        sim.in_sanctuary([actor_pos[0], actor_pos[2]]),
        final_c.position,
        final_c.member.delta,
        final_c.member.resource_value_bp,
        final_c.member.profile.defensive_resource_bp,
    );
    assert!(
        reached_refuge,
        "fleeing creature must reach refuge without entering water or walls (initial={initial_refuge_dist} mm, best={best_refuge_dist} mm)"
    );
    assert!(
        sim.living().wilds.moved.contains_key(&target_id),
        "moved creature position must be persisted"
    );

    // Also verify a territorial member charges without dealing damage (2A owns damage).
    let territorial = sim
        .wilds_creatures()
        .into_iter()
        .find(|c| c.member.resource_value_bp >= c.member.profile.defensive_resource_bp)
        .expect("arena must spawn a territorial creature");
    let terr_id = territorial.id;
    let mut saw_charge = false;
    let mut saw_recover = false;
    for _ in 0..1_800 {
        let live_pos = sim
            .wilds_creatures()
            .into_iter()
            .find(|c| c.id == terr_id)
            .map(|c| [c.position.0[0], c.position.0[2]])
            .unwrap();
        step_actor_toward(&mut sim, live_pos, 2_500, true);
        assert_all_wildlife_safe(&sim);

        if let Some(c) = sim.wilds_creatures().into_iter().find(|c| c.id == terr_id) {
            if c.member.delta.state == WildlifeState::Charge {
                saw_charge = true;
            }
            if saw_charge && c.member.delta.state == WildlifeState::Recover {
                saw_recover = true;
                break;
            }
        }
    }
    assert!(
        saw_charge,
        "territorial creature must charge after telegraph"
    );
    assert!(saw_recover, "charge must transition to Recover");
    assert_eq!(
        sim.owner_mastery(0).unwrap().fighter.hp,
        MAX_FIGHTER_HP,
        "Slice 2B charge must apply zero combat damage"
    );
}

#[test]
fn wildlife_never_enters_sanctuary() {
    // 1. Seed sweep across generated regions: every home and refuge stays outside sanctuary.
    for seed in 0..8u64 {
        let bundle = generate(RegionId { seed, x: 0, z: 0 }).unwrap();
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        sim.enable_living();
        let creatures = sim.wilds_creatures();
        assert!(
            !creatures.is_empty(),
            "generated region seed {seed} should spawn wildlife outside sanctuary"
        );
        for c in creatures {
            assert!(
                !sim.in_sanctuary(c.home_xz),
                "seed {seed} creature {} home {:?} inside sanctuary",
                c.id,
                c.home_xz
            );
            assert!(
                !sim.in_sanctuary(c.refuge_xz),
                "seed {seed} creature {} refuge {:?} inside sanctuary",
                c.id,
                c.refuge_xz
            );
            assert!(!sim.is_submerged(c.home_xz));
            assert!(!sim.is_submerged(c.refuge_xz));
        }
    }

    // 2. Provoke a territorial charge, then retreat into sanctuary:
    //    charge must abort to Recover and no creature may ever step into sanctuary.
    let bundle = wilds_arena(11, false);
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();

    let territorial = sim
        .wilds_creatures()
        .into_iter()
        .find(|c| c.member.resource_value_bp >= c.member.profile.defensive_resource_bp)
        .expect("arena must spawn a territorial creature");
    let terr_id = territorial.id;

    let mut started_charge = false;
    for _ in 0..1_800 {
        let live_pos = sim
            .wilds_creatures()
            .into_iter()
            .find(|c| c.id == terr_id)
            .map(|c| [c.position.0[0], c.position.0[2]])
            .unwrap();
        step_actor_toward(&mut sim, live_pos, 2_500, true);
        assert_all_wildlife_safe(&sim);
        if sim
            .wilds_creatures()
            .into_iter()
            .any(|c| c.id == terr_id && c.member.delta.state == WildlifeState::Charge)
        {
            started_charge = true;
            break;
        }
    }
    let final_t = sim
        .wilds_creatures()
        .into_iter()
        .find(|c| c.id == terr_id)
        .unwrap();
    let actor_pos = sim.actor(0).unwrap().0;
    assert!(
        started_charge,
        "territorial creature must start Charge (actor={actor_pos:?}, in_sanc={}, creature={:?}, state={:?}, res={}, def={})",
        sim.in_sanctuary([actor_pos[0], actor_pos[2]]),
        final_t.position,
        final_t.member.delta,
        final_t.member.resource_value_bp,
        final_t.member.profile.defensive_resource_bp,
    );

    // Retreat back to the settlement sanctuary at [8_000, 12_000] and keep stepping.
    let sanctuary_goal = [8_000, 12_000];
    assert!(sim.in_sanctuary(sanctuary_goal));
    for _ in 0..1_500 {
        if step_actor_toward(&mut sim, sanctuary_goal, 500, false) {
            break;
        }
        assert_all_wildlife_safe(&sim);
    }
    assert!(sim.in_sanctuary([sim.actor(0).unwrap().0[0], sim.actor(0).unwrap().0[2]]));

    for _ in 0..120 {
        sim.step(&[]).unwrap();
        assert_all_wildlife_safe(&sim);
    }
}

#[test]
fn spawns_are_identical_after_restore() {
    let bundle = generate(RegionId {
        seed: 42,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();

    let initial = sim.wilds_creatures();
    assert!(!initial.is_empty());

    // Calm save & restore reproduces bit-identical spawns.
    let saved_calm = sim.save().unwrap();
    let restored_calm = Simulation::restore(&bundle, &saved_calm).unwrap();
    assert_eq!(restored_calm.wilds_creatures(), initial);
    assert_eq!(restored_calm.wilds_pack(), sim.wilds_pack());

    // Disturb wildlife so moved positions and non-calm states persist, then save & restore.
    let target_id = initial[0].id;
    for _ in 0..(2_000 + ALERT_TO_WARNING_TICKS as usize + 40) {
        let live_pos = sim
            .wilds_creatures()
            .into_iter()
            .find(|c| c.id == target_id)
            .map(|c| [c.position.0[0], c.position.0[2]])
            .unwrap();
        step_actor_toward(&mut sim, live_pos, 2_500, true);
        if !sim.living().wilds.moved.is_empty() && !sim.living().wilds.states.is_empty() {
            break;
        }
    }
    assert!(
        !sim.living().wilds.moved.is_empty() || !sim.living().wilds.states.is_empty(),
        "approaching wildlife should produce persisted moved/state delta"
    );

    let disturbed_before = sim.wilds_creatures();
    let saved_disturbed = sim.save().unwrap();
    let mut restored_disturbed = Simulation::restore(&bundle, &saved_disturbed).unwrap();
    assert_eq!(restored_disturbed.wilds_creatures(), disturbed_before);
    assert_eq!(restored_disturbed.save().unwrap(), saved_disturbed);

    // Stepping both forward from the restored checkpoint stays bit-for-bit identical.
    for _ in 0..60 {
        sim.step(&[]).unwrap();
        restored_disturbed.step(&[]).unwrap();
    }
    assert_eq!(sim.wilds_creatures(), restored_disturbed.wilds_creatures());
    assert_eq!(sim.digest().unwrap(), restored_disturbed.digest().unwrap());
}
