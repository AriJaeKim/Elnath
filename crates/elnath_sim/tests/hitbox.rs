//! Hitbox and sight queries on the authoritative region scene: interactions
//! need a clear view, swings select capsules by reach, angle, height and
//! sight, and every query repeats across runs, checkpoints and Atlas borders.
//! Strikes on the practice dummy and on dodging actors resolve in whole ticks.
use RegionIntent::*;
use elnath_sim::*;
use elnath_worldgen::generate;

const SECOND: u64 = TICKS_PER_SECOND as u64;
const DAY_TICKS: u64 = DAY_SECONDS * SECOND;
const STRIDE: i16 = MM_PER_TICK as i16;
/// A capsule touches a wall with its centre 310 mm away. Inside 290 mm it is embedded.
const EMBEDDED_MM: i64 = 290;
/// Centre on X/Z and width and depth, in millimetres.
type Lot = ([i32; 2], [u32; 2]);

const COTTAGE: Lot = ([12_000, 12_000], [5_000, 6_000]);
const FORGE: Lot = ([22_000, 12_000], [6_000, 6_000]);
/// A 400 mm screen wall, 4 m long, with its resident's bench 1 m east of it.
const SCREEN: Lot = ([12_000, 12_000], [400, 4_000]);

/// Flat ground 32 m wide with one resident per lot, each living and working there.
fn town(seed: u64, lots: &[(BuildingKind, Lot)]) -> WorldBundle {
    let id = RegionId { seed, x: 0, z: 0 };
    let buildings = lots
        .iter()
        .enumerate()
        .map(|(slot, &(kind, ([x, z], [w, d])))| {
            let lot = LotId {
                region: id,
                slot: slot as u8,
            };
            let name = format!("Lot {slot}");
            Building {
                id: lot,
                base: PositionMm([x, 0, z]),
                kind,
                size_mm: [w, 3_000, d],
                layers: Vec::new(),
                resident: elnath_core::Resident {
                    npc: Npc {
                        id: NpcId::Resident(lot),
                        personality: Personality::Patient,
                        background: Background::RiverPotter,
                        motivation: Motivation::TeachAnApprentice,
                        memories: vec![Memory::Settled(lot)],
                    },
                    history: format!("{name} came over the pass."),
                    daily_drive: format!("{name} keeps the kiln warm."),
                    name,
                    secondary_trait: Personality::Curious,
                    home: lot,
                    workplace: lot,
                },
            }
        });
    WorldBundle::new(Region {
        schema: 2,
        generator: 2,
        id,
        side: 5,
        spacing_mm: 8_000,
        water_mm: vec![None; 25],
        heights_mm: vec![0; 25],
        biome_weights: vec![[255, 0, 0, 0]; 25],
        scatter: Vec::new(),
        settlement: Settlement {
            centre: PositionMm([12_000, 0, 12_000]),
            plaza: None,
            roads: Vec::new(),
            buildings: buildings.collect(),
        },
    })
    .unwrap()
}

fn hamlet() -> WorldBundle {
    town(
        3,
        &[
            (BuildingKind::Cottage, COTTAGE),
            (BuildingKind::Forge, FORGE),
        ],
    )
}

fn gap(a: PositionMm, b: PositionMm) -> i64 {
    (0..3)
        .map(|k| i64::from(a.0[k] - b.0[k]).pow(2))
        .sum::<i64>()
        .isqrt()
}

/// Within the 2 m greeting reach, compared on exact squares like the simulation.
fn in_reach(a: PositionMm, b: PositionMm) -> bool {
    (0..3)
        .map(|k| i64::from(a.0[k] - b.0[k]).pow(2))
        .sum::<i64>()
        <= 2_000_i64.pow(2)
}

