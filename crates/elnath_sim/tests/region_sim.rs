use RegionIntent::*;
use elnath_sim::*;

fn valley() -> WorldBundle {
    let id = RegionId {
        seed: 42,
        x: 0,
        z: 0,
    };
    let lot = LotId {
        region: id,
        slot: 0,
    };
    let centre = PositionMm([4_000, 0, 4_000]);
    WorldBundle::new(Region {
        schema: 2,
        generator: 2,
        id,
        side: 3,
        spacing_mm: 4_000,
        water_mm: vec![None; 9],
        heights_mm: vec![0, 400, 800, 0, 400, 800, 0, 400, 800],
        biome_weights: vec![[255, 0, 0, 0]; 9],
        scatter: Vec::new(),
        settlement: Settlement {
            centre,
            plaza: None,
            roads: Vec::new(),
            buildings: vec![Building {
                id: lot,
                base: centre,
                kind: BuildingKind::Cottage,
                size_mm: [1_000; 3],
                layers: Vec::new(),
                resident: elnath_core::Resident {
                    npc: Npc {
                        id: NpcId::Potter,
                        personality: Personality::Curious,
                        background: Background::TravellingSmith,
                        motivation: Motivation::KeepCrossingSafe,
                        memories: vec![Memory::Settled(lot)],
                    },
                    name: "Potter".to_string(),
                    secondary_trait: Personality::Cautious,
                    history: "Valley potter".to_string(),
                    daily_drive: "Keep the crossing safe".to_string(),
                    home: lot,
                    workplace: lot,
                },
            }],
        },
    })
    .unwrap()
}

#[test]
fn climb_jump_land_and_stop_at_walls() {
    let mut sim = Simulation::new(&valley(), 1).unwrap();
    let start = sim.actor(0).unwrap().0;
    for _ in 0..80 {
        sim.step(&[Move([75, 0, 0])]).unwrap();
    }
    let [x, y, _] = sim.actor(0).unwrap().0;
    assert!((7_600..=7_700).contains(&x), "wall at {x}");
    assert!(
        (300..=410).contains(&(y - start[1])),
        "slope from {start:?} to {y}"
    );
    // A full-strength jump leaves the ground at 4.5 m/s and peaks about a metre up.
    sim.step(&[Move([0, 75, 0])]).unwrap();
    sim.step(&[]).unwrap();
    assert!(sim.actor(0).unwrap().0[1] > y + 100);
    let mut apex = y;
    for _ in 0..72 {
        sim.step(&[]).unwrap();
        apex = apex.max(sim.actor(0).unwrap().0[1]);
    }
    assert!((950..=1_150).contains(&(apex - y)), "apex {}", apex - y);
    assert!((sim.actor(0).unwrap().0[1] - y).abs() < 10);
    assert!(sim.step(&[Move([76, 0, 0])]).is_err());
    for _ in 0..80 {
        sim.step(&[Move([0, 0, -75])]).unwrap();
    }
    let end = sim.actor(0).unwrap().0;
    assert!((300..=400).contains(&end[2]), "{end:?}");
}

#[test]
fn invalid_frames_are_atomic_and_help_requires_proximity() {
    let mut sim = Simulation::new(&valley(), 2).unwrap();
    let before = sim.digest().unwrap();
    assert!(
        sim.step(&[Help(NpcId::Potter), Move([i16::MIN; 3])])
            .is_err()
    );
    assert_eq!(sim.digest().unwrap(), before);
    for _ in 0..40 {
        sim.step(&[Move([75, 0, 0])]).unwrap();
    }
    assert_eq!(
        sim.step(&[Help(NpcId::Potter)]),
        Err("Outside interaction range")
    );
    assert_eq!(sim.tick(), 40);
}

