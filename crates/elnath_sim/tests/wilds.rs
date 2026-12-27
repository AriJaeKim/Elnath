//! Acceptance suite for Live-Wiring Slice 2B: Ecology & Wildlife.
use elnath_sim::ecology::{AbundanceTier, BiomeKind, HarvestPressure, RegionEcology};
use elnath_sim::pve::{
    ALERT_TO_WARNING_TICKS, FLEE_COOLDOWN_TICKS, MAX_PACK_SIZE, MAX_PERCEIVED_ACTORS,
    PerceivedThreat, PerceptionWindow, WildlifeMember, WildlifeProfile, WildlifeState,
};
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

fn creature(sim: &Simulation, id: u32) -> elnath_sim::pve::WildlifeInstance {
    let mut all = sim.wilds_creatures().into_iter();
    all.find(|c| c.id == id).unwrap()
}

fn xz(at: PositionMm) -> [i32; 2] {
    [at.0[0], at.0[2]]
}

/// One tick in which only `slot` walks toward `goal`; every other actor idles.
fn step_slot_toward(sim: &mut Simulation, slot: usize, goal: [i32; 2]) {
    let at = xz(sim.actor(slot).unwrap());
    let dist = dist_mm_xz(at, goal);
    let step = (MM_PER_TICK as i64 - 1).min(dist);
    let [dx, dz] = [0, 1].map(|k| (i64::from(goal[k] - at[k]) * step / dist.max(1)) as i16);
    let mut intents = vec![RegionIntent::Move([0; 3]); slot];
    intents.push(RegionIntent::Move([dx, 0, dz]));
    sim.step(&intents).unwrap();
}

/// Walks `slot` toward creature `id` until it is in `state`.
fn provoke(sim: &mut Simulation, slot: usize, id: u32, state: WildlifeState) {
    for _ in 0..2_400 {
        let goal = xz(creature(sim, id).position);
        step_slot_toward(sim, slot, goal);
        assert_all_wildlife_safe(sim);
        if creature(sim, id).member.delta.state == state {
            return;
        }
    }
    panic!(
        "actor {slot} at {:?} never drove creature {id} to {state:?}: {:?}",
        sim.actor(slot).unwrap(),
        creature(sim, id)
    );
}

fn first_creature(sim: &Simulation, territorial: bool) -> u32 {
    sim.wilds_creatures()
        .iter()
        .find(|c| {
            let defends = c.member.resource_value_bp >= c.member.profile.defensive_resource_bp;
            defends == territorial && dist_mm_xz(c.home_xz, c.refuge_xz) >= 3_000
        })
        .expect("arena must spawn both temperaments")
        .id
}

#[test]
fn disturbed_wildlife_walks_home_and_persists_nothing() {
    for (territorial, state) in [(false, WildlifeState::Flee), (true, WildlifeState::Charge)] {
        let bundle = wilds_arena(7, true);
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        sim.enable_living();
        let id = first_creature(&sim, territorial);
        provoke(&mut sim, 0, id, state);
        for _ in 0..10 {
            sim.step(&[]).unwrap();
        }
        assert!(!sim.living().wilds.moved.is_empty());

        // The actor retreats to the settlement and the pack settles.
        let mut calm_away = false;
        let mut settled = false;
        for _ in 0..6_000 {
            step_slot_toward(&mut sim, 0, [8_000, 12_000]);
            assert_all_wildlife_safe(&sim);
            let c = creature(&sim, id);
            calm_away |= c.member.delta.state == WildlifeState::Calm && xz(c.position) != c.home_xz;
            if sim.living().wilds.is_empty() {
                settled = true;
                break;
            }
        }
        // Recovery alone can cover the short way back from a charge.
        assert!(
            calm_away || territorial,
            "the calm walk home must be exercised"
        );
        assert!(settled, "{state:?}: {:?}", sim.living().wilds);
        for c in sim.wilds_creatures() {
            assert_eq!(xz(c.position), c.home_xz);
        }
        assert_eq!(serde_json::to_string(&sim.living().wilds).unwrap(), "{}");
        let saved = String::from_utf8(sim.save().unwrap()).unwrap();
        assert!(!saved.contains("\"wilds\""));
    }
}

