//! A generated Region v2 bundle driven by the 60 Hz simulation, end to end.
use elnath_sim::*;
use elnath_worldgen::generate;

const SECOND: u64 = TICKS_PER_SECOND as u64;
const DAY_TICKS: u64 = DAY_SECONDS * SECOND;
/// Both runs are compared here, one minute in, with every resident on the move.
const REPLAY_TICKS: u64 = 60 * SECOND;
/// The longest storm walk home in this settlement takes about a second.
const SHELTER_GRACE_SECONDS: u32 = 15;
/// A checkpoint is saved and restored this often during a run.
const CHECKPOINT_SECONDS: u64 = 10;
/// A capsule touches a wall with its centre 310 mm away. Contact may sink 20 mm.
const WALL_CONTACT_MM: i32 = 290;
/// Nine lots with a plaza. The first day opens fair and storms from dusk into the night.
const ID: RegionId = RegionId {
    seed: 8,
    x: 0,
    z: 0,
};

/// What one resident did over the day, sampled once per simulation second.
#[derive(Clone, Default)]
struct Day {
    /// Seconds at each `Whereabouts` during working hours and at night.
    working: [u32; 4],
    night: [u32; 4],
    farthest_from_home_mm: i64,
    storm_seconds_outdoors: u32,
}

struct Run {
    sim: Simulation,
    days: Vec<Day>,
    replay_digest: String,
}

fn run(bundle: &WorldBundle, ticks: u64) -> Run {
    let mut sim = Simulation::new(bundle, 0).unwrap();
    let mut days = vec![Day::default(); sim.residents().len()];
    let mut replay_digest = String::new();
    let mut storm_seconds = 0;
    for _ in 0..ticks {
        sim.step(&[]).unwrap();
        if sim.tick() == REPLAY_TICKS {
            replay_digest = sim.digest().unwrap();
        }
        if !sim.tick().is_multiple_of(SECOND) {
            continue;
        }
        // Every checkpoint taken on generated slopes restores to the same state.
        if sim.tick().is_multiple_of(CHECKPOINT_SECONDS * SECOND) {
            let restored = Simulation::restore(bundle, &sim.save().unwrap());
            let restored = restored.unwrap_or_else(|e| panic!("tick {}: {e}", sim.tick()));
            assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
        }
        let clock = sim.clock();
        storm_seconds = if clock.weather == Weather::Storm {
            storm_seconds + 1
        } else {
            0
        };
        for (slot, (resident, day)) in sim.residents().iter().zip(&mut days).enumerate() {
            let place = sim.whereabouts(slot).unwrap();
            match clock.time {
                TimeOfDay::Morning | TimeOfDay::Midday => day.working[place as usize] += 1,
                TimeOfDay::Night => day.night[place as usize] += 1,
                TimeOfDay::Dawn | TimeOfDay::Dusk => {}
            }
            let (at, home) = (resident.position().0, resident.home().0);
            // Generated houses are solid. Nobody is ever inside one.
            for building in &bundle.region.settlement.buildings {
                let [sx, _, sz] = building.size_mm.map(|size| size as i32 / 2);
                let [bx, _, bz] = building.base.0;
                let inside = (at[0] - bx).abs() < sx + WALL_CONTACT_MM
                    && (at[2] - bz).abs() < sz + WALL_CONTACT_MM;
                assert!(!inside, "slot {slot} in {:?} at {at:?}", building.id);
            }
            let (dx, dz) = (i64::from(at[0] - home[0]), i64::from(at[2] - home[2]));
            day.farthest_from_home_mm = day.farthest_from_home_mm.max((dx * dx + dz * dz).isqrt());
            if storm_seconds > 0 {
                assert!(!resident.routine.goal.outdoors(), "slot {slot} stayed out");
                if storm_seconds > SHELTER_GRACE_SECONDS && !place.indoors() {
                    day.storm_seconds_outdoors += 1;
                }
            }
        }
    }
    Run {
        sim,
        days,
        replay_digest,
    }
}

