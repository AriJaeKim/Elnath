use super::*;
use crate::{
    Background, Bond, Building, BuildingKind, Memory, Motivation, Npc, Paving, Personality, Region,
    RegionId, Settlement,
};
use serde_json::{Value, json};

fn bundle() -> WorldBundle {
    seeded(42)
}

fn seeded(seed: u64) -> WorldBundle {
    let id = RegionId { seed, x: 0, z: 0 };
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
        heights_mm: vec![0; 9],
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
                resident: Profile {
                    npc: Npc {
                        id: NpcId::Resident(lot),
                        personality: Personality::Patient,
                        background: Background::HillFarmer,
                        motivation: Motivation::FeedNeighbours,
                        memories: vec![Memory::Settled(lot)],
                    },
                    name: "Aya Mori".to_string(),
                    secondary_trait: Personality::Curious,
                    history: "Tended an orchard above the valley.".to_string(),
                    daily_drive: "Dry enough fruit for the thaw.".to_string(),
                    home: lot,
                    workplace: lot,
                },
            }],
        },
    })
    .unwrap()
}

fn forged(bundle: &WorldBundle, edit: impl FnOnce(&mut State)) -> Result<(), &'static str> {
    let mut sim = Simulation::new(bundle, 1)?;
    for _ in 0..TICKS_PER_SECOND * 3 / 2 {
        sim.step(&[])?;
    }
    edit(&mut sim.state);
    Simulation::restore(bundle, &sim.save().unwrap()).map(|_| ())
}

/// A 7 x 7 wilderness. `ground` marks each sample dry (`.`), steep (`^`,
/// dry but 3 m above its neighbours) or flooded (`~`).
fn wilderness(ground: [&str; 7]) -> WorldBundle {
    let mut region = bundle().region.clone();
    let cells: Vec<char> = ground.iter().flat_map(|row| row.chars()).collect();
    let height = |cell: &char| match cell {
        '.' => 8_000,
        '^' => 11_000,
        _ => 6_500,
    };
    region.side = 7;
    region.heights_mm = cells.iter().map(height).collect();
    region.water_mm = cells.iter().map(|c| (*c == '~').then_some(7_000)).collect();
    region.biome_weights = vec![[255, 0, 0, 0]; cells.len()];
    region.settlement.centre = PositionMm([12_000, 6_500, 12_000]);
    region.settlement.buildings.clear();
    WorldBundle::new(region).unwrap()
}

#[test]
fn a_flooded_centre_spawns_on_the_nearest_dry_gentle_ground() {
    let spawn = |ground| {
        let sim = Simulation::new(&wilderness(ground), 1).unwrap();
        assert_eq!(sim.actor(0), Some(sim.stall()));
        let PositionMm([x, _, z]) = sim.stall();
        [x, z]
    };
    let lake = "~~~~~~~";
    // A dry centre stays, even with a lake on every side.
    let island = [lake, lake, lake, "~~~.~~~", lake, lake, lake];
    assert_eq!(spawn(island), [12_000, 12_000]);
    // Nearest wins, then the first in row-major order.
    let shores = [
        lake, "~.~~~~~", "~~~~~~~", ".~~~~.~", "~~~~~~~", "~~~.~~~", lake,
    ];
    assert_eq!(spawn(shores), [20_000, 12_000]);
    // Gentle ground is preferred to a nearer steep sample.
    let cliff = [lake, "~~~~~.~", lake, "~~~~^~~", lake, lake, lake];
    assert_eq!(spawn(cliff), [20_000, 4_000]);
    let only_cliff = [lake, lake, lake, "~~~~^~~", lake, lake, lake];
    assert_eq!(spawn(only_cliff), [16_000, 12_000]);
    // Border samples lie against the region wall, so they do not count.
    let border = [".......", lake, lake, lake, lake, lake, lake];
    assert_eq!(spawn(border), [12_000, 12_000]);
}

#[test]
fn a_settlement_centre_off_the_terrain_is_rejected() {
    // The terrain is 24 m wide and flooded, with dry ground to move to.
    let lake = "~~~~~~~";
    let mut region = wilderness([lake, "~~.~~~~", lake, lake, lake, lake, lake]).region;
    region.settlement.plaza = Some(Paving {
        centre: PositionMm([12_000, 6_500, 12_000]),
        size_xz_mm: [2_000; 2],
    });
    for off in [i32::MIN, -1, 24_001, i32::MAX] {
        for centre in [[off, 0, 12_000], [12_000, 0, off]] {
            region.settlement.centre = PositionMm(centre);
            let bundle = WorldBundle::new(region.clone()).unwrap();
            let error = Simulation::new(&bundle, 1).err();
            assert_eq!(error, Some("Spawn outside terrain"), "{centre:?}");
        }
    }
}

#[test]
fn restore_rejects_forged_clock_schema_lots_and_bonds() {
    let bundle = bundle();
    assert_eq!(forged(&bundle, |_| {}), Ok(()));
    assert_eq!(
        forged(&bundle, |state| state.schema = 1),
        Err("Unsupported checkpoint schema")
    );
    let invalid = Err("Invalid checkpoint population");
    assert_eq!(forged(&bundle, |state| state.clock.day = 9), invalid);
    assert_eq!(
        forged(&bundle, |state| state.clock.weather = crate::Weather::Storm),
        invalid
    );
    assert_eq!(
        forged(&bundle, |state| state.residents[0].workplace.0[0] += 1),
        invalid
    );
    assert_eq!(
        forged(&bundle, |state| state.residents[0].profile.name.push('!')),
        invalid
    );
    for neighbour in [0, 1] {
        assert_eq!(
            forged(&bundle, |state| {
                let bonds = &mut state.residents[0].routine.neighbours;
                bonds.insert(neighbour, Bond::default());
            }),
            invalid
        );
    }
}