/// One full-speed step from `from` toward `to`. `None` within 40 mm.
fn toward(from: PositionMm, [x, z]: [i32; 2]) -> Option<[i16; 3]> {
    let [px, _, pz] = from.0;
    let (dx, dz) = (i64::from(x - px), i64::from(z - pz));
    // Rounded up, so the step never exceeds one tick of movement.
    let distance = (dx * dx + dz * dz).isqrt() + 1;
    (distance > 40).then(|| {
        let stride = distance.min(i64::from(MM_PER_TICK));
        [
            (dx * stride / distance) as i16,
            0,
            (dz * stride / distance) as i16,
        ]
    })
}

/// Walk every actor along its own route at full speed, all in the same frames.
fn walk_all(sim: &mut Simulation, routes: &[&[[i32; 2]]]) {
    let mut legs = vec![0; routes.len()];
    for _ in 0..60 * SECOND {
        let mut frame = Vec::new();
        for (slot, route) in routes.iter().enumerate() {
            let at = sim.actor(slot).unwrap();
            let mut step = None;
            while legs[slot] < route.len() {
                step = toward(at, route[legs[slot]]);
                if step.is_some() {
                    break;
                }
                legs[slot] += 1;
            }
            frame.push(Move(step.unwrap_or([0; 3])));
        }
        if legs
            .iter()
            .zip(routes)
            .all(|(&leg, route)| leg == route.len())
        {
            return;
        }
        sim.step(&frame).unwrap();
    }
    panic!("routes not finished: {legs:?}");
}

#[test]
fn greeting_helping_and_gifts_need_a_clear_view_of_the_resident() {
    let bundle = town(5, &[(BuildingKind::Cottage, SCREEN)]);
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    let id = sim.residents()[0].profile.id;
    let west = [11_450, 12_000];
    let east = [12_650, 12_000];
    walk_all(&mut sim, &[&[[12_650, 14_800], [11_450, 14_800], west]]);
    // Wait behind the screen until the resident is within reach on the far side.
    let mut refused = false;
    for _ in 0..2 * DAY_TICKS {
        let (me, them) = (sim.actor(0).unwrap(), sim.residents()[0].position());
        if in_reach(me, them) && !sim.has_line_of_sight(me, them) {
            let before = sim.digest().unwrap();
            for intent in [Greet(id), Help(id), Gift(id, 0)] {
                assert_eq!(sim.check(0, intent), Err("Out of sight"));
                assert_eq!(sim.step(&[intent]), Err("Out of sight"));
            }
            assert_eq!(sim.digest().unwrap(), before);
            assert!(!sim.residents()[0].routine.people.contains_key(&0));
            refused = true;
            break;
        }
        sim.step(&[Move([0; 3])]).unwrap();
    }
    assert!(
        refused,
        "the resident never came within reach behind the screen"
    );
    // Round the end of the screen and greet in plain view.
    walk_all(&mut sim, &[&[[11_450, 14_800], [12_650, 14_800], east]]);
    for _ in 0..2 * DAY_TICKS {
        let (me, them) = (sim.actor(0).unwrap(), sim.residents()[0].position());
        if in_reach(me, them) && sim.has_line_of_sight(me, them) {
            sim.step(&[Greet(id)]).unwrap();
            assert!(sim.residents()[0].routine.people.contains_key(&0));
            return;
        }
        sim.step(&[Move([0; 3])]).unwrap();
    }
    panic!("the resident never came within reach in view");
}