#[test]
fn generated_residents_commute_shelter_and_replay_at_60_hz() {
    assert_eq!(TICKS_PER_SECOND, 60);
    let bundle = generate(ID).unwrap();
    assert!(bundle.verify());
    assert_eq!(bundle.region.schema, 2);
    let lots = bundle.region.settlement.buildings.len();
    assert_eq!(lots, 9);

    let forecast: Vec<Weather> = (0..DAY_SECONDS / WEATHER_PERIOD_SECONDS)
        .map(|period| WorldClock::at(ID.seed, period * WEATHER_PERIOD_SECONDS * SECOND).weather)
        .collect();
    use Weather::*;
    assert_eq!(
        forecast,
        [Clear, Breeze, Clear, Breeze, Rain, Storm, Storm, Rain]
    );

    let Run {
        sim,
        days,
        replay_digest,
    } = run(&bundle, DAY_TICKS);
    assert_eq!(sim.tick(), DAY_TICKS);
    // 14,400 ticks are 240 seconds: the clock has just rolled into the second dawn.
    assert_eq!(
        (sim.clock().day, sim.clock().second_of_day, sim.clock().time),
        (1, 0, TimeOfDay::Dawn)
    );
    assert_eq!(sim.clock(), WorldClock::at(ID.seed, DAY_TICKS));
    assert_eq!(sim.residents().len(), lots);

    let (home, work) = (Whereabouts::Home as usize, Whereabouts::Workplace as usize);
    for (slot, (resident, day)) in sim.residents().iter().zip(&days).enumerate() {
        let building = &bundle.region.settlement.buildings[slot];
        let who = format!(
            "slot {slot} {}: working {:?} night {:?}",
            resident.profile.name, day.working, day.night
        );
        // The simulated resident is the generated one, at the generated lots.
        assert_eq!(resident.profile, building.resident, "{who}");
        assert_eq!(resident.home(), building.base, "{who}");
        assert_eq!(sim.slot(resident.profile.id), Some(slot), "{who}");

        // Commute: out of the door, to the bench for the working hours, home at night.
        assert!(day.farthest_from_home_mm >= 2_000, "{who}");
        assert!(day.working[work] >= 20, "{who}");
        assert!(day.working[work] > day.night[work], "{who}");
        assert!(day.night[home] > day.working[home], "{who}");
        let routine = &resident.routine;
        assert!(routine.completed[Goal::Work as usize] > 0, "{who}");
        assert!(routine.completed[Goal::Gather as usize] > 0, "{who}");

        // Weather: under a roof for the storm, and it is remembered.
        assert_eq!(day.storm_seconds_outdoors, 0, "{who}");
        assert!(
            routine.episodes.iter().any(|episode| {
                episode.event == Event::ShelteredFromStorm && episode.weather == Weather::Storm
            }),
            "{who} {:?}",
            routine.episodes
        );
    }

    // Every recipe's raw materials lie within a short walk of this settlement.
    let region = &bundle.region;
    let [cx, _, cz] = region.settlement.centre.0;
    let side = i32::from(region.side);
    let mut nearest_mm = [i64::MAX; 3];
    for (x, z) in (0..side).flat_map(|z| (0..side).map(move |x| (x, z))) {
        let at = [x, z].map(|sample| sample * region.spacing_mm as i32);
        let (dx, dz) = (i64::from(at[0] - cx), i64::from(at[1] - cz));
        let kind = sim.material(PositionMm([at[0], 0, at[1]]));
        let nearest = &mut nearest_mm[kind as usize];
        *nearest = (*nearest).min((dx * dx + dz * dz).isqrt());
    }
    let [reed, clay, ore] = nearest_mm;
    assert!(
        reed <= 40_000 && clay <= 40_000 && ore <= 40_000,
        "{nearest_mm:?}"
    );
    // Residents practised their trade, foraging and walking over the day.
    for resident in sim.residents() {
        let skills = resident.skills();
        let trade = skills.xp(Skill::Pottery) + skills.xp(Skill::Smithing);
        // Everyone works at their trade. Whoever finishes after neighbours have
        // filled the stall trains without making a piece.
        assert!(trade > 0 && trade >= resident.routine.goods_made);
        assert!(skills.xp(Skill::Foraging) > 0 && skills.xp(Skill::Athletics) > 0);
    }

    // Nobody shopped, so every piece made on the first day is on the stall.
    let made: u32 = sim.residents().iter().map(|r| r.routine.goods_made).sum();
    assert!(made > 0);
    assert_eq!(made as usize, sim.market().len());

    // A second world generated and simulated from scratch reaches the same state.
    let again = generate(ID).unwrap();
    assert_eq!(again.blake3, bundle.blake3);
    let replay = run(&again, REPLAY_TICKS);
    assert_eq!(replay.sim.tick(), REPLAY_TICKS);
    assert_eq!(replay.sim.digest().unwrap(), replay_digest);
    assert_eq!(replay.replay_digest, replay_digest);
    // The digest covers state that moved: it is neither the spawn nor the end of day.
    let spawn = Simulation::new(&bundle, 0).unwrap().digest().unwrap();
    assert_ne!(replay_digest, spawn);
    assert_ne!(replay_digest, sim.digest().unwrap());
}