/// Edit a fresh checkpoint as JSON, reseal its digest and restore it.
fn resealed(bundle: &WorldBundle, edit: impl FnOnce(&mut Value)) -> Result<(), &'static str> {
    let sim = Simulation::new(bundle, 1)?;
    let mut state = serde_json::to_value(&sim.state).unwrap();
    edit(&mut state);
    let state: State = serde_json::from_value(state).unwrap();
    let bytes = serde_json::to_vec(&(digest(&state).unwrap(), &state)).unwrap();
    Simulation::restore(bundle, &bytes).map(|_| ())
}

#[test]
fn restore_rejects_stamina_and_dodges_no_run_could_reach() {
    let bundle = bundle();
    let with = |stamina: Value, dodge: Value| {
        resealed(&bundle, |state| {
            state["crafters"][0]["stamina"] = stamina;
            state["crafters"][0]["dodge"] = dodge;
        })
    };
    let stamina = |current: u16, delay: u8| json!({"current": current, "delay": delay});
    let dodge = |x: i16, elapsed: u8| json!({"direction": [x, 0], "elapsed": elapsed});
    for (stamina, dodge) in [
        (stamina(420, 60), dodge(1, 1)),
        (stamina(0, 18), dodge(i16::MIN, 43)),
        (stamina(420, 17), Value::Null),
        (stamina(599, 0), Value::Null),
    ] {
        assert_eq!(with(stamina.clone(), dodge.clone()), Ok(()), "{stamina}");
    }
    for (stamina, dodge) in [
        // Over the cap, waiting while full, and a wait past the delay.
        (stamina(601, 0), Value::Null),
        (stamina(600, 1), Value::Null),
        (stamina(420, 61), Value::Null),
        // Not started, over, aimless, unpaid and out of step with the delay.
        (stamina(420, 60), dodge(1, 0)),
        (stamina(420, 17), dodge(1, 44)),
        (stamina(420, 60), dodge(1, u8::MAX)),
        (stamina(420, 60), dodge(0, 1)),
        (stamina(421, 60), dodge(1, 1)),
        (stamina(420, 59), dodge(1, 1)),
        (stamina(420, 0), dodge(1, 5)),
    ] {
        assert_eq!(
            with(stamina.clone(), dodge.clone()),
            Err("Invalid checkpoint population"),
            "{stamina} {dodge}"
        );
    }
    // No dodge shares a tick with a task.
    assert!(
        resealed(&bundle, |state| {
            let crafter = &mut state["crafters"][0];
            crafter["stamina"] = stamina(420, 60);
            crafter["dodge"] = dodge(1, 1);
            crafter["task"] = json!("Gather");
            crafter["progress"] = json!(1);
        })
        .is_err()
    );
}

/// Every moment of a dodge saved under the 30 Hz counts loads, runs on to its
/// end and saves again.
#[test]
fn restore_brings_a_legacy_dodge_to_the_current_counts() {
    let bundle = bundle();
    for elapsed in 1..22_u8 {
        let mut state = serde_json::to_value(&Simulation::new(&bundle, 1).unwrap().state).unwrap();
        state["crafters"][0]["stamina"] = json!({"current": 240, "delay": 31 - elapsed});
        state["crafters"][0]["dodge"] = json!({"direction": [1, 0], "elapsed": elapsed});
        let state: State = serde_json::from_value(state).unwrap();
        let bytes = serde_json::to_vec(&(digest(&state).unwrap(), &state)).unwrap();
        let mut sim = Simulation::restore(&bundle, &bytes).unwrap();
        let wait = RegionIntent::Move([0; 3]);
        let dodge = RegionIntent::Dodge([1, 0]);
        let mut left = 0;
        while sim.check(0, dodge).is_err() {
            let again = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
            assert_eq!(again.digest().unwrap(), sim.digest().unwrap());
            sim.step(&[wait]).unwrap();
            left += 1;
            assert!(left <= 44, "{elapsed}: the dodge never ends");
        }
        assert_eq!(left, 2 * (22 - u32::from(elapsed)), "{elapsed}");
        assert_eq!(sim.stamina(0).unwrap().current(), 240);
    }
}