#[test]
fn swings_select_capsules_by_reach_angle_height_and_sight() {
    let mut sim = Simulation::new(&hamlet(), 7).unwrap();
    // Everyone starts east of the cottage at [14_950, 12_000] and fans out
    // around a point in the open south of the gap between the buildings.
    let origin = [16_750, 16_000];
    let gap_line = [16_750, 12_000];
    let routes: [&[[i32; 2]]; 7] = [
        &[gap_line, origin],
        // 1.5 m ahead along +X.
        &[gap_line, origin, [18_250, 16_000]],
        // 1.5 m to the side along +Z.
        &[gap_line, origin, [16_750, 17_500]],
        // 1.5 m behind.
        &[gap_line, origin, [15_250, 16_000]],
        // 3 m ahead.
        &[gap_line, origin, [19_750, 16_000]],
        // North of the forge, 8.2 m away with the forge in between.
        &[gap_line, [16_750, 8_000], [20_000, 8_000], [20_000, 8_500]],
        // 8 m south in the open.
        &[gap_line, origin, [16_750, 24_000]],
    ];
    walk_all(&mut sim, &routes);
    let me = sim.actor(0).unwrap();
    assert!(gap(me, PositionMm([origin[0], me.0[1], origin[1]])) <= 40);
    let actors = |swing: Swing| -> Vec<usize> {
        let hits = sim
            .query_actors_in_arc(me, &swing, Some(Target::Actor(0)))
            .unwrap();
        for hit in &hits {
            let at = sim.target_position(hit.target).unwrap();
            // Every resident or actor hit is in view and in reach of the surface.
            assert!(sim.has_line_of_sight(me, at), "{hit:?}");
            let reach = u64::from(swing.reach_mm + CAPSULE_RADIUS_MM);
            assert!(hit.distance_mm <= reach + u64::from(swing.rise_mm) + 1_100);
        }
        hits.iter()
            .filter_map(|hit| match hit.target {
                Target::Actor(slot) => Some(slot),
                Target::Resident(_) => None,
            })
            .collect()
    };
    let swing = |cos_half_permille, reach_mm| Swing {
        facing: [1, 0],
        reach_mm,
        cos_half_permille,
        rise_mm: 0,
    };
    assert_eq!(actors(swing(NARROW_SWING_COS_PERMILLE, 2_000)), [1]);
    assert_eq!(actors(swing(WIDE_SWING_COS_PERMILLE, 2_000)), [1]);
    // A half circle has the side capsule on its edge. Equal distances order by slot.
    assert_eq!(actors(swing(HALF_CIRCLE_COS_PERMILLE, 2_000)), [1, 2]);
    assert_eq!(actors(swing(FULL_CIRCLE_COS_PERMILLE, 2_000)), [1, 2, 3]);
    assert_eq!(actors(swing(NARROW_SWING_COS_PERMILLE, 2_750)), [1, 4]);
    // Facing is any vector: the same swing turned to +Z finds the side capsule.
    let south = Swing {
        facing: [0, 40],
        ..swing(NARROW_SWING_COS_PERMILLE, 2_000)
    };
    assert_eq!(actors(south), [2]);
    // At 9 m in every direction, the capsule behind the forge is out of
    // sight and the one in the open is not.
    let far = actors(swing(FULL_CIRCLE_COS_PERMILLE, 9_000));
    let behind_forge = sim.actor(5).unwrap();
    assert!(gap(me, behind_forge) < 8_500);
    assert!(!sim.has_line_of_sight(me, behind_forge));
    assert_eq!(far, [1, 2, 3, 4, 6]);
    // Without an exclusion the origin's own capsule is a hit at distance 0.
    let all = sim
        .query_actors_in_arc(me, &swing(NARROW_SWING_COS_PERMILLE, 100), None)
        .unwrap();
    assert_eq!(all[0].target, Target::Actor(0));
    assert_eq!(all[0].distance_mm, 0);
    assert_eq!(
        sim.query_actors_in_arc(me, &swing(1_001, 100), None),
        Err("Swing angle out of range")
    );

    // A jump lifts the capsule ahead clear of a flat swing, not a tall one.
    let ground = sim.actor(1).unwrap().0[1];
    let mut frame = vec![Move([0; 3]); 7];
    frame[1] = Move([0, STRIDE, 0]);
    sim.step(&frame).unwrap();
    frame[1] = Move([0; 3]);
    while sim.actor(1).unwrap().0[1] - ground < 900 {
        sim.step(&frame).unwrap();
    }
    let narrow = swing(NARROW_SWING_COS_PERMILLE, 2_000);
    let me = sim.actor(0).unwrap();
    let hit = |swing: &Swing| {
        let hits = sim.query_actors_in_arc(me, swing, Some(Target::Actor(0)));
        hits.unwrap()
            .iter()
            .any(|hit| hit.target == Target::Actor(1))
    };
    assert!(!hit(&narrow));
    assert!(hit(&Swing {
        rise_mm: 500,
        ..narrow
    }));
}