#[test]
fn wildlife_notices_an_actor_in_a_slot_past_the_window() {
    let bundle = wilds_arena(7, false);
    let mut sim = Simulation::new(&bundle, 12).unwrap();
    sim.enable_living();
    // Eight lower slots stand outside sanctuary, far from the animal, so only
    // ranking by distance lets the ninth and later ones be perceived.
    let id = first_creature(&sim, false);
    let home = creature(&sim, id).home_xz;
    let outside = (0..64)
        .flat_map(|x| (0..64).map(move |z| [x * 1_000, z * 1_000]))
        .filter(|at| at.iter().all(|v| (2_000..=62_000).contains(v)))
        .filter(|&at| !sim.in_sanctuary(at) && sim.is_clear_of_walls(at))
        .max_by_key(|&at| {
            let all = sim.wilds_creatures();
            all.iter().map(|c| dist_mm_xz(at, c.home_xz)).min()
        })
        .unwrap();
    for _ in 0..2_400 {
        let intents: Vec<_> = (0..8)
            .map(|slot| {
                let at = xz(sim.actor(slot).unwrap());
                let dist = dist_mm_xz(at, outside);
                let step = (MM_PER_TICK as i64 - 1).min(dist);
                let [dx, dz] =
                    [0, 1].map(|k| (i64::from(outside[k] - at[k]) * step / dist.max(1)) as i16);
                RegionIntent::Move([dx, 0, dz])
            })
            .collect();
        sim.step(&intents).unwrap();
    }
    for slot in 0..8 {
        let at = xz(sim.actor(slot).unwrap());
        assert!(
            !sim.in_sanctuary(at),
            "decoy {slot} is still safe at {at:?}"
        );
        assert!(dist_mm_xz(at, home) > 2_000);
    }
    provoke(&mut sim, 11, id, WildlifeState::Flee);
    assert_eq!(creature(&sim, id).member.delta.target_actor, Some(11));
}

/// Ground the masking test needs: `safe` inside sanctuary is nearer to the home
/// of creature `id` than `exposed`, which is outside it and in charge range.
struct MaskingGround {
    sim: Simulation,
    id: u32,
    safe: [i32; 2],
    exposed: [i32; 2],
}

fn masking_ground() -> MaskingGround {
    let spots: Vec<[i32; 2]> = (4..=124)
        .flat_map(|x| (4..=124).map(move |z| [x * 500, z * 500]))
        .collect();
    for seed in 0..64 {
        let mut sim = Simulation::new(&wilds_arena(seed, false), 2).unwrap();
        sim.enable_living();
        let spawn = xz(sim.actor(1).unwrap());
        for c in sim.wilds_creatures() {
            if c.member.resource_value_bp < c.member.profile.defensive_resource_bp {
                continue;
            }
            let reach = |at: &[i32; 2]| dist_mm_xz(*at, c.home_xz);
            let open = |at: &&[i32; 2]| sim.is_clear_of_walls(**at);
            let safe = spots
                .iter()
                .filter(open)
                .filter(|at| sim.in_sanctuary(**at))
                .min_by_key(|at| reach(at));
            let exposed = spots
                .iter()
                .filter(open)
                .filter(|at| !sim.in_sanctuary(**at) && (4_000..=4_700).contains(&reach(at)))
                .min_by_key(|at| dist_mm_xz(**at, spawn));
            if let (Some(&safe), Some(&exposed)) = (safe, exposed)
                && reach(&safe) + 500 <= reach(&exposed)
            {
                let id = c.id;
                return MaskingGround {
                    sim,
                    id,
                    safe,
                    exposed,
                };
            }
        }
    }
    panic!("no arena puts a territorial home beside sanctuary");
}

#[test]
fn an_actor_in_sanctuary_never_masks_a_real_threat() {
    let MaskingGround {
        mut sim,
        id,
        safe,
        exposed,
    } = masking_ground();
    // Actor 0 stands in sanctuary right beside the animal, which ignores them.
    for _ in 0..1_200 {
        step_slot_toward(&mut sim, 0, safe);
    }
    assert!(dist_mm_xz(xz(sim.actor(0).unwrap()), safe) <= 100);
    assert_eq!(creature(&sim, id).member.delta.state, WildlifeState::Calm);

    // Actor 1 is farther away, but outside, so they are the one it charges.
    for _ in 0..1_200 {
        step_slot_toward(&mut sim, 1, exposed);
        if creature(&sim, id).member.delta.state == WildlifeState::Charge {
            break;
        }
    }
    let animal = creature(&sim, id);
    let [bystander, threat] = [0, 1].map(|slot| xz(sim.actor(slot).unwrap()));
    assert_eq!(animal.member.delta.state, WildlifeState::Charge);
    assert_eq!(animal.member.delta.target_actor, Some(1));
    assert!(sim.in_sanctuary(bystander) && !sim.in_sanctuary(threat));
    let at = xz(animal.position);
    assert!(
        dist_mm_xz(bystander, at) < dist_mm_xz(threat, at),
        "the bystander must be the nearer actor"
    );
}