/// A long pushback is swept in several pieces within one tick. They must not
/// eat into the ticks a fighter has to jump after leaving a ledge.
#[test]
fn pushback_in_several_pieces_leaves_the_whole_ledge_jump_window() {
    use crate::terrain::COYOTE_TICKS;
    let mut region = bundle().region.clone();
    region.side = 5;
    region.spacing_mm = 8_000;
    region.heights_mm = vec![0; 25];
    region.water_mm = vec![None; 25];
    region.biome_weights = vec![[255, 0, 0, 0]; 25];
    region.settlement.buildings[0].base = PositionMm([20_000, 0, 12_000]);
    region.settlement.buildings[0].size_mm = [4_000, 3_000, 4_000];
    let bundle = WorldBundle::new(region).unwrap();
    let saved = |sim: &Simulation| serde_json::to_value(sim.state.actors[0]).unwrap();
    // More than two sweeps long.
    let far = [0, 0, 3_200];
    let edge = |pushed: bool| {
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        sim.state.actors[0] = serde_json::from_value(json!({
            "position": [21_500, 3_870, 12_000],
            "vertical_qmm": 0,
            "grounded": false,
        }))
        .unwrap();
        while !sim.state.actors[0].grounded() {
            sim.step(&[RegionIntent::Move([0; 3])]).unwrap();
        }
        assert!(sim.actor(0).unwrap().0[1] > 3_000, "not on the roof");
        if pushed {
            // Straight off the roof, with pieces left over in the air.
            let Simulation { terrain, state, .. } = &mut sim;
            melee::apply_pushback(terrain, &mut state.actors[0], [4_000, 0, 0]);
        } else {
            while sim.state.actors[0].grounded() {
                sim.step(&[RegionIntent::Move([40, 0, 0])]).unwrap();
            }
            // Hit in the same tick that walked off.
            let Simulation { terrain, state, .. } = &mut sim;
            melee::apply_pushback(terrain, &mut state.actors[0], far);
        }
        sim
    };
    for pushed in [false, true] {
        for late in 0..=COYOTE_TICKS {
            let mut sim = edge(pushed);
            for passed in 0..late {
                let body = sim.state.actors[0];
                assert!(!body.grounded(), "{body:?}");
                assert_eq!(
                    saved(&sim)["coyote_ticks"],
                    COYOTE_TICKS - passed,
                    "{pushed}"
                );
                sim.step(&[RegionIntent::Move([0; 3])]).unwrap();
                // Another multi-piece hit on every tick of the fall.
                let back = if passed % 2 == 0 { -1 } else { 1 };
                let Simulation { terrain, state, .. } = &mut sim;
                melee::apply_pushback(terrain, &mut state.actors[0], far.map(|v| v * back));
            }
            sim.step(&[RegionIntent::Move([0, 60, 0])]).unwrap();
            let rising = saved(&sim)["vertical_qmm"].as_i64().unwrap() > 0;
            assert_eq!(rising, late < COYOTE_TICKS, "{pushed}, {late} ticks late");
        }
    }
}

#[test]
fn restore_rejects_a_dodge_erased_before_its_recovery_ends() {
    let bundle = bundle();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.step(&[RegionIntent::Dodge([1, 0])]).unwrap();
    let erased = |sim: &Simulation| {
        let stamina = serde_json::to_value(sim.stamina(0).unwrap()).unwrap();
        resealed(&bundle, |state| {
            state["crafters"][0]["stamina"] = stamina;
            state["crafters"][0]["dodge"] = Value::Null;
        })
    };
    let stamina = sim.stamina(0).unwrap();
    assert_eq!((stamina.current(), stamina.regen_delay()), (420, 60));
    let mut refused = 0;
    while sim.dodge(0).is_some() {
        assert_eq!(erased(&sim), Err("Invalid checkpoint population"));
        sim.step(&[]).unwrap();
        refused += 1;
    }
    assert_eq!(refused, 43);
    // The first tick after a real recovery holds the longest legal delay.
    assert_eq!(sim.stamina(0).unwrap().regen_delay(), 17);
    assert_eq!(erased(&sim), Ok(()));
    Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
}

#[test]
fn restore_rejects_unsupported_grounded_bodies_and_needs_above_the_cap() {
    let bundle = bundle();
    let invalid = Err("Invalid checkpoint population");
    assert_eq!(resealed(&bundle, |_| {}), Ok(()));
    let lift = |body: &mut Value, grounded: bool| {
        let y = body["position"][1].as_i64().unwrap();
        body["position"][1] = json!(y + 1_000);
        body["grounded"] = json!(grounded);
    };
    // A body one metre up is falling. It cannot claim support there.
    assert_eq!(
        resealed(&bundle, |s| lift(&mut s["actors"][0], false)),
        Ok(())
    );
    assert_eq!(
        resealed(&bundle, |s| lift(&mut s["actors"][0], true)),
        invalid
    );
    assert_eq!(
        resealed(&bundle, |s| lift(&mut s["residents"][0]["body"], true)),
        invalid
    );
    // Switching the grounded bit off must not allow a body below the floor.
    assert_eq!(
        resealed(&bundle, |s| {
            let body = &mut s["actors"][0];
            body["position"][1] = json!(-500);
            body["grounded"] = json!(false);
        }),
        invalid
    );
    // A supported body has no vertical speed.
    assert_eq!(
        resealed(&bundle, |s| s["actors"][0]["vertical_qmm"] = json!(-11)),
        invalid
    );
    let needs = |value: u16| {
        resealed(&bundle, |s| {
            s["residents"][0]["routine"]["needs"][0] = json!(value)
        })
    };
    assert_eq!(needs(12), Ok(()));
    assert_eq!(needs(13), invalid);
    assert_eq!(needs(u16::MAX), invalid);
}

#[test]
fn plazas_and_lots_outside_the_terrain_are_rejected() {
    let build = |plaza: Option<[i32; 3]>, base: [i32; 3]| {
        let mut region = bundle().region;
        region.settlement.plaza = plaza.map(|centre| Paving {
            centre: PositionMm(centre),
            size_xz_mm: [2_000; 2],
        });
        region.settlement.buildings[0].base = PositionMm(base);
        Simulation::new(&WorldBundle::new(region).unwrap(), 0).map(|_| ())
    };
    let home = [4_000, 0, 4_000];
    // The terrain is 8 m wide.
    assert_eq!(build(Some([8_000, 0, 0]), home), Ok(()));
    for centre in [
        [8_001, 0, 4_000],
        [4_000, 0, -1],
        [i32::MAX, 0, 4_000],
        [4_000, 0, i32::MIN],
    ] {
        assert_eq!(build(Some(centre), home), Err("Plaza outside terrain"));
    }
    for base in [[i32::MAX, 0, 4_000], [4_000, 0, i32::MIN]] {
        assert_eq!(build(None, base), Err("Lot outside terrain"));
    }
}