/// Three actors charge the cottage corner, slide, hop, wander and gather.
/// Inputs depend on the tick only.
fn script(tick: u64) -> [RegionIntent; 3] {
    let charge = match (tick / 90) % 4 {
        _ if tick % 45 == 44 => [0, STRIDE, 0],
        0 => [-53, 0, 53],
        1 => [-53, 0, -53],
        2 => [53, 0, 53],
        _ => [-75, 0, 0],
    };
    let wander = [
        (tick * 37 % 107) as i16 - 53,
        0,
        53 - (tick * 53 % 107) as i16,
    ];
    let worker = match tick % 120 {
        0 | 1 => Move([0, STRIDE, 0]),
        2..60 => Gather,
        _ => Move([0, 0, -STRIDE]),
    };
    [Move(charge), Move(wander), worker]
}

const SURVEY: Swing = Swing {
    facing: [-1, 1],
    reach_mm: 6_000,
    cos_half_permille: HALF_CIRCLE_COS_PERMILLE,
    rise_mm: 1_000,
};

/// Everything a query can observe this tick, beside the digest.
fn survey(sim: &Simulation) -> String {
    let origin = sim.actor(0).unwrap();
    let hits = sim
        .query_actors_in_arc(origin, &SURVEY, Some(Target::Actor(0)))
        .unwrap();
    let targets = (0..3)
        .map(Target::Actor)
        .chain((0..sim.residents().len()).map(Target::Resident));
    let positions: Vec<PositionMm> = targets.filter_map(|t| sim.target_position(t)).collect();
    let sight: Vec<bool> = positions
        .iter()
        .flat_map(|&a| positions.iter().map(move |&b| (a, b)))
        .map(|(a, b)| sim.has_line_of_sight(a, b))
        .collect();
    format!("{}|{hits:?}|{sight:?}", sim.digest().unwrap())
}

#[test]
fn corner_charges_never_embed_and_queries_repeat_across_runs_and_restores() {
    let bundle = hamlet();
    let run = |restores: &[u64]| -> Vec<String> {
        let mut sim = Simulation::new(&bundle, 3).unwrap();
        let mut log = Vec::new();
        for tick in 0..720 {
            sim.step(&script(tick)).unwrap();
            for slot in 0..3 {
                let [x, _, z] = sim.actor(slot).unwrap().0;
                let wall = |([cx, cz], [w, d]): Lot| {
                    let dx = i64::from(((x - cx).abs() - w as i32 / 2).max(0));
                    let dz = i64::from(((z - cz).abs() - d as i32 / 2).max(0));
                    (dx * dx + dz * dz).isqrt()
                };
                let clear = wall(COTTAGE).min(wall(FORGE));
                assert!(clear >= EMBEDDED_MM, "tick {tick} slot {slot}: {x}, {z}");
            }
            log.push(survey(&sim));
            if restores.contains(&tick) {
                sim = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
                assert_eq!(&survey(&sim), log.last().unwrap(), "restore at {tick}");
            }
        }
        log
    };
    let first = run(&[]);
    assert_eq!(first, run(&[]));
    assert_eq!(first, run(&[0, 1, 44, 45, 89, 90, 91, 359, 500]));
    // The survey saw other capsules along the way.
    assert!(first.iter().any(|line| line.contains("target")));
}