#[test]
fn checkpoint_preserves_motion_goals_and_distinct_relationships() {
    let bundle = valley();
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    assert_eq!(sim.residents()[0].routine.goal, Goal::Explore);
    sim.step(&[Greet(NpcId::Potter), Help(NpcId::Potter)])
        .unwrap();
    sim.step(&[Move([0, 75, 0])]).unwrap();
    let bytes = sim.save().unwrap();
    let mut restored = Simulation::restore(&bundle, &bytes).unwrap();
    let routine = &restored.residents()[0].routine;
    assert_eq!(routine.goal, Goal::Socialize);
    assert_eq!(routine.responding_to, Some(1));
    assert_eq!(routine.people[&0].greetings, 1);
    assert_eq!(routine.people[&0].favours, 0);
    assert_eq!(routine.people[&1].favours, 1);
    assert_eq!(routine.supplies, 1);
    for _ in 0..TICKS_PER_SECOND * 6 {
        sim.step(&[]).unwrap();
        restored.step(&[]).unwrap();
    }
    assert_eq!(sim.digest().unwrap(), restored.digest().unwrap());
    assert_eq!(restored.residents()[0].routine.responding_to, Some(1));
    let mut other = bundle.region.clone();
    other.heights_mm[0] += 10;
    assert!(Simulation::restore(&WorldBundle::new(other).unwrap(), &bytes).is_err());
}

#[test]
fn preferences_trade_and_purpose_each_change_the_choice() {
    let choice = |personality, background, motivation| {
        let mut region = valley().region;
        let npc = &mut region.settlement.buildings[0].resident.npc;
        npc.personality = personality;
        npc.background = background;
        npc.motivation = motivation;
        let sim = Simulation::new(&WorldBundle::new(region).unwrap(), 0).unwrap();
        sim.residents()[0].routine.goal
    };
    use Background::{HillFarmer, RiverPotter};
    use Motivation::{FeedNeighbours, RestoreCrossing};
    use Personality::{Curious, Patient};
    assert_eq!(choice(Patient, HillFarmer, RestoreCrossing), Goal::Work);
    assert_eq!(choice(Curious, HillFarmer, RestoreCrossing), Goal::Gather);
    assert_eq!(choice(Patient, RiverPotter, RestoreCrossing), Goal::Gather);
    assert_eq!(choice(Patient, HillFarmer, FeedNeighbours), Goal::Gather);
}

#[test]
fn autonomous_resident_moves_and_completes_a_variety_of_goals() {
    let mut sim = Simulation::new(&valley(), 0).unwrap();
    let start = sim.residents()[0].position();
    for _ in 0..SECOND {
        sim.step(&[]).unwrap();
    }
    // One second at walking pace is 2.25 m, less the capsule's first contact.
    let walked = start.0[0] - sim.residents()[0].position().0[0];
    assert!((2_000..=2_250).contains(&walked), "walked {walked}");
    for _ in SECOND..DAY_TICKS {
        sim.step(&[]).unwrap();
    }
    let routine = &sim.residents()[0].routine;
    assert!(routine.goods_made > 0);
    assert!(routine.completed.iter().all(|&n| n > 0), "{routine:?}");
}