#[test]
fn residents_walk_the_same_distance_every_second() {
    let rate = u64::from(TICKS_PER_SECOND);
    for start in [0, 1, 59, 60, u64::MAX - rate] {
        let strides: Vec<i32> = (start..start + rate).map(stride_mm).collect();
        assert_eq!(strides.iter().sum::<i32>(), WALK_MM_PER_SECOND as i32);
        assert!(strides.iter().all(|s| (37..=38).contains(s)), "{strides:?}");
    }
}

#[test]
fn remembered_steps_and_routes_change_nothing() {
    let bundle = bundle();
    let [mut kept, mut forgetful] = [(); 2].map(|()| Simulation::new(&bundle, 0).unwrap());
    let day = crate::DAY_SECONDS * u64::from(TICKS_PER_SECOND);
    for tick in 1..=3 * day {
        kept.step(&[]).unwrap();
        forgetful.trail = Trail::default();
        forgetful.routes.fill_with(RouteMemo::default);
        forgetful.step(&[]).unwrap();
        if tick.is_multiple_of(600) {
            assert_eq!(kept.digest().unwrap(), forgetful.digest().unwrap());
        }
    }
    // By now the resident does repeat steps: false memories lead astray.
    kept.trail.mislead();
    assert!((0..day).any(|_| {
        kept.step(&[]).unwrap();
        forgetful.step(&[]).unwrap();
        kept.residents()[0].body != forgetful.residents()[0].body
    }));
}

#[test]
fn checkpoints_from_older_schemas_are_rejected() {
    assert_eq!(CHECKPOINT_SCHEMA, 5);
    for schema in [2, 3, 4, 6] {
        assert_eq!(
            forged(&bundle(), |state| state.schema = schema),
            Err("Unsupported checkpoint schema")
        );
    }
    // A schema 3 state has no crafters or resident skills and does not parse.
    let sim = Simulation::new(&bundle(), 1).unwrap();
    let mut state = serde_json::to_value(&sim.state).unwrap();
    state["schema"] = json!(3);
    state.as_object_mut().unwrap().remove("crafters");
    let bytes = serde_json::to_vec(&("", &state)).unwrap();
    assert!(Simulation::restore(&bundle(), &bytes).is_err());
    // A schema 4 state has no settlement events, hearsay or boundaries.
    let mut state = serde_json::to_value(&sim.state).unwrap();
    state["schema"] = json!(4);
    state.as_object_mut().unwrap().remove("events");
    let bytes = serde_json::to_vec(&("", &state)).unwrap();
    assert!(Simulation::restore(&bundle(), &bytes).is_err());
}

#[test]
fn dormant_catch_up_never_rewinds_and_handles_the_last_second() {
    let mut sim = Simulation::new(&bundle(), 0).unwrap();
    let rate = u64::from(TICKS_PER_SECOND);
    let last_second = u64::MAX / rate * rate;
    sim.state.tick = last_second - 1;
    sim.state.clock = WorldClock::at(sim.region.seed, sim.tick());
    sim.fast_forward(u64::MAX);
    assert_eq!(sim.clock(), WorldClock::at(sim.region.seed, u64::MAX));
    assert_eq!(sim.tick(), u64::MAX);
    let digest = sim.digest().unwrap();
    sim.fast_forward(0);
    sim.fast_forward(u64::MAX);
    assert_eq!(sim.next_tick(), Err("Simulation clock exhausted"));
    assert_eq!(sim.step(&[]), Err("Simulation clock exhausted"));
    assert_eq!(digest, sim.digest().unwrap());
}

#[test]
fn extreme_material_queries_clamp_to_the_nearest_sample() {
    let mut region = bundle().region;
    region.biome_weights[2] = [0, 255, 0, 0];
    region.biome_weights[6] = [0, 0, 255, 0];
    let sim = Simulation::new(&WorldBundle::new(region).unwrap(), 1).unwrap();
    assert_eq!(
        sim.material(PositionMm([i32::MAX, 0, i32::MIN])),
        ItemKind::Clay
    );
    assert_eq!(
        sim.material(PositionMm([i32::MIN, 0, i32::MAX])),
        ItemKind::Ore
    );
}

#[test]
fn resealed_stalls_reject_invalid_origin_duplicates_and_overstock() {
    let bundle = bundle();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.fast_forward(crate::DAY_SECONDS * u64::from(TICKS_PER_SECOND));
    let piece = sim.market()[0];
    let mut state = serde_json::to_value(&sim.state).unwrap();
    let mut check = |stock: Vec<Item>| {
        state["market"] = json!(stock);
        let parsed: State = serde_json::from_value(state.clone()).unwrap();
        let bytes = serde_json::to_vec(&(digest(&parsed).unwrap(), parsed)).unwrap();
        Simulation::restore(&bundle, &bytes).map(|_| ())
    };
    assert_eq!(check(vec![piece]), Ok(()));
    let invalid = Err("Invalid checkpoint population");
    assert_eq!(check(vec![piece, piece]), invalid);
    assert_eq!(check(vec![Item::raw(ItemKind::Clay)]), invalid);
    let mut wrong = piece;
    wrong.kind = ItemKind::Blade;
    assert_eq!(check(vec![wrong]), invalid);
    wrong = piece;
    let mut lot = ListingId::of(piece).unwrap().maker;
    lot.slot = 255;
    wrong.provenance.as_mut().unwrap().maker_id = crate::Maker::Resident(lot);
    assert_eq!(check(vec![wrong]), invalid);
    let mut pots = |count: usize| {
        let stock = (1..=count).map(|i| {
            let mut item = piece;
            item.provenance.as_mut().unwrap().tick_crafted = i as u64 * u64::from(TICKS_PER_SECOND);
            item
        });
        check(stock.collect())
    };
    // Eight of one kind was also the most any stall held at the older limit.
    assert_eq!(pots(crate::SLOTS_PER_KIND), Ok(()));
    assert_eq!(pots(crate::SLOTS_PER_KIND + 1), invalid);
    assert_eq!(pots(crate::MARKET_CAPACITY + 1), invalid);
}