/// One actor walks east over the border and back while the other waits at
/// the spawn. Every tick records the digest and what each actor's queries see.
#[test]
fn queries_repeat_across_atlas_crossings_and_ignore_parked_slots() {
    const SEED: u64 = 8;
    const HOME: RegionCoord = [0, 0];
    const EAST: RegionCoord = [1, 0];
    let swing = Swing {
        facing: [1, 0],
        reach_mm: 10_000,
        cos_half_permille: FULL_CIRCLE_COS_PERMILLE,
        rise_mm: 1_000,
    };
    let survey = |atlas: &Atlas| {
        let hits: Vec<Vec<Hit>> = (0..2)
            .map(|actor| atlas.query_actors_in_arc(actor, &swing).unwrap())
            .collect();
        let sight = [
            atlas.has_line_of_sight(0, Target::Actor(1)),
            atlas.has_line_of_sight(1, Target::Actor(0)),
        ];
        let at = [0, 1].map(|actor| atlas.whereabouts(actor).unwrap());
        (atlas.digest().unwrap(), at, hits, sight)
    };

    let mut live = Atlas::new(SEED, 2, generate).unwrap();
    // Both start on one spot: each sees the other at distance zero.
    let (_, _, hits, sight) = survey(&live);
    assert_eq!(sight, [Some(true), Some(true)]);
    assert_eq!(
        (hits[0][0].target, hits[0][0].distance_mm),
        (Target::Actor(1), 0)
    );
    let mut inputs = Vec::new();
    let mut log = vec![survey(&live)];
    let mut crossings = Vec::new();
    let (mut stuck, mut detour, mut side) = (0, 0, STRIDE);
    let mut direction = 1;
    let mut away_ticks = 0;
    while crossings.len() < 2 {
        assert!(inputs.len() < 600 * SECOND as usize, "{crossings:?}");
        let before = live.world_position(0).unwrap();
        let delta = if detour > 0 {
            detour -= 1;
            [0, 0, side]
        } else if live.whereabouts(0).unwrap().0 == EAST && away_ticks < 2 * SECOND {
            away_ticks += 1;
            [0, 0, 0]
        } else {
            [direction * STRIDE, 0, 0]
        };
        let frame = [Move(delta), Move([0; 3])];
        inputs.push(frame);
        let crossed = live.step(&frame).unwrap();
        if let Some(crossing) = crossed.first() {
            assert_eq!(crossing.outcome, Ok(()));
            crossings.push((inputs.len(), crossing.to));
            direction = -1;
        }
        let after = live.world_position(0).unwrap();
        stuck = if after[0] == before[0] && detour == 0 && delta[0] != 0 {
            stuck + 1
        } else {
            0
        };
        if stuck == 20 {
            (stuck, detour, side) = (0, 90, -side);
        }
        log.push(survey(&live));
    }
    assert_eq!(
        crossings.iter().map(|c| c.1).collect::<Vec<_>>(),
        [EAST, HOME]
    );

    // While apart, neither sees the other, and actor 1 never hits the slot
    // parked for actor 0 on the very spot where actor 1 stands.
    let apart = &log[crossings[0].0..crossings[1].0];
    assert!(apart.len() as u64 >= 2 * SECOND);
    for (_, at, hits, sight) in apart {
        assert_eq!((at[0].0, at[1].0), (EAST, HOME));
        assert_eq!(*sight, [None, None]);
        assert!(!hits[0].iter().any(|h| h.target == Target::Actor(1)));
        assert!(!hits[1].iter().any(|h| h.target == Target::Actor(0)));
    }
    let resident = |h: &Hit| matches!(h.target, Target::Resident(_));
    assert!(
        log.iter()
            .any(|(_, _, hits, _)| hits[1].iter().any(resident))
    );

    // Replaying the same frames, with restores and evictions on both sides
    // of each crossing, sees exactly the same thing every tick.
    let mut replay = Atlas::new(SEED, 2, generate).unwrap();
    let checkpoints = [
        1,
        crossings[0].0 - 1,
        crossings[0].0,
        crossings[0].0 + 1,
        crossings[1].0,
        inputs.len() - 1,
    ];
    assert_eq!(survey(&replay), log[0]);
    for (tick, frame) in inputs.iter().enumerate() {
        replay.step(frame).unwrap();
        if checkpoints.contains(&tick) {
            replay = Atlas::restore(generate, &replay.save().unwrap()).unwrap();
            replay.unload_dormant();
        }
        assert_eq!(survey(&replay), log[tick + 1], "tick {tick}");
    }
}