#[test]
fn expedition_replays_potter_favours_once_per_delivery() {
    let path = std::env::temp_dir().join(format!(
        "elnath-favours-{}-{}.log",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut log = Journal::open(&path).unwrap();
    for action in [
        Intent::Join,
        Intent::Ridge,
        Intent::Pickup,
        Intent::Home,
        Intent::Deliver,
        Intent::Deliver,
    ] {
        log.play(Actor::A, action).unwrap().unwrap();
    }
    let expected = log.game().valley().potter_routine.clone();
    assert_eq!(expected.people[&0].favours, 1);
    drop(log);
    let restored = Journal::open(&path).unwrap();
    assert_eq!(restored.game().valley().potter_routine, expected);
    drop(restored);
    std::fs::remove_file(path).unwrap();
}

const SECOND: u64 = TICKS_PER_SECOND as u64;
const DAY_TICKS: u64 = DAY_SECONDS * SECOND;

/// Three homes, one shared forge and a plaza on flat ground.
fn village(seed: u64) -> WorldBundle {
    let id = RegionId { seed, x: 0, z: 0 };
    let lot = |slot| LotId { region: id, slot };
    let forge = lot(2);
    let resident = |slot: u8, name: &str, personality, secondary_trait, background, motivation| {
        elnath_core::Resident {
            npc: Npc {
                id: NpcId::Resident(lot(slot)),
                personality,
                background,
                motivation,
                memories: vec![Memory::Settled(lot(slot))],
            },
            name: name.to_string(),
            secondary_trait,
            history: format!("{name} came over the pass."),
            daily_drive: format!("{name} keeps the forge lit."),
            home: lot(slot),
            workplace: forge,
        }
    };
    use Background::*;
    use Motivation::*;
    use Personality::*;
    let people = [
        resident(0, "Aya", Patient, Sociable, HillFarmer, RestoreCrossing),
        resident(1, "Ren", Sociable, Patient, RiverPotter, TeachAnApprentice),
        resident(
            2,
            "Mio",
            Sociable,
            Curious,
            TravellingSmith,
            TeachAnApprentice,
        ),
    ];
    let bases = [[6_000, 0, 6_000], [26_000, 0, 6_000], [22_000, 0, 10_000]];
    let centre = PositionMm([14_000, 0, 22_000]);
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
            centre,
            plaza: Some(Paving {
                centre,
                size_xz_mm: [4_800; 2],
            }),
            roads: Vec::new(),
            buildings: people
                .into_iter()
                .zip(bases)
                .enumerate()
                .map(|(slot, (resident, base))| Building {
                    id: lot(slot as u8),
                    base: PositionMm(base),
                    kind: if slot == 2 {
                        BuildingKind::Forge
                    } else {
                        BuildingKind::Cottage
                    },
                    size_mm: [1_000; 3],
                    layers: Vec::new(),
                    resident,
                })
                .collect(),
        },
    })
    .unwrap()
}

fn forecast(seed: u64, days: u64) -> Vec<Weather> {
    (0..days * DAY_SECONDS / WEATHER_PERIOD_SECONDS)
        .map(|period| WorldClock::at(seed, period * WEATHER_PERIOD_SECONDS * SECOND).weather)
        .collect()
}

fn seed_where(days: u64, wanted: impl Fn(&[Weather]) -> bool) -> u64 {
    (0..10_000)
        .find(|&seed| wanted(&forecast(seed, days)))
        .expect("no seed has that forecast")
}

#[test]
fn clock_advances_with_ticks_and_matches_the_pure_function() {
    let seed = 7;
    let mut sim = Simulation::new(&village(seed), 0).unwrap();
    assert_eq!(sim.clock(), WorldClock::at(seed, 0));
    assert_eq!((sim.clock().day, sim.clock().time), (0, TimeOfDay::Dawn));
    let mut phases = vec![sim.clock().time];
    for _ in 0..DAY_TICKS + SECOND {
        sim.step(&[]).unwrap();
        let second_start = sim.tick() / SECOND * SECOND;
        assert_eq!(sim.clock(), WorldClock::at(seed, second_start));
        if phases.last() != Some(&sim.clock().time) {
            phases.push(sim.clock().time);
        }
    }
    use TimeOfDay::*;
    assert_eq!(phases, [Dawn, Morning, Midday, Dusk, Night, Dawn]);
    assert_eq!((sim.clock().day, sim.clock().second_of_day), (1, 1));
}