#[test]
fn region_rejects_two_owners_of_one_resident_piece() {
    let bundle = bundle();
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    sim.fast_forward(crate::DAY_SECONDS * u64::from(TICKS_PER_SECOND));
    for _ in 0..BUY_COST as u32 * TICKS_PER_SECOND {
        sim.step(&[RegionIntent::Gather]).unwrap();
    }
    let listing = ListingId::of(sim.market()[0]).unwrap();
    sim.step(&[RegionIntent::Buy {
        payment: [0, 1, 2],
        listing,
    }])
    .unwrap();
    Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
    sim.state.crafters[1] = sim.state.crafters[0].clone();
    assert_eq!(
        Simulation::restore(&bundle, &sim.save().unwrap()).err(),
        Some("Invalid checkpoint population")
    );
}

#[test]
fn impossible_tasks_cannot_resume_from_a_checkpoint() {
    assert_eq!(
        resealed(&bundle(), |s| {
            let crafter = &mut s["crafters"][0];
            crafter["task"] = json!("Gather");
            crafter["progress"] = json!(1);
            crafter["inventory"]["items"] = json!(vec![
                crate::Item::raw(ItemKind::Clay);
                crate::INVENTORY_SLOTS
            ]);
        }),
        Err("Invalid checkpoint population")
    );
    for kind in ["Reed", "Pot"] {
        assert_eq!(
            resealed(&bundle(), |s| {
                s["crafters"][0]["task"] = json!({"Craft": kind});
                s["crafters"][0]["progress"] = json!(1);
            }),
            Err("Invalid checkpoint population")
        );
    }
}

#[test]
fn restore_rejects_forged_inventories_skills_tasks_and_bodies_in_walls() {
    let bundle = bundle();
    let invalid = Err("Invalid checkpoint population");
    assert_eq!(resealed(&bundle, |s| s["crafters"] = json!([])), invalid);
    assert_eq!(
        resealed(&bundle, |s| s["crafters"][0]["boosts"] =
            json!({"gathers":4,"crafts":0})),
        invalid
    );
    assert_eq!(
        resealed(&bundle, |s| s["crafters"][0]["streak"] = json!(["Pot", 5])),
        invalid
    );
    assert_eq!(
        resealed(&bundle, |s| s["residents"][0]["routine"]["filled_day"] =
            json!(1)),
        invalid
    );
    // Progress without a task, and a task already past its last tick.
    assert_eq!(
        resealed(&bundle, |s| s["crafters"][0]["progress"] = json!(1)),
        invalid
    );
    let task = |progress: u16| {
        resealed(&bundle, |s| {
            s["crafters"][0]["task"] = json!("Gather");
            s["crafters"][0]["progress"] = json!(progress);
        })
    };
    assert_eq!(task(59), Ok(()));
    assert_eq!(task(60), invalid);
    // An item made by an actor who does not exist, or made in the future.
    let made = |maker_id: usize, tick_crafted: u64, quality: u8| {
        resealed(&bundle, |s| {
            s["crafters"][0]["inventory"]["items"] = json!([{
                "kind": "Pot",
                "provenance": {
                    "maker_id": maker_id,
                    "tick_crafted": tick_crafted,
                    "quality": quality,
                    "skill_level": 0,
                },
            }]);
        })
    };
    assert_eq!(made(0, 0, 30), Ok(()));
    assert_eq!(made(1, 0, 30), invalid);
    assert_eq!(made(0, 1, 30), invalid);
    assert_eq!(made(0, 0, 99), invalid);
    // The house is one metre wide and centred on the settlement.
    let inside = |body: &mut Value| body["position"] = json!([4_000, 850, 4_000]);
    assert_eq!(resealed(&bundle, |s| inside(&mut s["actors"][0])), invalid);
    assert_eq!(
        resealed(&bundle, |s| inside(&mut s["residents"][0]["body"])),
        invalid
    );
}