const DUMMY_AT: PositionMm = PositionMm([10_000, 850, 10_000]);

/// `east` and `south` millimetres from the dummy.
fn beside_dummy(east: i32, south: i32) -> PositionMm {
    let [x, y, z] = DUMMY_AT.0;
    PositionMm([x + east, y, z + south])
}

#[test]
fn strikes_hit_in_front_and_miss_out_of_range_or_behind() {
    let light = Strike::practice(StrikeWeight::Light, [1, 0]);
    let hit = StrikeOutcome::Hit {
        damage: 10,
        hitstop_ticks: 3,
    };
    for (origin, expected) in [
        (beside_dummy(-1_500, 0), hit),
        // Reach counts to the capsule surface: 2.5 m and 300 mm.
        (beside_dummy(-2_800, 0), hit),
        (beside_dummy(-2_801, 0), StrikeOutcome::Missed),
        // 60° off the facing, outside the 45° half-angle and its margin.
        (beside_dummy(-1_000, 1_732), StrikeOutcome::Missed),
        // The dummy is behind the attacker.
        (beside_dummy(1_500, 0), StrikeOutcome::Missed),
    ] {
        let mut dummy = PracticeDummy::new(DUMMY_AT);
        let untouched = dummy.digest().unwrap();
        assert_eq!(dummy.take(origin, &light), Ok(expected), "{origin:?}");
        assert_eq!(dummy.health(), DUMMY_HEALTH - expected.damage());
        let changed = dummy.digest().unwrap() != untouched;
        assert_eq!(changed, expected == hit, "{origin:?}");
    }
}

#[test]
fn a_guard_reduces_damage_and_hitstop_from_the_front() {
    let heavy = Strike::practice(StrikeWeight::Heavy, [1, 0]);
    let origin = beside_dummy(-1_500, 0);
    let mut dummy = PracticeDummy::new(DUMMY_AT);
    dummy.set_guard(Some([-1, 0])).unwrap();
    let blocked = StrikeOutcome::Blocked {
        damage: 3,
        hitstop_ticks: 3,
    };
    assert_eq!(dummy.take(origin, &heavy), Ok(blocked));
    assert_eq!(dummy.health(), DUMMY_HEALTH - 3);
    // Half of an open heavy flinch.
    assert_eq!(dummy.reaction().motion_ticks(), 18);
    // Turned away, the same guard stops nothing.
    dummy.set_guard(Some([1, 0])).unwrap();
    let open = StrikeOutcome::Hit {
        damage: 15,
        hitstop_ticks: 6,
    };
    assert_eq!(dummy.take(origin, &heavy), Ok(open));
}

/// Strike a region actor on every tick of a real dodge and past its end.
#[test]
fn dodge_offsets_four_to_fifteen_evade_and_every_other_tick_is_hit() {
    let mut sim = Simulation::new(&hamlet(), 2).unwrap();
    let origin = sim.actor(0).unwrap();
    let still = Move([0; 3]);
    for weight in [StrikeWeight::Light, StrikeWeight::Heavy] {
        for offset in 0..DODGE_TICKS + DODGE_RECOVERY_TICKS + 60 {
            let input = if offset == 0 { Dodge([1, 0]) } else { still };
            sim.step(&[still, input]).unwrap();
            let centre = sim.actor(1).unwrap();
            let target = Hurtbox {
                centre,
                defence: sim.dodge(1).map_or(Defence::Open, Defence::Dodge),
            };
            // Two dodges carry the target up to 3 m away.
            let mut strike = Strike::practice(weight, [1, 0]);
            strike.swing.reach_mm = 3_500;
            let before = sim.digest().unwrap();
            let outcome = strike.resolve(origin, &target).unwrap();
            assert_eq!(sim.digest().unwrap(), before);
            let expected = if (4..=15).contains(&offset) {
                StrikeOutcome::Evaded
            } else {
                StrikeOutcome::Hit {
                    damage: strike.damage,
                    hitstop_ticks: weight.hitstop_ticks(),
                }
            };
            assert_eq!(outcome, expected, "offset {offset}");
            if outcome == StrikeOutcome::Evaded {
                assert_eq!((outcome.damage(), outcome.hitstop_ticks()), (0, 0));
            }
            // Out of reach is a miss, invulnerable or not.
            let far = PositionMm([centre.0[0] - 3_801, centre.0[1], centre.0[2]]);
            let short = strike.resolve(far, &target);
            assert_eq!(short, Ok(StrikeOutcome::Missed), "offset {offset}");
        }
    }
}