#[test]
fn a_charge_aborts_when_perceive_shows_its_target_in_sanctuary() {
    let seen = |actor_id: u32, x: i64, in_sanctuary: bool| PerceivedThreat {
        actor_id,
        pos_mm: [x, 0],
        threat_level: 5_000,
        in_sanctuary,
    };
    // Actor 90 is offered last and is the farthest, behind a full window.
    let window = |member: &WildlifeMember, target_safe: bool| {
        let mut window = PerceptionWindow::new();
        for i in 0..MAX_PERCEIVED_ACTORS as u32 {
            member.perceive(&mut window, seen(i, 5_000 + i64::from(i), false));
        }
        member.perceive(&mut window, seen(90, 9_000, target_safe));
        window
    };

    let mut calm = WildlifeMember::new(1, [0, 0], [2_000, 0], 7_500, WildlifeProfile::default());
    let mut alone = PerceptionWindow::new();
    calm.perceive(&mut alone, seen(90, 1_000, true));
    assert!(
        alone.is_empty(),
        "a safe actor is no threat to a calm animal"
    );

    for _ in 0..200 {
        let mut near = PerceptionWindow::new();
        calm.perceive(&mut near, seen(90, 2_000, false));
        calm.step(&near);
        if calm.delta.state == WildlifeState::Charge {
            break;
        }
    }
    let charging = calm;
    assert_eq!(charging.delta.state, WildlifeState::Charge);
    assert_eq!(charging.delta.target_actor, Some(90));

    let mut pressing = charging;
    pressing.step(&window(&charging, false));
    assert_eq!(pressing.delta.state, WildlifeState::Charge);

    let mut aborting = charging;
    aborting.step(&window(&charging, true));
    assert_eq!(aborting.delta.state, WildlifeState::Recover);
}

/// Reopen `sim` with one piece of its saved state replaced, through a sealed save.
fn edited(bundle: &WorldBundle, sim: &Simulation, from: &str, to: &str) -> Simulation {
    let save = String::from_utf8(sim.save().unwrap()).unwrap();
    // A save is `["<hash>",<state>]`.
    let state = &save[2 + sim.digest().unwrap().len() + 2..save.len() - 1];
    assert_eq!(state.matches(from).count(), 1, "{from}");
    let state = serde_json::value::RawValue::from_string(state.replace(from, to)).unwrap();
    Simulation::restore(bundle, &seal(&state, 0).unwrap().1).unwrap()
}

fn pressure_json(pressure: HarvestPressure) -> String {
    let pressure = serde_json::to_string(&pressure).unwrap();
    format!("\"pressure_today\":{pressure}")
}

const ONE_GATHER: HarvestPressure = HarvestPressure {
    flora_bp: 250,
    prey_bp: 0,
    predator_bp: 0,
};

fn reopen(bundle: &WorldBundle, sim: &Simulation) -> Simulation {
    Simulation::restore(bundle, &sim.save().unwrap()).unwrap()
}

/// Complete one gather for actor 0.
fn gather_once(sim: &mut Simulation) {
    let held = sim.inventory(0).unwrap().items().len();
    for _ in 0..sim.task_ticks(0, Task::Gather).unwrap() {
        sim.step(&[RegionIntent::Gather]).unwrap();
    }
    assert_eq!(sim.inventory(0).unwrap().items().len(), held + 1);
}

/// Step a copy of `sim` across the coming midnight.
fn midnight(bundle: &WorldBundle, sim: &Simulation) -> Simulation {
    let mut night = reopen(bundle, sim);
    let end = (sim.clock().day + 1) * DAY_TICKS;
    night.fast_forward_dormant(end - 1);
    night.step(&[]).unwrap();
    assert_eq!(night.tick(), end);
    night
}