#[test]
fn residents_carry_their_profile_and_commute_between_home_work_and_plaza() {
    let seed = seed_where(1, |day| day.iter().all(|&w| w <= Weather::Breeze));
    let bundle = village(seed);
    let mut sim = Simulation::new(&bundle, 0).unwrap();
    let aya = &sim.residents()[0];
    assert_eq!(
        (aya.profile.name.as_str(), aya.profile.secondary_trait),
        ("Aya", Personality::Sociable)
    );
    assert_eq!(aya.profile.daily_drive, "Aya keeps the forge lit.");
    assert_eq!(aya.home(), PositionMm([6_000, 0, 6_000]));
    assert_eq!(aya.workplace(), PositionMm([22_000, 0, 10_000]));
    assert_eq!(sim.plaza(), PositionMm([14_000, 0, 22_000]));
    assert_eq!(sim.whereabouts(0), Some(Whereabouts::Home));
    assert_eq!(sim.whereabouts(3), None);

    // Seconds each resident spent at each place: working hours, night, dawn and dusk.
    let mut seen = [[[0u32; 4]; 3]; 3];
    for _ in 0..DAY_TICKS {
        sim.step(&[]).unwrap();
        if !sim.tick().is_multiple_of(SECOND) {
            continue;
        }
        let period = match sim.clock().time {
            TimeOfDay::Morning | TimeOfDay::Midday => 0,
            TimeOfDay::Night => 1,
            _ => 2,
        };
        for (slot, places) in seen.iter_mut().enumerate() {
            places[period][sim.whereabouts(slot).unwrap() as usize] += 1;
        }
    }
    let (home, work, plaza) = (
        Whereabouts::Home as usize,
        Whereabouts::Workplace as usize,
        Whereabouts::Plaza as usize,
    );
    for (slot, [day, night, edges]) in seen.into_iter().enumerate() {
        let all = format!("slot {slot}: {day:?} {night:?} {edges:?}");
        assert!(day[work] > night[work], "{all}");
        assert!(night[home] > day[home], "{all}");
        assert!(day[plaza] + night[plaza] + edges[plaza] > 0, "{all}");
    }
    // Aya's forge is sixteen metres from her door.
    assert!(seen[0][0][work] >= 20, "{:?}", seen[0]);
}

#[test]
fn storms_send_every_resident_indoors() {
    let seed = seed_where(1, |day| day.contains(&Weather::Storm));
    let mut sim = Simulation::new(&village(seed), 0).unwrap();
    let (mut storm_seconds, mut checked) = (0, 0);
    for _ in 0..DAY_TICKS {
        sim.step(&[]).unwrap();
        if !sim.tick().is_multiple_of(SECOND) {
            continue;
        }
        if sim.clock().weather != Weather::Storm {
            storm_seconds = 0;
            continue;
        }
        storm_seconds += 1;
        for (slot, resident) in sim.residents().iter().enumerate() {
            assert!(!resident.routine.goal.outdoors(), "slot {slot} stayed out");
            // The longest walk home in this village takes under fifteen seconds.
            if storm_seconds > 15 {
                assert!(sim.whereabouts(slot).unwrap().indoors(), "slot {slot}");
                checked += 1;
            }
        }
    }
    assert!(checked > 0);
    let sheltered = |resident: &Resident| {
        resident.routine.episodes.iter().any(|episode| {
            episode.event == Event::ShelteredFromStorm && episode.weather == Weather::Storm
        })
    };
    assert!(sim.residents().iter().all(sheltered));
}