#[test]
fn a_shortage_sends_the_same_resident_gathering_more() {
    use crate::{WEATHER_PERIOD_SECONDS, Weather};
    let rate = u64::from(TICKS_PER_SECOND);
    let weather =
        |seed, period: u64| WorldClock::at(seed, period * WEATHER_PERIOD_SECONDS * rate).weather;
    // One storm, on the first morning.
    let seed = (0..10_000)
        .find(|&seed| {
            (0..6).all(|period| (weather(seed, period) == Weather::Storm) == (period == 2))
        })
        .unwrap();
    let bundle = seeded(seed);
    let mut short = Simulation::new(&bundle, 0).unwrap();
    while short.local_event().is_none() {
        assert_eq!(short.shortage(), 0);
        short.step(&[]).unwrap();
    }
    // It begins the second the storm passes.
    assert_eq!(short.tick(), 3 * WEATHER_PERIOD_SECONDS * rate);
    assert_eq!(short.local_event(), Some(LocalEvent::SupplyShortage));
    assert_eq!(short.shortage(), crate::SHORTAGE_PER_RESIDENT);
    // The same settlement at the same instant, without the shortage.
    let mut stocked = Simulation::restore(&bundle, &short.save().unwrap()).unwrap();
    stocked.state.events = LocalEvents::default();
    let mut stocked = Simulation::restore(&bundle, &stocked.save().unwrap()).unwrap();
    let routine = |sim: &Simulation| sim.state.residents[0].routine.clone();
    assert_eq!(routine(&short), routine(&stocked));
    let gathers = |sim: &Simulation| routine(sim).completed[Goal::Gather as usize];
    let before = gathers(&short);
    let mut seconds = [0, 0];
    while short.local_event().is_some() {
        short.step(&[]).unwrap();
        stocked.step(&[]).unwrap();
        assert_eq!(stocked.local_event(), None);
        if short.tick().is_multiple_of(rate) {
            seconds[0] += u32::from(routine(&short).goal == Goal::Gather);
            seconds[1] += u32::from(routine(&stocked).goal == Goal::Gather);
        }
    }
    // The resident turned to gathering, met the need and remembers doing it.
    assert!(seconds[0] > seconds[1], "{seconds:?}");
    assert_eq!(
        gathers(&short) - before,
        u32::from(crate::SHORTAGE_PER_RESIDENT)
    );
    assert!(gathers(&short) > gathers(&stocked));
    let relieved = |sim: &Simulation| {
        routine(sim)
            .episodes
            .iter()
            .any(|episode| episode.event == Event::RelievedShortage)
    };
    assert!(relieved(&short) && !relieved(&stocked));
    assert_eq!(short.shortage(), 0);
}