#[test]
fn preview_matches_real_midnight_grid() {
    let biomes = [
        (BiomeKind::MeadowValley, [6_578, 3_405]),
        (BiomeKind::HighlandPine, [5_276, 2_719]),
        (BiomeKind::RiversideStone, [5_366, 2_778]),
        (BiomeKind::CoastalMist, [6_100, 3_158]),
    ];
    let (mut pairs, mut nights, mut saturated) = (0, 0, 0);
    let mut losses = Vec::new();
    for (biome, stops) in biomes {
        let seed = (0..)
            .find(|&seed| elnath_worldgen::classify_biome(seed, 1, 0) == biome)
            .unwrap();
        let bundle = open_wilderness(seed);
        let mut fresh = Simulation::new(&bundle, 1).unwrap();
        fresh.enable_living();
        assert_eq!(fresh.wilds_biome(), biome);
        // The second start is the morning after twenty gathers.
        let mut gathered = reopen(&bundle, &fresh);
        gather_once(&mut gathered);
        let twenty = HarvestPressure {
            flora_bp: 5_000,
            ..ONE_GATHER
        };
        let worked = midnight(
            &bundle,
            &edited(
                &bundle,
                &gathered,
                &pressure_json(ONE_GATHER),
                &pressure_json(twenty),
            ),
        );

        for (start, mut idle, stop_bp) in [(0, fresh, stops[0]), (1, worked, stops[1])] {
            let mut busy = reopen(&bundle, &idle);
            gather_once(&mut busy);
            // The last tick of the day: the next step is midnight.
            let last = (idle.clock().day + 1) * DAY_TICKS - 1;
            idle.fast_forward_dormant(last);
            busy.fast_forward_dormant(last);
            let at = |flora_bp| match flora_bp {
                // Zero pressure is left out of a save.
                0 => reopen(&bundle, &idle),
                _ => edited(
                    &bundle,
                    &busy,
                    &pressure_json(ONE_GATHER),
                    &pressure_json(HarvestPressure {
                        flora_bp,
                        ..ONE_GATHER
                    }),
                ),
            };
            assert_eq!(idle.wilds_tonight().unwrap()[0].flora_bp, stop_bp);

            for gathers in 0..=40u16 {
                let flora_bp = gathers * 250;
                let more_bp = (flora_bp + 250).min(10_000);
                let mut stop = at(flora_bp);
                let mut one_more = at(more_bp);
                let preview = stop.wilds_tonight().unwrap();
                let case = format!("{biome:?} start {start} after {gathers}");
                for (night, shown) in [&mut stop, &mut one_more].into_iter().zip(preview) {
                    let undisturbed = night.wilds_ecology().is_none()
                        && night.living().wilds.pressure_today.is_zero();
                    let mut dormant = reopen(&bundle, night);
                    night.step(&[]).unwrap();
                    dormant.fast_forward_dormant(last + 1);
                    assert_eq!(night.wilds_effective_ecology(), Some(shown), "{case}");
                    assert_eq!(night.wilds_ecology(), dormant.wilds_ecology(), "{case}");
                    // An undisturbed region still stores nothing.
                    assert_eq!(night.wilds_ecology().is_none(), undisturbed, "{case}");
                    assert!(night.living().wilds.pressure_today.is_zero());
                    nights += 1;
                }
                let [stop, one_more] = preview.map(|e| e.bioindicators(biome).flora);
                if stop >= AbundanceTier::Healthy && one_more < AbundanceTier::Healthy {
                    // The gather that takes flora from healthy to sparse.
                    losses.push((biome, start, gathers + 1));
                }
                saturated += usize::from(preview[0] == preview[1]);
                pairs += 1;
            }
        }
    }
    assert_eq!((pairs, nights, saturated), (328, 656, 8));
    assert_eq!(
        losses,
        [
            (BiomeKind::MeadowValley, 0, 13),
            (BiomeKind::HighlandPine, 0, 11),
            (BiomeKind::RiversideStone, 0, 12),
            (BiomeKind::CoastalMist, 0, 13),
        ]
    );
}