#[test]
fn neighbour_bonds_and_memories_survive_a_checkpoint() {
    let seed = seed_where(2, |days| days.iter().all(|&w| w <= Weather::Breeze));
    let bundle = village(seed);
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    let mut greeted = false;
    for _ in 0..2 * DAY_TICKS {
        // The player waits at the plaza and greets Ren once within reach.
        let ren = NpcId::Resident(LotId {
            region: bundle.region.id,
            slot: 1,
        });
        if !greeted && sim.whereabouts(1) == Some(Whereabouts::Plaza) {
            greeted = sim.step(&[Help(ren)]).is_ok();
            if greeted {
                continue;
            }
        }
        sim.step(&[]).unwrap();
    }
    assert!(greeted);
    let residents = sim.residents();
    // Time together is mutual, second for second. Trust is each resident's own.
    for (slot, resident) in residents.iter().enumerate() {
        for (&other, bond) in &resident.routine.neighbours {
            let back = &residents[other].routine.neighbours[&slot];
            assert_eq!(
                (back.seconds, back.last_seen),
                (bond.seconds, bond.last_seen)
            );
        }
    }
    let ren = &residents[1].routine;
    assert!(ren.friends() >= 1, "{:?}", ren.neighbours);
    let events: Vec<Event> = ren.episodes.iter().map(|episode| episode.event).collect();
    assert!(events.contains(&Event::GatheredAtPlaza), "{events:?}");
    assert!(events.contains(&Event::MetPlayer(0)), "{events:?}");
    assert!(events.contains(&Event::HelpedByPlayer(0)), "{events:?}");
    assert!(
        events.iter().any(|e| matches!(e, Event::Befriended(_))),
        "{events:?}"
    );
    assert_eq!(ren.people[&0].favours, 1);

    let bytes = sim.save().unwrap();
    let mut restored = Simulation::restore(&bundle, &bytes).unwrap();
    assert_eq!(restored.clock(), sim.clock());
    for (saved, loaded) in sim.residents().iter().zip(restored.residents()) {
        assert_eq!(saved.routine, loaded.routine);
        assert_eq!(saved.profile, loaded.profile);
    }
    for _ in 0..60 * SECOND {
        sim.step(&[]).unwrap();
        restored.step(&[]).unwrap();
    }
    assert_eq!(sim.digest().unwrap(), restored.digest().unwrap());
    // A checkpoint belongs to its world seed.
    assert!(Simulation::restore(&village(seed + 1), &bytes).is_err());
}

#[test]
fn the_flooded_road_shares_the_world_clock() {
    let game = Game::new().unwrap();
    assert_eq!(game.valley().clock(), WorldClock::at(42, 0));
}

#[test]
fn walkers_cross_flat_ground_without_sticking() {
    let mut sim = Simulation::new(&village(1), 1).unwrap();
    for _ in 0..480 {
        sim.step(&[Move([38, 0, -38])]).unwrap();
    }
    // Eighteen metres each way from the plaza reaches the east wall.
    let [x, y, z] = sim.actor(0).unwrap().0;
    assert!(x > 31_600 && z < 5_000, "stopped at {x}, {z}");
    assert!((860..=861).contains(&y), "height {y}");
}