#[test]
fn resealed_commission_receipts_require_actor_work_in_memories_and_hearsay() {
    let bundle = elnath_worldgen::generate(RegionId {
        seed: 8,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    let tick = crate::DAY_SECONDS * u64::from(TICKS_PER_SECOND);
    sim.fast_forward(tick);
    let listing = ListingId::of(sim.market()[0]).unwrap();
    let piece = sim.state.market.take(listing).unwrap();
    let mut actor_piece = piece;
    actor_piece.provenance.as_mut().unwrap().maker_id = crate::Maker::Actor(0);

    // Keep an authentic resident gift in every save. Only change the maker
    // on the commission receipt, and reseal the digest on each attempt.
    let check = |sim: &Simulation| Simulation::restore(&bundle, &sim.save().unwrap()).err();
    let invalid = Some("Invalid checkpoint population");
    let clock = sim.state.clock;
    let witness = &mut sim.state.residents[0].routine;
    witness.receive(0, piece, tick, &clock, None);
    witness.fill(0, actor_piece, &clock);
    let receipt = *witness.episodes.last().unwrap();
    let forged = crate::Episode {
        event: Event::FilledCommission {
            from: 0,
            item: piece,
        },
        ..receipt
    };
    assert_eq!(check(&sim), None);
    *sim.state.residents[0].routine.episodes.last_mut().unwrap() = forged;
    assert_eq!(check(&sim), invalid);

    *sim.state.residents[0].routine.episodes.last_mut().unwrap() = receipt;
    let listener = &mut sim.state.residents[1].routine;
    listener.heard = vec![crate::HeardFrom {
        teller: 0,
        witness: 0,
        hops: 1,
        heard: tick,
        episode: receipt,
    }];
    assert_eq!(check(&sim), None);
    sim.state.residents[1].routine.heard[0].episode = forged;
    assert_eq!(check(&sim), invalid);
}

#[test]
fn restore_rejects_forged_events_and_hearsay() {
    let bundle = bundle();
    let invalid = Err("Invalid checkpoint population");
    let events = |edit: fn(&mut Value)| resealed(&bundle, |s| edit(&mut s["events"]));
    // A shortage has an end, and a gathering needs a fair dusk without one.
    assert_eq!(events(|e| e["shortage"] = json!(2)), invalid);
    assert_eq!(events(|e| e["shortage_until"] = json!(9)), invalid);
    assert_eq!(events(|e| e["storm_seconds"] = json!(1)), invalid);
    assert_eq!(events(|e| e["gathering"] = json!(true)), invalid);
    let shortage = |until: u64| {
        forged(&bundle, |state| {
            let mut events = serde_json::to_value(&state.events).unwrap();
            events["shortage"] = json!(2);
            events["shortage_until"] = json!(until);
            state.events = serde_json::from_value(events).unwrap();
        })
    };
    // Saved one second in: over already, running, and longer than any shortage lasts.
    assert_eq!(shortage(1), invalid);
    assert_eq!(shortage(2), Ok(()));
    assert_eq!(shortage(1 + crate::SHORTAGE_SECONDS), Ok(()));
    assert_eq!(shortage(2 + crate::SHORTAGE_SECONDS), invalid);
    // The only resident has nobody to hear anything from.
    for (teller, witness) in [(0, 0), (1, 1)] {
        assert_eq!(
            forged(&bundle, |state| {
                let clock = state.clock;
                state.residents[0].routine.heard.push(crate::HeardFrom {
                    teller,
                    witness,
                    hops: 1,
                    heard: 0,
                    episode: crate::Episode {
                        day: clock.day,
                        time: clock.time,
                        weather: clock.weather,
                        event: Event::ShelteredFromStorm,
                    },
                });
            }),
            invalid
        );
    }
}

#[test]
fn nobody_spawns_inside_a_building() {
    let sim = Simulation::new(&bundle(), 2).unwrap();
    let obstacles = &sim.terrain.obstacles;
    for position in [0, 1].map(|slot| sim.actor(slot).unwrap()) {
        assert!(!obstacles.embeds(position), "{position:?}");
        // The settlement centre is the house. Players start at its door.
        assert_eq!(xz(position), [4_000, 4_950]);
    }
    let resident = &sim.state.residents[0];
    assert!(!obstacles.embeds(resident.position()));
    assert_eq!(sim.doorstep(0), Some([4_000, 4_950]));
    assert_eq!(sim.bench(0), Some([5_500, 4_000]));
    assert_eq!(sim.whereabouts(0), Some(Whereabouts::Home));
}

#[test]
fn unknown_lots_are_rejected() {
    let mut region = bundle().region;
    region.settlement.buildings[0].resident.workplace.slot = 7;
    assert_eq!(
        Simulation::new(&WorldBundle::new(region).unwrap(), 0).err(),
        Some("Resident home or workplace is not a settlement lot")
    );
}

#[test]
fn a_save_from_before_the_cap_loads_with_full_stores_and_round_trips() {
    let bundle = bundle();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.step(&[]).unwrap();
    sim.state.residents[0].routine.supplies = 200;
    let old = sim.save().unwrap();
    let mut loaded = Simulation::restore(&bundle, &old).unwrap();
    assert_eq!(
        loaded.residents()[0].routine.supplies,
        MAX_RESIDENT_SUPPLIES
    );
    // Only the store changed.
    sim.state.residents[0].routine.supplies = MAX_RESIDENT_SUPPLIES;
    assert_eq!(loaded.save().unwrap(), sim.save().unwrap());
    let mut again = Simulation::restore(&bundle, &loaded.save().unwrap()).unwrap();
    for _ in 0..2 * TICKS_PER_SECOND {
        loaded.step(&[]).unwrap();
        again.step(&[]).unwrap();
    }
    assert_eq!(loaded.save().unwrap(), again.save().unwrap());
}

#[test]
fn legacy_checkpoint_with_over_cap_known_players_migrates_deterministically() {
    use crate::{Relationship, routine::MAX_KNOWN_PLAYERS};

    let bundle = bundle();
    let total_actors = MAX_KNOWN_PLAYERS + 10; // 74 players
    let mut sim = Simulation::new(&bundle, total_actors).unwrap();
    for _ in 0..2 * TICKS_PER_SECOND {
        sim.step(&[]).unwrap();
    }
    let tick = sim.tick();
    assert!(tick >= 100);

    // Build a pre-cap legacy checkpoint with 72 valid relationships where
    // actor 0 is actively attended (`responding_to = Some(0)`) with the oldest
    // `last_seen = 1`, actors 1..=10 share `last_seen = 5`, and actors 11..=71
    // have newer `last_seen`.
    {
        let known = |last_seen| {
            let mut rel = Relationship::default();
            rel.greetings = 1;
            rel.last_seen = last_seen;
            rel
        };
        let routine = &mut sim.state.residents[0].routine;
        routine.people.clear();
        routine.people.insert(0, known(1));
        for actor in 1..=10 {
            routine.people.insert(actor, known(5));
        }
        for actor in 11..72 {
            routine.people.insert(actor, known(10 + actor as u64));
        }
        routine.responding_to = Some(0);
        assert_eq!(routine.people.len(), 72);
    }

    let legacy_bytes = sim.save().unwrap();
    let mut restored_a = Simulation::restore(&bundle, &legacy_bytes).unwrap();
    let mut restored_b = Simulation::restore(&bundle, &legacy_bytes).unwrap();

    // Deterministic migration trims 72 -> 64 while preserving responding_to (actor 0).
    let people = &restored_a.residents()[0].routine.people;
    assert_eq!(people.len(), MAX_KNOWN_PLAYERS);
    assert_eq!(restored_a.residents()[0].routine.responding_to, Some(0));
    assert!(people.contains_key(&0));
    // Among the 10 tied oldest non-attended actors (1..=10), the lowest 8 slots
    // (1..=8) are evicted deterministically, keeping 0 and 9..=71.
    for evicted in 1..=8 {
        assert!(!people.contains_key(&evicted), "expected {evicted} evicted");
    }
    for retained in 9..72 {
        assert!(
            people.contains_key(&retained),
            "expected {retained} retained"
        );
    }

    // Restored checkpoints agree byte-for-byte and round-trip cleanly.
    let migrated_bytes = restored_a.save().unwrap();
    assert_eq!(migrated_bytes, restored_b.save().unwrap());
    let mut again = Simulation::restore(&bundle, &migrated_bytes).unwrap();
    for _ in 0..TICKS_PER_SECOND {
        restored_a.step(&[]).unwrap();
        restored_b.step(&[]).unwrap();
        again.step(&[]).unwrap();
    }
    assert_eq!(restored_a.save().unwrap(), again.save().unwrap());
    assert_eq!(restored_a.save().unwrap(), restored_b.save().unwrap());

    // An over-cap checkpoint containing a forged/invalid entry (even one that
    // would be evicted) MUST still be rejected before trimming.
    sim.state.residents[0]
        .routine
        .people
        .get_mut(&1)
        .unwrap()
        .trust = crate::MAX_TRUST + 1;
    let forged_bytes = sim.save().unwrap();
    assert_eq!(
        Simulation::restore(&bundle, &forged_bytes).err(),
        Some("Invalid checkpoint population")
    );
}

#[test]
fn a_stepped_midnight_and_a_skipped_one_spoil_the_same_stores() {
    let bundle = bundle();
    for day in 1..=3 {
        let mut stepped = Simulation::new(&bundle, 0).unwrap();
        stepped.fast_forward(day * DAY_TICKS - 1);
        stepped.state.residents[0].routine.supplies = MAX_RESIDENT_SUPPLIES;
        let saved = stepped.save().unwrap();
        let mut skipped = Simulation::restore(&bundle, &saved).unwrap();
        stepped.step(&[]).unwrap();
        skipped.fast_forward(day * DAY_TICKS);
        let store = |sim: &Simulation| sim.residents()[0].routine.supplies;
        assert_eq!(store(&stepped), store(&skipped), "day {day}");
        // One session may also have used a supply in that second.
        assert!((55..=56).contains(&store(&stepped)), "day {day}");
        // Nothing more spoils until the next midnight.
        let before = store(&stepped);
        stepped.step(&[]).unwrap();
        assert_eq!(store(&stepped), before);
    }
}

#[test]
fn gate_0b_one_shot_intents_classify_validate_and_return_not_yet_implemented() {
    let mut sim = Simulation::new(&bundle(), 2).unwrap();
    let before = sim.digest().unwrap();

    // Continuous intents vs one-shot intents.
    for continuous in [
        RegionIntent::Move([75, 0, 0]),
        RegionIntent::Gather,
        RegionIntent::Craft(ItemKind::Pot),
        RegionIntent::Barter {
            payment: [0, 1],
            wanted: ItemKind::Clay,
        },
    ] {
        assert_eq!(continuous.cadence(), IntentCadence::Continuous);
        assert!(!continuous.is_one_shot());
    }

    let stubbed_valid = [
        RegionIntent::UseSkill {
            skill: crate::PRIMITIVE_LIGHT_STRIKE,
            target: None,
            aim: [1, 0],
        },
        RegionIntent::UseSkill {
            skill: crate::PRIMITIVE_HAIR_STYLE,
            target: Some(Target::Actor(1)),
            aim: [0, 0],
        },
        RegionIntent::CraftAction {
            recipe: crate::RECIPE_BLADE,
            step: CraftStep::Start,
            option: crate::craft_session::StepOption::None,
            catalyst: crate::craft_session::Catalyst::None,
        },
        RegionIntent::AdvanceClass {
            class: crate::CLASS_VANGUARD,
            confirm: false,
        },
        RegionIntent::SetFocus {
            slot: 0,
            discipline: Some(crate::DISCIPLINE_HAIRSTYLING),
        },
        RegionIntent::SetFocus {
            slot: 1,
            discipline: None,
        },
        RegionIntent::DuelAccept {
            challenger: 1,
            duel_id: 7,
        },
        RegionIntent::TogglePvp { enabled: true },
    ];
    for intent in stubbed_valid {
        assert_eq!(intent.cadence(), IntentCadence::OneShot);
        assert!(intent.is_one_shot());
        assert_eq!(sim.check(0, intent), Err(NOT_YET_IMPLEMENTED), "{intent:?}");
        assert_eq!(sim.step(&[intent]), Err(NOT_YET_IMPLEMENTED), "{intent:?}");
    }
    assert_eq!(sim.tick(), 0);
    assert_eq!(sim.digest().unwrap(), before);

    // Invalid payloads are rejected with specific validation errors.
    let invalid_cases = [
        (
            RegionIntent::UseSkill {
                skill: SkillPrimitiveId(999),
                target: None,
                aim: [1, 0],
            },
            "Unknown skill primitive",
        ),
        (
            RegionIntent::UseSkill {
                skill: crate::PRIMITIVE_LIGHT_STRIKE,
                target: None,
                aim: [0, 0],
            },
            "Skill aim needs a direction",
        ),
        (
            RegionIntent::UseSkill {
                skill: crate::PRIMITIVE_LIGHT_STRIKE,
                target: Some(Target::Actor(9)),
                aim: [1, 0],
            },
            "Unknown target",
        ),
        (
            RegionIntent::CraftAction {
                recipe: RecipeId(999),
                step: CraftStep::Work,
                option: crate::craft_session::StepOption::None,
                catalyst: crate::craft_session::Catalyst::None,
            },
            "Unknown recipe",
        ),
        (
            RegionIntent::AdvanceClass {
                class: ClassId(999),
                confirm: false,
            },
            "Unknown class",
        ),
        (
            RegionIntent::SetFocus {
                slot: 0,
                discipline: Some(DisciplineId(999)),
            },
            "Unknown discipline",
        ),
        (
            RegionIntent::SetFocus {
                slot: 3,
                discipline: None,
            },
            "Focus slot out of range",
        ),
        (
            RegionIntent::DuelAccept {
                challenger: 0,
                duel_id: 1,
            },
            "Invalid duel challenger",
        ),
        (
            RegionIntent::DuelAccept {
                challenger: 1,
                duel_id: 0,
            },
            "Invalid duel id",
        ),
    ];
    for (intent, expected) in invalid_cases {
        assert_eq!(sim.check(0, intent), Err(expected), "{intent:?}");
    }
}

#[test]
fn checkpoint_pins_rules_digest_and_rejects_mismatched_rulesets() {
    let b = bundle();
    let sim = Simulation::new(&b, 1).unwrap();
    assert_eq!(sim.rules_digest(), elnath_core::builtin_rules_digest());
    let saved = sim.save().unwrap();
    assert!(
        !std::str::from_utf8(&saved)
            .unwrap()
            .contains("rules_digest")
    );

    // Tampered rules_digest is cleanly rejected even with a valid outer seal.
    assert_eq!(
        resealed(&b, |state| {
            state["rules_digest"] = json!("0".repeat(64));
        }),
        Err("Rules digest mismatch")
    );
    // Explicit matching rules_digest is accepted.
    let builtin_hex = elnath_core::rules_digest_hex(&elnath_core::builtin_rules_digest());
    assert_eq!(
        resealed(&b, |state| {
            state["rules_digest"] = json!(builtin_hex);
        }),
        Ok(())
    );
}

mod economy_invariants;
mod spawn_cache;
mod stall_turnover;