#[test]
fn preview_obeys_rollover_and_dormancy() {
    let bundle = open_wilderness(17);
    let mut sim = Simulation::new(&bundle, 3).unwrap();
    assert_eq!(
        sim.wilds_tonight(),
        None,
        "living revision 0 has no ecology"
    );
    sim.enable_living();
    let start = reopen(&bundle, &sim);

    // Forty real gathers reach the cap, so the forty-first changes nothing.
    let held = |sim: &Simulation| -> usize {
        (0..3)
            .map(|i| sim.inventory(i).unwrap().items().len())
            .sum()
    };
    for round in 1..=13 {
        while held(&sim) < 3 * round {
            sim.step(&[RegionIntent::Gather; 3]).unwrap();
        }
    }
    for (gathers, flora_bp) in [(39, 9_750), (40, 10_000), (41, 10_000)] {
        while held(&sim) < gathers {
            sim.step(&[RegionIntent::Gather]).unwrap();
        }
        assert_eq!(sim.living().wilds.pressure_today.flora_bp, flora_bp);
        let [stop, one_more] = sim.wilds_tonight().unwrap();
        assert_eq!(stop == one_more, gathers >= 40);
        assert_eq!(midnight(&bundle, &sim).wilds_ecology(), Some(stop));
    }

    // Rest after a stripped day lets the seedbank recover; one gather stops it.
    let morning = midnight(&bundle, &sim);
    let [rest, one_more] = morning.wilds_tonight().unwrap();
    assert!(morning.living().wilds.pressure_today.is_zero());
    assert!(rest.flora_bp > 0 && one_more.flora_bp == 0);
    assert_eq!(midnight(&bundle, &morning).wilds_ecology(), Some(rest));

    // Partial and interrupted work add no pressure.
    let mut worked = reopen(&bundle, &start);
    let before = worked.wilds_tonight();
    for _ in 0..30 {
        worked.step(&[RegionIntent::Gather]).unwrap();
    }
    assert_eq!(worked.task(0), Some((Task::Gather, 30)));
    assert_eq!(worked.wilds_tonight(), before);
    worked.step(&[]).unwrap();
    assert_eq!(worked.task(0), None);
    assert_eq!(worked.wilds_tonight(), before);

    // Work completed on the midnight tick counts for tonight. A tick later does not.
    let ticks = u64::from(start.task_ticks(0, Task::Gather).unwrap());
    for late in [0, 1] {
        let mut sim = reopen(&bundle, &start);
        sim.fast_forward_dormant(DAY_TICKS - ticks + late);
        let [stop, one_more] = sim.wilds_tonight().unwrap();
        assert_ne!(stop, one_more);
        while sim.tick() < DAY_TICKS {
            sim.step(&[RegionIntent::Gather]).unwrap();
        }
        assert_eq!(held(&sim), usize::from(late == 0));
        let expected = if late == 0 { one_more } else { stop };
        assert_eq!(sim.wilds_effective_ecology(), Some(expected));
        if late == 1 {
            sim.step(&[RegionIntent::Gather]).unwrap();
            assert_eq!(held(&sim), 1);
            assert_eq!(sim.living().wilds.pressure_today, ONE_GATHER);
        }
    }

    // A full bag refuses the gather. The stocks it would have led to are still defined.
    let mut full = reopen(&bundle, &start);
    while !full.inventory(0).unwrap().is_full() {
        gather_once(&mut full);
    }
    assert!(full.check(0, RegionIntent::Gather).is_err());
    let [stop, one_more] = full.wilds_tonight().unwrap();
    assert!(one_more.flora_bp < stop.flora_bp);
    assert_eq!(midnight(&bundle, &full).wilds_ecology(), Some(stop));

    // Any valid saved pressure previews exactly, not only whole gathers.
    let mut once = reopen(&bundle, &start);
    gather_once(&mut once);
    for flora_bp in [137, 9_999] {
        let odd = HarvestPressure {
            flora_bp,
            prey_bp: 731,
            predator_bp: 59,
        };
        let odd = edited(
            &bundle,
            &once,
            &pressure_json(ONE_GATHER),
            &pressure_json(odd),
        );
        let [stop, one_more] = odd.wilds_tonight().unwrap();
        assert_eq!(midnight(&bundle, &odd).wilds_ecology(), Some(stop));
        let mut worked = reopen(&bundle, &odd);
        gather_once(&mut worked);
        assert_eq!(midnight(&bundle, &worked).wilds_ecology(), Some(one_more));
    }

    // A 30-day wake is tonight's preview and 29 days of rest.
    let mut woken = reopen(&bundle, &once);
    let mut expected = once.wilds_tonight().unwrap()[0];
    expected.advance_days(29, once.wilds_biome(), HarvestPressure::default());
    woken.fast_forward_dormant(30 * DAY_TICKS);
    assert_eq!(woken.wilds_ecology(), Some(expected));

    // Looking changes nothing: saves, digests, yield and practice stay identical.
    let mut plain = reopen(&bundle, &start);
    let mut watched = reopen(&bundle, &start);
    let frames = 2 * ticks + 30;
    let eve = DAY_TICKS - ticks;
    for sim in [&mut plain, &mut watched] {
        sim.fast_forward_dormant(eve);
    }
    for _ in 0..frames {
        assert!(watched.wilds_tonight().is_some());
        for sim in [&mut plain, &mut watched] {
            sim.step(&[RegionIntent::Gather]).unwrap();
        }
        assert!(watched.wilds_tonight().is_some());
        assert_eq!(watched.digest().unwrap(), plain.digest().unwrap());
    }
    assert!(plain.wilds_ecology().is_some(), "the run crossed midnight");
    assert_eq!(watched.save().unwrap(), plain.save().unwrap());
    assert_eq!(held(&watched), 2);
    assert_eq!(
        watched.inventory(0).unwrap().items(),
        plain.inventory(0).unwrap().items()
    );
    assert_eq!(watched.skills(0), plain.skills(0));
    assert_eq!(watched.disciplines(0), plain.disciplines(0));
}
