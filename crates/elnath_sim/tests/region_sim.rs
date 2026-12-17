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
                    secondary_trait: Personality::Patient,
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
    for _ in 0..40 {
        sim.step(&[Move([150, 0, 0])]).unwrap();
    }
    let [x, y, _] = sim.actor(0).unwrap().0;
    assert!((7_600..=7_700).contains(&x), "wall at {x}");
    assert!(
        (300..=410).contains(&(y - start[1])),
        "slope from {start:?} to {y}"
    );
    sim.step(&[Move([0, 150, 0])]).unwrap();
    assert!(sim.actor(0).unwrap().0[1] > y + 100);
    for _ in 0..36 {
        sim.step(&[]).unwrap();
    }
    assert!((sim.actor(0).unwrap().0[1] - y).abs() < 10);
    for _ in 0..40 {
        sim.step(&[Move([0, 0, -150])]).unwrap();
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
    for _ in 0..20 {
        sim.step(&[Move([150, 0, 0])]).unwrap();
    }
    assert_eq!(
        sim.step(&[Help(NpcId::Potter)]),
        Err("Outside interaction range")
    );
    assert_eq!(sim.tick(), 20);
}

#[test]
fn checkpoint_preserves_motion_goals_and_distinct_relationships() {
    let bundle = valley();
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    assert_eq!(sim.residents()[0].routine.goal, Goal::Explore);
    sim.step(&[Greet(NpcId::Potter), Help(NpcId::Potter)])
        .unwrap();
    sim.step(&[Move([0, 150, 0])]).unwrap();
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
    for _ in 0..30 {
        sim.step(&[]).unwrap();
    }
    assert!(sim.residents()[0].position().0[0] < start.0[0] - 1_000);
    for _ in 30..DAY_SECONDS * u64::from(TICKS_PER_SECOND) {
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