#[test]
fn hitstop_holds_both_sides_for_its_ticks_before_they_move() {
    for (weight, hitstop, flinch) in [(StrikeWeight::Light, 3, 18), (StrikeWeight::Heavy, 6, 36)] {
        let mut dummy = PracticeDummy::new(DUMMY_AT);
        let strike = Strike::practice(weight, [1, 0]);
        let outcome = dummy.take(beside_dummy(-1_500, 0), &strike).unwrap();
        let mut attacker = HitReaction::recovery(outcome);
        for tick in 0..hitstop {
            for side in [dummy.reaction(), attacker] {
                assert_eq!(side.hitstop_ticks(), hitstop - tick);
            }
            dummy.step();
            assert!(!attacker.advance(), "tick {tick}");
            assert_eq!(dummy.reaction().motion_ticks(), flinch);
            assert_eq!(attacker.motion_ticks(), 24);
        }
        // Both are released on the same tick. A light flinch ends before the
        // attacker's recovery, a heavy one after it.
        for tick in 0..flinch.max(24) {
            let left = dummy.reaction().motion_ticks();
            assert_eq!(left, flinch.saturating_sub(tick));
            dummy.step();
            assert_eq!(attacker.advance(), tick < 24);
        }
        assert_eq!(dummy.reaction(), HitReaction::default());
        assert_eq!(attacker, HitReaction::default());
    }
    // A miss costs the attacker recovery only.
    let missed = HitReaction::recovery(StrikeOutcome::Missed);
    assert_eq!((missed.hitstop_ticks(), missed.motion_ticks()), (0, 24));
}

#[test]
fn practice_bouts_repeat_across_runs_and_restores_at_every_tick() {
    const TICKS: u32 = 120;
    let origin = beside_dummy(-1_500, 0);
    let run = |restore: &dyn Fn(u32) -> bool| -> Vec<String> {
        let mut dummy = PracticeDummy::new(DUMMY_AT);
        let mut attacker = HitReaction::default();
        let mut log = Vec::new();
        for tick in 0..TICKS {
            dummy.step();
            attacker.advance();
            if tick == 45 {
                dummy.set_guard(Some([-1, 0])).unwrap();
            }
            // Light and heavy in turn. The last overlaps the one before.
            let weight = match tick {
                0 | 45 | 90 => Some(StrikeWeight::Light),
                20 | 65 | 92 => Some(StrikeWeight::Heavy),
                _ => None,
            };
            if let Some(weight) = weight {
                let strike = Strike::practice(weight, [1, 0]);
                attacker = HitReaction::recovery(dummy.take(origin, &strike).unwrap());
            }
            log.push(format!("{} {attacker:?}", dummy.digest().unwrap()));
            if restore(tick) {
                dummy = PracticeDummy::restore(&dummy.save().unwrap()).unwrap();
                attacker = serde_json::from_slice(&serde_json::to_vec(&attacker).unwrap()).unwrap();
            }
        }
        // Two open hits of 10 and 15, then guarded chips of 2, 3, 2 and 3.
        assert_eq!(dummy.health(), DUMMY_HEALTH - 25 - 10);
        log
    };
    let first = run(&|_| false);
    assert_eq!(first, run(&|_| false));
    assert_eq!(first, run(&|_| true));
    // One restore at each tick, inside and outside hitstop.
    for at in 0..TICKS {
        assert_eq!(first, run(&|tick| tick == at), "restore at {at}");
    }
}