#[test]
fn malformed_moves_never_advance_a_partial_frame() {
    for value in [
        "NaN",
        "Infinity",
        "-Infinity",
        "1e999",
        "0.5",
        "32768",
        "-32769",
        "null",
    ] {
        let wire = format!(r#"{{"Move":[0,{value},0]}}"#);
        assert!(
            serde_json::from_str::<RegionIntent>(&wire).is_err(),
            "{wire}"
        );
    }
    let mut sim = Simulation::new(&valley(), 2).unwrap();
    let before = sim.digest().unwrap();
    for x in [i16::MIN, -76, -75, -1, 0, 1, 75, 76, i16::MAX] {
        for y in [i16::MIN, -75, 0, 75, i16::MAX] {
            for z in [i16::MIN, -53, 0, 53, i16::MAX] {
                let delta = [x, y, z];
                let length_sq: i64 = delta.into_iter().map(|v| i64::from(v).pow(2)).sum();
                let legal = length_sq <= i64::from(MM_PER_TICK).pow(2);
                assert_eq!(sim.check(1, Move(delta)).is_ok(), legal);
                if !legal {
                    assert_eq!(
                        sim.step(&[Gather, Move(delta)]),
                        Err("Movement exceeds one tick")
                    );
                }
            }
        }
    }
    assert_eq!(sim.digest().unwrap(), before);
}

const EAST: RegionIntent = Dodge([1, 0]);
const IDLE: RegionIntent = Move([0; 3]);

fn stamina(sim: &Simulation) -> (u16, u8) {
    let stamina = sim.stamina(0).unwrap();
    (stamina.current(), stamina.regen_delay())
}

fn saved(sim: &Simulation) -> serde_json::Value {
    serde_json::from_slice(&sim.save().unwrap()).unwrap()
}

/// Start a dodge and play it out, recovery included.
fn dodge_out(sim: &mut Simulation, direction: [i16; 2]) {
    sim.step(&[Dodge(direction)]).unwrap();
    while sim.dodge(0).is_some() {
        sim.step(&[]).unwrap();
    }
}

#[test]
fn a_dodge_spends_stamina_bursts_ahead_and_stamina_returns_after_the_delay() {
    let mut sim = Simulation::new(&village(1), 1).unwrap();
    let start = sim.actor(0).unwrap().0;
    sim.step(&[EAST]).unwrap();
    assert_eq!(stamina(&sim), (420, 60));
    // Steering against the burst changes nothing until its twenty ticks are over.
    for _ in 1..DODGE_TICKS {
        sim.step(&[Move([-75, 0, 0])]).unwrap();
    }
    let end = sim.actor(0).unwrap().0;
    assert!((1_495..=1_500).contains(&(end[0] - start[0])), "{end:?}");
    assert_eq!(end[2], start[2]);
    // The first step lifts a fresh spawn out of the skin by a millimetre.
    assert!((0..=1).contains(&(end[1] - start[1])), "{end:?}");
    // Recovery refuses every action but walks as usual.
    assert_eq!(sim.dodge(0).unwrap().remaining_ticks(), 24);
    sim.step(&[Move([-75, 0, 0])]).unwrap();
    let walked = end[0] - sim.actor(0).unwrap().0[0];
    assert!((74..=76).contains(&walked), "{walked}");
    for _ in 1..DODGE_RECOVERY_TICKS {
        assert_eq!(sim.check(0, Gather), Err("Still dodging"));
        sim.step(&[]).unwrap();
    }
    assert_eq!(sim.dodge(0), None);
    assert_eq!(sim.check(0, Gather), Ok(()));
    // Forty-three ticks of the delay are gone. It ends seventeen ticks later.
    assert_eq!(stamina(&sim), (420, 17));
    for _ in 0..17 {
        sim.step(&[]).unwrap();
    }
    assert_eq!(stamina(&sim), (420, 0));
    for tick in 1..=40 {
        sim.step(&[]).unwrap();
        let expected = (420 + tick * STAMINA_REGEN_PER_TICK).min(MAX_STAMINA);
        assert_eq!(stamina(&sim), (expected, 0));
    }
}

#[test]
fn refused_dodges_leave_the_whole_frame_unchanged() {
    let mut sim = Simulation::new(&village(1), 2).unwrap();
    let refuse = |sim: &mut Simulation, intent, reason| {
        let before = sim.digest().unwrap();
        assert_eq!(sim.check(0, intent), Err(reason));
        // The second actor's valid dodge is dropped with the frame.
        assert_eq!(sim.step(&[intent, EAST]), Err(reason));
        assert_eq!(sim.digest().unwrap(), before);
    };
    refuse(&mut sim, Dodge([0, 0]), "Dodge needs a direction");
    // No dodge from mid-air, on the way up or down.
    sim.step(&[Move([0, 75, 0])]).unwrap();
    let mut airborne = 0;
    while sim.check(0, EAST).is_err() {
        refuse(&mut sim, EAST, "Dodge needs footing");
        sim.step(&[]).unwrap();
        airborne += 1;
    }
    assert!((40..=72).contains(&airborne), "{airborne}");
    // Neither another dodge nor any other action before the recovery ends.
    for left in [420, 240, 60] {
        sim.step(&[EAST]).unwrap();
        while sim.dodge(0).is_some() {
            for intent in [EAST, Gather, UseItem(0)] {
                refuse(&mut sim, intent, "Still dodging");
            }
            sim.step(&[]).unwrap();
        }
        assert_eq!(stamina(&sim), (left, 17));
    }
    // 60 left: short of the cost until seventeen idle ticks and twenty more.
    for _ in 0..17 + 20 {
        refuse(&mut sim, EAST, "Not enough stamina");
        sim.step(&[]).unwrap();
    }
    assert_eq!(stamina(&sim), (DODGE_COST, 0));
    sim.step(&[EAST]).unwrap();
    assert_eq!(stamina(&sim), (0, 60));
}

#[test]
fn swings_miss_only_inside_the_invulnerable_window() {
    let mut sim = Simulation::new(&village(1), 2).unwrap();
    let swing = Swing {
        facing: [1, 0],
        reach_mm: 3_000,
        cos_half_permille: FULL_CIRCLE_COS_PERMILLE,
        rise_mm: 1_000,
    };
    let origin = sim.actor(0).unwrap();
    let hit = |sim: &Simulation, slot| {
        let hits = sim.query_actors_in_arc(origin, &swing, None).unwrap();
        hits.iter().any(|hit| hit.target == Target::Actor(slot))
    };
    assert!(hit(&sim, 0) && hit(&sim, 1));
    for offset in 0..DODGE_TICKS + DODGE_RECOVERY_TICKS {
        sim.step(&[IDLE, if offset == 0 { EAST } else { IDLE }])
            .unwrap();
        let open = (4..=15).contains(&offset);
        assert_eq!(hit(&sim, 1), !open, "offset {offset}");
        let left = sim.dodge(1).map_or(0, |dodge| dodge.invulnerable_ticks());
        assert_eq!(left, if open { 16 - offset } else { 0 }, "offset {offset}");
        // The window covers the dodging actor alone.
        assert!(hit(&sim, 0));
    }
}

#[test]
fn dodges_stop_at_a_thin_wall_slide_along_it_and_keep_their_footing() {
    // A 200 mm wall: X 21_900 to 22_100, Z 7_000 to 13_000.
    let mut region = village(1).region;
    region.settlement.buildings[2].size_mm = [200, 3_000, 6_000];
    let mut sim = Simulation::new(&WorldBundle::new(region).unwrap(), 1).unwrap();
    for axis in [2, 0] {
        for _ in 0..600 {
            let away = [20_900, 0, 8_000][axis] - sim.actor(0).unwrap().0[axis];
            let mut delta = [0; 3];
            delta[axis] = away.clamp(-75, 75) as i16;
            sim.step(&[Move(delta)]).unwrap();
        }
    }
    let start = sim.actor(0).unwrap().0;
    assert!((start[0] - 20_900).abs() < 5 && (start[2] - 8_000).abs() < 5);
    let near_side = |sim: &Simulation| {
        let at = sim.actor(0).unwrap().0;
        assert!(at[0] <= 21_900 - CAPSULE_RADIUS_MM as i32, "{at:?}");
        assert_eq!(saved(sim)[1]["actors"][0]["grounded"], true, "{at:?}");
        at
    };
    // Square on: an open dodge would end 500 mm past the far face.
    dodge_out(&mut sim, [1, 0]);
    let stopped = near_side(&sim);
    assert!(stopped[0] >= 21_580, "{stopped:?}");
    assert!((stopped[2] - start[2]).abs() <= 2, "{stopped:?}");
    // Oblique: the blocked half is lost and the half along the wall is kept.
    sim.step(&[Dodge([1, 1])]).unwrap();
    while sim.dodge(0).is_some() {
        near_side(&sim);
        sim.step(&[]).unwrap();
    }
    let slid = near_side(&sim)[2] - stopped[2];
    assert!((1_000..=1_061).contains(&slid), "slid {slid}");
}

#[test]
fn a_dodge_follows_a_slope_both_ways_and_stops_at_the_region_edge() {
    let mut sim = Simulation::new(&valley(), 1).unwrap();
    for direction in [[1, 0], [-1, 0], [1, 0], [1, 0], [1, 0]] {
        let from = sim.actor(0).unwrap().0;
        sim.step(&[Dodge(direction)]).unwrap();
        while sim.dodge(0).is_some() {
            assert_eq!(saved(&sim)[1]["actors"][0]["grounded"], true);
            sim.step(&[]).unwrap();
        }
        let to = sim.actor(0).unwrap().0;
        let run = to[0] - from[0];
        assert_eq!(run.signum(), i32::from(direction[0]), "{from:?} {to:?}");
        // One in ten, within the controller's skin.
        assert!((to[1] - from[1] - run / 10).abs() <= 5, "{from:?} {to:?}");
        assert!((300..=7_700).contains(&to[0]), "{to:?}");
        for _ in 0..150 {
            sim.step(&[]).unwrap();
        }
    }
    assert!(sim.actor(0).unwrap().0[0] >= 7_600);
}

#[test]
fn every_tick_of_a_dodge_restores_and_replays_to_the_same_digest() {
    let bundle = village(1);
    let script = |tick: u32| {
        let first = match tick {
            0 | 44 | 88 => Dodge([3, -4]),
            _ => Move([20, 0, 60]),
        };
        // The second actor drops a gather halfway, dodges and starts over.
        let second = match tick {
            10 => Dodge([-1, 0]),
            11..=53 => IDLE,
            _ => Gather,
        };
        [first, second]
    };
    let mut live = Simulation::new(&bundle, 2).unwrap();
    let mut replay = Simulation::new(&bundle, 2).unwrap();
    let mut restored = Simulation::new(&bundle, 2).unwrap();
    for tick in 0..240 {
        for sim in [&mut live, &mut replay, &mut restored] {
            sim.step(&script(tick)).unwrap();
        }
        let digest = live.digest().unwrap();
        assert_eq!(replay.digest().unwrap(), digest, "tick {tick}");
        assert_eq!(restored.digest().unwrap(), digest, "tick {tick}");
        let bytes = live.save().unwrap();
        restored = Simulation::restore(&bundle, &bytes).unwrap();
        assert_eq!(restored.save().unwrap(), bytes, "tick {tick}");
        assert_eq!(restored.dodge(0), live.dodge(0));
        assert_eq!(restored.stamina(0), live.stamina(0));
    }
}

#[test]
fn saves_mention_stamina_only_while_it_is_spent() {
    let bundle = village(1);
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    let keys = |sim: &Simulation, slot: usize| {
        let save = saved(sim);
        let crafter = &save[1]["crafters"][slot];
        assert_eq!(save[1]["schema"], CHECKPOINT_SCHEMA);
        ["stamina", "dodge"].map(|key| crafter.get(key).is_some())
    };
    sim.step(&[Move([75, 0, 0]), Gather]).unwrap();
    assert_eq!([keys(&sim, 0), keys(&sim, 1)], [[false; 2]; 2]);
    sim.step(&[EAST]).unwrap();
    assert_eq!([keys(&sim, 0), keys(&sim, 1)], [[true; 2], [false; 2]]);
    for _ in 0..DODGE_TICKS + DODGE_RECOVERY_TICKS {
        sim.step(&[]).unwrap();
    }
    assert_eq!(keys(&sim, 0), [true, false]);
    for _ in 0..60 {
        sim.step(&[]).unwrap();
    }
    assert_eq!(keys(&sim, 0), [false; 2]);
    // The wire form is one named pair of integers.
    let wire = serde_json::to_string(&Dodge([-3, 4])).unwrap();
    assert_eq!(wire, r#"{"Dodge":[-3,4]}"#);
    for bad in ["[1]", "[1,2,3]", "[0.5,0]", "[32768,0]", "null"] {
        let bad = format!(r#"{{"Dodge":{bad}}}"#);
        assert!(serde_json::from_str::<RegionIntent>(&bad).is_err(), "{bad}");
    }
}
