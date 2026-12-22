//! Solid buildings, gathering, crafting, gifting and skills in the 60 Hz region simulation.
use RegionIntent::*;
use elnath_sim::*;

const SECOND: u64 = TICKS_PER_SECOND as u64;
const DAY_TICKS: u64 = DAY_SECONDS * SECOND;
/// A capsule touches a wall with its centre 310 mm away.
const WALL_CONTACT_MM: i32 = 310;
const COTTAGE: [i32; 2] = [12_000, 12_000];
const FORGE: [i32; 2] = [22_000, 12_000];
const COTTAGE_HALF: [i32; 2] = [2_500, 3_000];
const FORGE_HALF: [i32; 2] = [3_000, 3_000];
/// South of the cottage wall: clay underfoot, the cottage within reach.
const CLAY_PIT: [i32; 2] = [11_000, 15_450];
/// One and a half metres east of the clay: reeds, the cottage still within reach.
const REED_BED: [i32; 2] = [12_500, 15_450];
/// South of the forge wall: ore underfoot, the forge within reach.
const ORE_SEAM: [i32; 2] = [21_000, 15_450];

/// A cottage and a forge five metres apart on flat ground 32 m wide. Reeds grow
/// west of 4 m and from 12 m to 20 m, clay lies between and ore east of 20 m.
fn hamlet() -> WorldBundle {
    let id = RegionId {
        seed: 3,
        x: 0,
        z: 0,
    };
    village(id).unwrap()
}

fn village(id: RegionId) -> Result<WorldBundle, serde_json::Error> {
    let lot = |slot| LotId { region: id, slot };
    let resident = |slot: u8, name: &str, personality, background| elnath_core::Resident {
        npc: Npc {
            id: NpcId::Resident(lot(slot)),
            personality,
            background,
            motivation: Motivation::TeachAnApprentice,
            memories: vec![Memory::Settled(lot(slot))],
        },
        name: name.to_string(),
        secondary_trait: Personality::Curious,
        history: format!("{name} came over the pass."),
        daily_drive: format!("{name} keeps the kiln warm."),
        home: lot(slot),
        workplace: lot(slot),
    };
    let building = |slot: u8, kind, [x, z]: [i32; 2], [hx, hz]: [i32; 2], resident| Building {
        id: lot(slot),
        base: PositionMm([x, 0, z]),
        kind,
        size_mm: [2 * hx as u32, 3_000, 2 * hz as u32],
        layers: Vec::new(),
        resident,
    };
    let (grass, dirt, rock) = ([255, 0, 0, 0], [0, 255, 0, 0], [0, 0, 255, 0]);
    let row = [grass, dirt, grass, rock, rock];
    WorldBundle::new(Region {
        schema: 2,
        generator: 2,
        id,
        side: 5,
        spacing_mm: 8_000,
        water_mm: vec![None; 25],
        heights_mm: vec![0; 25],
        biome_weights: (0..5).flat_map(|_| row).collect(),
        scatter: Vec::new(),
        settlement: Settlement {
            // Under the cottage roof: players start at the nearest open ground.
            centre: PositionMm([COTTAGE[0], 0, COTTAGE[1]]),
            plaza: None,
            roads: Vec::new(),
            buildings: vec![
                building(
                    0,
                    BuildingKind::Cottage,
                    COTTAGE,
                    COTTAGE_HALF,
                    resident(0, "Ren", Personality::Patient, Background::RiverPotter),
                ),
                building(
                    1,
                    BuildingKind::Forge,
                    FORGE,
                    FORGE_HALF,
                    resident(1, "Mio", Personality::Sociable, Background::TravellingSmith),
                ),
            ],
        },
    })
}

fn potter() -> NpcId {
    hamlet().region.settlement.buildings[0].resident.id
}

/// Millimetres between a point and the nearest wall of either building. Zero inside.
fn wall_gap([x, _, z]: [i32; 3]) -> i64 {
    let gap = |[cx, cz]: [i32; 2], [hx, hz]: [i32; 2]| {
        let dx = i64::from(((x - cx).abs() - hx).max(0));
        let dz = i64::from(((z - cz).abs() - hz).max(0));
        (dx * dx + dz * dz).isqrt()
    };
    gap(COTTAGE, COTTAGE_HALF).min(gap(FORGE, FORGE_HALF))
}

fn at(sim: &Simulation) -> [i32; 3] {
    sim.actor(0).unwrap().0
}

/// One full-speed step of actor 0 toward a point. `None` once within 40 mm.
fn toward(sim: &Simulation, [x, z]: [i32; 2]) -> Option<RegionIntent> {
    let [px, _, pz] = at(sim);
    let (dx, dz) = (i64::from(x - px), i64::from(z - pz));
    // Rounded up, so the step never exceeds one tick of movement.
    let distance = (dx * dx + dz * dz).isqrt() + 1;
    (distance > 40).then(|| {
        let stride = distance.min(i64::from(MM_PER_TICK));
        Move([
            (dx * stride / distance) as i16,
            0,
            (dz * stride / distance) as i16,
        ])
    })
}

/// Walk actor 0 in a straight line to each point in turn.
fn walk(sim: &mut Simulation, route: &[[i32; 2]]) {
    for &point in route {
        let mut ticks = 0;
        while let Some(step) = toward(sim, point) {
            sim.step(&[step]).unwrap();
            ticks += 1;
            assert!(
                ticks < 20 * SECOND,
                "stuck at {:?} on the way to {point:?}",
                at(sim)
            );
        }
    }
}

/// Hold one intent until its task completes.
fn hold(sim: &mut Simulation, intent: RegionIntent, task: Task) {
    for _ in 0..sim.task_ticks(0, task).unwrap() {
        sim.step(&[intent]).unwrap();
    }
    assert_eq!(sim.task(0), None);
}

fn gather(sim: &mut Simulation, spot: [i32; 2]) {
    walk(sim, &[spot]);
    hold(sim, Gather, Task::Gather);
}

/// Gather clay and reeds beside the cottage and fire one pot there.
fn make_pot(sim: &mut Simulation) -> Item {
    gather(sim, CLAY_PIT);
    gather(sim, REED_BED);
    hold(sim, Craft(ItemKind::Pot), Task::Craft(ItemKind::Pot));
    *sim.inventory(0).unwrap().items().last().unwrap()
}

/// From the player spawn east of the cottage to the clay south of it.
fn go_to_the_clay(sim: &mut Simulation) {
    walk(sim, &[[14_950, 15_450], CLAY_PIT]);
}

/// Follow a resident until they are within reach. They walk half as fast.
fn catch(sim: &mut Simulation, id: NpcId) {
    let slot = sim.slot(id).unwrap();
    for _ in 0..60 * SECOND {
        let [x, _, z] = sim.residents()[slot].position().0;
        let [px, _, pz] = at(sim);
        let (dx, dz) = (i64::from(x - px), i64::from(z - pz));
        if (dx * dx + dz * dz).isqrt() <= 1_200 {
            return;
        }
        let step = toward(sim, [x, z]).unwrap();
        sim.step(&[step]).unwrap();
    }
    panic!("never caught the resident from {:?}", at(sim));
}

/// Captured at 248fc13 with village(seed 3), one actor, 120 Gather
/// frames and 120 Craft(WayfarerRation) frames, before stalls existed.
#[test]
fn pre_market_checkpoints_keep_numeric_actor_stamps_and_exact_bytes() {
    let region = include_bytes!("fixtures/248fc13-region.json");
    let world = include_bytes!("fixtures/248fc13-atlas.json");
    let sim = Simulation::restore(&hamlet(), region).unwrap();
    let atlas = Atlas::restore(village, world).unwrap();
    for restored in [&sim, atlas.region([0, 0]).unwrap()] {
        let item = restored.inventory(0).unwrap().items()[0];
        assert_eq!(item.kind, ItemKind::WayfarerRation);
        assert_eq!(item.provenance.unwrap().maker_id, Maker::Actor(0));
        assert!(restored.market().is_empty());
        assert_eq!(restored.save().unwrap(), region);
    }
    assert_eq!(atlas.save().unwrap(), world);
}

#[test]
fn a_bought_pot_is_a_gift_even_when_it_meets_the_order_quality() {
    let mut sim = Simulation::new(&hamlet(), 1).unwrap();
    hold(&mut sim, Gather, Task::Gather);
    let order = sim.commission(0).unwrap();
    let piece = loop {
        if let Some(&item) = sim.market().iter().find(|item| {
            item.kind == order.kind && item.provenance.unwrap().quality >= order.minimum_quality
        }) {
            break item;
        }
        assert!(sim.tick() < 5 * DAY_TICKS, "no qualifying pot");
        sim.step(&[]).unwrap();
    };
    let listing = ListingId::of(piece).unwrap();
    assert_eq!(NpcId::Resident(listing.maker), potter());
    sim.step(&[Buy {
        payment: 0,
        listing,
    }])
    .unwrap();
    assert!(!sim.residents()[0].routine.has_met(0));
    assert!(sim.reply(0, Greet(potter())).is_none());
    catch(&mut sim, potter());
    let xp = sim.skills(0).unwrap().xp(Skill::Pottery);
    assert_eq!(sim.commission(0), Some(order));
    sim.step(&[Gift(potter(), 0)]).unwrap();
    assert_eq!(sim.commission(0), Some(order));
    assert_eq!(sim.skills(0).unwrap().xp(Skill::Pottery), xp);
    let routine = &sim.residents()[0].routine;
    assert!(routine.has_met(0));
    assert_eq!(routine.people[&0].gifts, 1);
    assert!(
        routine
            .episodes
            .iter()
            .any(|e| e.event == Event::MetPlayer(0))
    );
    assert!(
        !routine
            .episodes
            .iter()
            .any(|e| matches!(e.event, Event::FilledCommission { .. }))
    );
}

#[test]
fn a_selected_piece_keeps_its_maker_through_purchase_replay_and_gifting() {
    use ItemKind::*;
    let bundle = hamlet();
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    let mut log = Vec::new();
    for _ in 0..SECOND * 3 {
        sim.step(&[Gather, Gather]).unwrap();
        log.push(vec![Gather, Gather]);
    }
    let swap = Barter {
        payment: [1, 2],
        wanted: Clay,
    };
    for _ in 0..BARTER_TICKS {
        sim.step(&[swap]).unwrap();
        log.push(vec![swap]);
    }
    while sim.market().len() < 2 && sim.tick() < DAY_TICKS {
        sim.step(&[]).unwrap();
        log.push(vec![]);
    }
    let piece = sim.market()[1];
    let listing = ListingId::of(piece).unwrap();
    let seller = sim.slot(NpcId::Resident(listing.maker)).unwrap();
    let maker = &sim.residents()[seller];
    let skill = piece.kind.recipe().unwrap().skill;
    assert!(maker.skills().xp(skill) > 0);
    assert!(piece.valid(0, sim.tick()));
    assert_eq!(piece.provenance.unwrap().tier(), QualityTier::Standard);
    let buy = Buy {
        payment: 1,
        listing,
    };
    let checkpoint = sim.save().unwrap();
    let mut restored = Simulation::restore(&bundle, &checkpoint).unwrap();
    assert_eq!(restored.save().unwrap(), checkpoint);
    // Both want the same piece. Only actor zero pays. Neither gets listing zero.
    let frame = vec![buy, buy];
    for world in [&mut sim, &mut restored] {
        world.step(&frame).unwrap();
        assert_eq!(
            world.inventory(0).unwrap().items(),
            [Item::raw(Reed), piece]
        );
        assert_eq!(world.inventory(1).unwrap().items(), [Item::raw(Reed); 3]);
        assert!(!world.market().contains(&piece));
        let routine = &world.residents()[seller].routine;
        assert_eq!(routine.people[&0].reputation, 1);
        assert_eq!(routine.people[&0].last_seen, 0);
        assert!(
            !routine
                .episodes
                .iter()
                .any(|e| e.event == Event::MetPlayer(0))
        );
        assert!(routine.episodes.iter().any(|e| e.event
            == Event::SoldAtMarket {
                buyer: 0,
                item: piece,
                payment: Clay,
            }));
        let before = world.digest().unwrap();
        for invalid in [
            Buy {
                payment: 0,
                listing,
            },
            swap,
        ] {
            assert!(world.step(&[invalid]).is_err());
            assert_eq!(world.digest().unwrap(), before);
        }
    }
    log.push(frame);
    let bytes = serde_json::to_vec(&log).unwrap();
    let frames: Vec<Vec<RegionIntent>> = serde_json::from_slice(&bytes).unwrap();
    let mut replay = Simulation::new(&bundle, 2).unwrap();
    for frame in frames {
        replay.step(&frame).unwrap();
    }
    for world in [&mut restored, &mut replay, &mut sim] {
        catch(world, potter());
        let before = world.digest().unwrap();
        assert_eq!(
            world.step(&[Gift(potter(), usize::MAX)]),
            Err("No item in that slot")
        );
        assert_eq!(world.digest().unwrap(), before);
        world.step(&[Gift(potter(), 1)]).unwrap();
        assert_eq!(world.inventory(0).unwrap().items(), [Item::raw(Reed)]);
        let memories = &world.residents()[0].routine.episodes;
        assert!(memories.iter().any(|e| e.event
            == Event::ReceivedGift {
                from: 0,
                item: piece
            }));
    }
    for world in [
        restored,
        replay,
        Simulation::restore(&bundle, &sim.save().unwrap()).unwrap(),
    ] {
        assert_eq!(world.digest().unwrap(), sim.digest().unwrap());
        assert_eq!(world.save().unwrap(), sim.save().unwrap());
    }
}

#[test]
fn invalid_barters_leave_the_whole_frame_untouched_and_full_packs_swap_two_for_one() {
    use ItemKind::*;
    let mut sim = Simulation::new(&hamlet(), 2).unwrap();
    let swap = Barter {
        payment: [0, 1],
        wanted: Clay,
    };
    let reject = |sim: &mut Simulation, intent| {
        let before = sim.save().unwrap();
        assert!(sim.step(&[intent, Gather]).is_err());
        assert_eq!(sim.save().unwrap(), before);
    };
    reject(&mut sim, swap);
    for json in [
        r#"{"Buy":{"payment":0,"listing":{}}}"#,
        r#"{"Barter":{"payment":0,"wanted":"Clay"}}"#,
        r#"{"Barter":{"payment":[0],"wanted":"Clay"}}"#,
        r#"{"Barter":{"payment":[0,1,2],"wanted":"Clay"}}"#,
        r#"{"Barter":{"payment":[-1,0],"wanted":"Clay"}}"#,
        r#"{"Barter":{"payment":[0,1],"wanted":"Clay","amount":2}}"#,
    ] {
        assert!(serde_json::from_str::<RegionIntent>(json).is_err());
    }
    // One unit cannot pay for a trade.
    hold(&mut sim, Gather, Task::Gather);
    reject(&mut sim, swap);
    for _ in 1..INVENTORY_SLOTS {
        hold(&mut sim, Gather, Task::Gather);
    }
    for action in [
        Barter {
            payment: [0, usize::MAX],
            wanted: Ore,
        },
        Barter {
            payment: [0, 0],
            wanted: Ore,
        },
        Barter {
            payment: [0, 1],
            wanted: Reed,
        },
        Barter {
            payment: [0, 1],
            wanted: Blade,
        },
        Buy {
            payment: 0,
            listing: ListingId {
                maker: LotId {
                    region: hamlet().region.id,
                    slot: 255,
                },
                tick: u64::MAX,
            },
        },
    ] {
        reject(&mut sim, action);
    }
    hold(
        &mut sim,
        swap,
        Task::Barter {
            payment: [0, 1],
            wanted: Clay,
        },
    );
    let items = sim.inventory(0).unwrap().items();
    assert_eq!(items.len(), INVENTORY_SLOTS - 1);
    assert_eq!(items.last(), Some(&Item::raw(Clay)));
    assert_eq!(
        items[..INVENTORY_SLOTS - 2],
        [Item::raw(Reed); INVENTORY_SLOTS - 2]
    );
    go_to_the_clay(&mut sim);
    reject(&mut sim, swap);
}

#[test]
fn barter_costs_two_and_lands_on_the_sixtieth_uninterrupted_tick() {
    use ItemKind::*;
    let bundle = hamlet();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    for _ in 0..3 {
        hold(&mut sim, Gather, Task::Gather);
    }
    // Slot order in the payment does not matter.
    let payment = [2, 0];
    let swap = Barter {
        payment,
        wanted: Clay,
    };
    let task = Task::Barter {
        payment,
        wanted: Clay,
    };
    assert_eq!(BARTER_TICKS, 60);
    assert_eq!(sim.task_ticks(0, task), Some(60));
    for _ in 0..59 {
        sim.step(&[swap]).unwrap();
    }
    assert_eq!(sim.task(0), Some((task, 59)));
    assert_eq!(sim.inventory(0).unwrap().items(), [Item::raw(Reed); 3]);
    // Letting go spends nothing and starts over.
    sim.step(&[]).unwrap();
    assert_eq!(sim.task(0), None);
    assert_eq!(sim.inventory(0).unwrap().items(), [Item::raw(Reed); 3]);
    for _ in 0..59 {
        sim.step(&[swap]).unwrap();
    }
    let checkpoint = sim.save().unwrap();
    let mut restored = Simulation::restore(&bundle, &checkpoint).unwrap();
    for world in [&mut sim, &mut restored] {
        world.step(&[swap]).unwrap();
        assert_eq!(world.task(0), None);
        assert_eq!(
            world.inventory(0).unwrap().items(),
            [Item::raw(Reed), Item::raw(Clay)]
        );
    }
    assert_eq!(sim.digest().unwrap(), restored.digest().unwrap());
}

#[test]
fn players_stop_at_building_walls() {
    let bundle = hamlet();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    // The settlement centre is under the cottage roof. The player starts east of it.
    let [x, _, z] = at(&sim);
    assert_eq!([x, z], [14_950, 12_000]);
    for _ in 0..2 * SECOND {
        sim.step(&[Move([-75, 0, 0])]).unwrap();
    }
    let [x, _, z] = at(&sim);
    let wall = COTTAGE[0] + COTTAGE_HALF[0];
    assert!(
        (wall + 290..=wall + 340).contains(&x),
        "cottage wall at {x}"
    );
    assert_eq!(z, 12_000);
    // Jumping at a three metre wall does not get over it.
    for tick in 0..4 * SECOND {
        let jump = tick % 80 == 0;
        let step = if jump { [0, 75, 0] } else { [-75, 0, 0] };
        sim.step(&[Move(step)]).unwrap();
        assert!(at(&sim)[0] >= wall + 290, "{:?}", at(&sim));
    }
    for _ in 0..3 * SECOND {
        sim.step(&[Move([75, 0, 0])]).unwrap();
    }
    let x = at(&sim)[0];
    let wall = FORGE[0] - FORGE_HALF[0];
    assert!((wall - 340..=wall - 290).contains(&x), "forge wall at {x}");
    // Sliding along the wall still works.
    for _ in 0..SECOND {
        sim.step(&[Move([53, 0, 53])]).unwrap();
    }
    assert!(at(&sim)[2] > 14_500, "{:?}", at(&sim));
    assert!(wall_gap(at(&sim)) >= i64::from(WALL_CONTACT_MM) - 20);

    // A checkpoint taken against the wall restores.
    let bytes = sim.save().unwrap();
    let restored = Simulation::restore(&bundle, &bytes).unwrap();
    assert_eq!(restored.actor(0), sim.actor(0));
}

#[test]
fn residents_keep_out_of_walls_all_day_and_still_reach_home_and_work() {
    let bundle = hamlet();
    let mut sim = Simulation::new(&bundle, 0).unwrap();
    for (slot, resident) in sim.residents().iter().enumerate() {
        // Each spawns on the doorstep outside the +Z wall, not at the lot centre.
        let [x, _, z] = resident.position().0;
        assert_eq!(Some([x, z]), sim.doorstep(slot));
        assert_eq!(sim.whereabouts(slot), Some(Whereabouts::Home));
        assert_eq!(wall_gap(resident.position().0), 450);
        assert_eq!(wall_gap([x, 0, z - 451]), 0);
    }
    let mut seen = [[0u32; 4]; 2];
    for _ in 0..DAY_TICKS {
        sim.step(&[]).unwrap();
        for (slot, resident) in sim.residents().iter().enumerate() {
            let position = resident.position().0;
            let gap = wall_gap(position);
            assert!(
                gap >= i64::from(WALL_CONTACT_MM) - 20,
                "slot {slot} is {gap} mm from a wall at {position:?}, tick {}",
                sim.tick()
            );
            if !sim.tick().is_multiple_of(SECOND) {
                continue;
            }
            let place = sim.whereabouts(slot).unwrap();
            seen[slot][place as usize] += 1;
        }
        if sim.tick().is_multiple_of(10 * SECOND) {
            let restored = Simulation::restore(&bundle, &sim.save().unwrap());
            let restored = restored.unwrap_or_else(|e| panic!("tick {}: {e}", sim.tick()));
            assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
        }
    }
    let (home, work) = (Whereabouts::Home as usize, Whereabouts::Workplace as usize);
    for (slot, resident) in sim.residents().iter().enumerate() {
        assert!(seen[slot][home] >= 20, "slot {slot}: {:?}", seen[slot]);
        assert!(seen[slot][work] >= 20, "slot {slot}: {:?}", seen[slot]);
        let routine = &resident.routine;
        assert!(routine.completed[Goal::Work as usize] > 0, "slot {slot}");
        assert!(routine.completed[Goal::Gather as usize] > 0, "slot {slot}");
        // Residents learn their trade, foraging and walking the same way players do.
        let skills = resident.skills();
        let trade = [Skill::Pottery, Skill::Smithing][slot];
        assert_eq!(skills.xp(trade), routine.goods_made, "slot {slot}");
        assert!(skills.xp(trade) > 0, "slot {slot}");
        assert_eq!(
            skills.xp(Skill::Foraging),
            routine.completed[Goal::Gather as usize],
            "slot {slot}"
        );
        assert!(skills.xp(Skill::Athletics) > 0, "slot {slot}");
        assert_eq!(skills.xp([Skill::Smithing, Skill::Pottery][slot]), 0);
    }
}

#[test]
fn gathering_takes_an_uninterrupted_second_and_yields_the_ground_underfoot() {
    let mut sim = Simulation::new(&hamlet(), 1).unwrap();
    assert_eq!(sim.material(sim.actor(0).unwrap()), ItemKind::Reed);
    assert_eq!(sim.task_ticks(0, Task::Gather), Some(60));
    for _ in 0..59 {
        sim.step(&[Gather]).unwrap();
    }
    assert_eq!(sim.task(0), Some((Task::Gather, 59)));
    // Any other input abandons the work.
    sim.step(&[]).unwrap();
    assert_eq!(sim.task(0), None);
    assert!(sim.inventory(0).unwrap().items().is_empty());
    hold(&mut sim, Gather, Task::Gather);
    assert_eq!(
        sim.inventory(0).unwrap().items(),
        [Item::raw(ItemKind::Reed)]
    );
    assert_eq!(sim.skills(0).unwrap().xp(Skill::Foraging), 1);

    go_to_the_clay(&mut sim);
    hold(&mut sim, Gather, Task::Gather);
    gather(&mut sim, [ORE_SEAM[0], 16_000]);
    use ItemKind::*;
    assert_eq!(
        sim.inventory(0).unwrap().items(),
        [Reed, Clay, Ore].map(Item::raw)
    );
    // Sixteen slots. A full pack refuses the frame and changes nothing.
    for _ in 3..INVENTORY_SLOTS {
        hold(&mut sim, Gather, Task::Gather);
    }
    assert!(sim.inventory(0).unwrap().is_full());
    let before = sim.digest().unwrap();
    assert_eq!(sim.step(&[Gather]), Err("Inventory full"));
    assert_eq!(sim.digest().unwrap(), before);
}

#[test]
fn a_pot_is_gathered_crafted_and_gifted_with_its_maker_remembered() {
    let bundle = hamlet();
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    let ren = potter();
    // Nothing can be crafted or given yet, and refused frames change nothing.
    let before = sim.digest().unwrap();
    let pot = Craft(ItemKind::Pot);
    assert_eq!(sim.step(&[pot]), Err("Missing materials"));
    assert_eq!(
        sim.step(&[Craft(ItemKind::Clay)]),
        Err("Not a craftable item")
    );
    assert_eq!(
        sim.step(&[Craft(ItemKind::Blade)]),
        Err("No workshop for that within reach")
    );
    assert_eq!(sim.step(&[Gift(ren, 0)]), Err("Outside interaction range"));
    assert_eq!(sim.step(&[Gift(NpcId::Potter, 0)]), Err("Unknown resident"));
    assert_eq!(sim.digest().unwrap(), before);

    go_to_the_clay(&mut sim);
    gather(&mut sim, CLAY_PIT);
    gather(&mut sim, REED_BED);
    for _ in 0..119 {
        sim.step(&[pot]).unwrap();
    }
    assert_eq!(sim.task(0), Some((Task::Craft(ItemKind::Pot), 119)));
    assert_eq!(sim.inventory(0).unwrap().items().len(), 2);
    let fired_at = sim.tick();
    sim.step(&[pot]).unwrap();
    let made = Item {
        kind: ItemKind::Pot,
        provenance: Some(CraftedProvenance {
            streak: 1,
            maker_id: elnath_core::Maker::Actor(0),
            tick_crafted: fired_at,
            quality: 30,
            skill_level: 0,
        }),
    };
    // The clay and reeds are used up and the pot carries its maker history.
    assert_eq!(sim.inventory(0).unwrap().items(), [made]);
    assert_eq!(sim.skills(0).unwrap().xp(Skill::Pottery), 1);
    assert_eq!(sim.skills(0).unwrap().xp(Skill::Smithing), 0);
    // A blade needs the forge, not the cottage.
    gather(&mut sim, REED_BED);
    walk(&mut sim, &[[ORE_SEAM[0], 16_000]]);
    hold(&mut sim, Gather, Task::Gather);
    walk(&mut sim, &[ORE_SEAM]);
    // The pack holds no clay, and the cottage is out of reach from here.
    assert_eq!(
        sim.step(&[Craft(ItemKind::Pot)]),
        Err("No workshop for that within reach")
    );
    hold(
        &mut sim,
        Craft(ItemKind::Blade),
        Task::Craft(ItemKind::Blade),
    );
    let blade = sim.inventory(0).unwrap().items()[1];
    assert_eq!(blade.kind, ItemKind::Blade);
    assert_eq!(sim.skills(0).unwrap().xp(Skill::Smithing), 1);

    catch(&mut sim, ren);
    let before = sim.digest().unwrap();
    assert_eq!(sim.step(&[Gift(ren, 2)]), Err("No item in that slot"));
    assert_eq!(sim.digest().unwrap(), before);
    let day = sim.clock().day;
    sim.step(&[Gift(ren, 0)]).unwrap();
    assert_eq!(sim.inventory(0).unwrap().items(), [blade]);
    let slot = sim.slot(ren).unwrap();
    let routine = &sim.residents()[slot].routine;
    // Quality 30 earns one point over a raw gift.
    let known = &routine.people[&0];
    assert_eq!((known.gifts, known.trust, known.favours), (1, 2, 0));
    assert!(!routine.people.contains_key(&1));
    assert_eq!(
        (routine.goal, routine.responding_to),
        (Goal::Socialize, Some(0))
    );
    let gift = Event::ReceivedGift {
        from: 0,
        item: made,
    };
    let memory = routine.episodes.iter().find(|e| e.event == gift).unwrap();
    assert_eq!(memory.day, day);

    // The memory, the trust and the blade still in the pack survive a checkpoint.
    let bytes = sim.save().unwrap();
    let mut restored = Simulation::restore(&bundle, &bytes).unwrap();
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
    let routine = &restored.residents()[slot].routine;
    assert!(routine.episodes.iter().any(|e| e.event == gift));
    assert_eq!(routine.people[&0].trust, 2);
    assert_eq!(restored.inventory(0).unwrap().items(), [blade]);
    for _ in 0..5 * SECOND {
        sim.step(&[]).unwrap();
        restored.step(&[]).unwrap();
    }
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
}

#[test]
fn practice_raises_skill_levels_and_the_quality_of_later_work() {
    let mut sim = Simulation::new(&hamlet(), 1).unwrap();
    go_to_the_clay(&mut sim);
    let pots: Vec<Item> = (0..6).map(|_| make_pot(&mut sim)).collect();
    let made: Vec<(u8, u8)> = pots
        .iter()
        .map(|pot| pot.provenance.unwrap())
        .map(|made| (made.skill_level, made.quality))
        .collect();
    // Two pots reach level one and five reach level two.
    assert_eq!(made, [(0, 30), (0, 30), (1, 44), (1, 44), (1, 44), (2, 58)]);
    assert!(pots.windows(2).all(|pair| {
        pair[0].provenance.unwrap().tick_crafted < pair[1].provenance.unwrap().tick_crafted
    }));
    let skills = *sim.skills(0).unwrap();
    assert_eq!(
        (skills.xp(Skill::Pottery), skills.level(Skill::Pottery)),
        (6, 2)
    );
    assert_eq!(
        (skills.xp(Skill::Foraging), skills.level(Skill::Foraging)),
        (12, 3)
    );
    assert_eq!(skills.level(Skill::Smithing), 0);

    // Fifty metres on foot is athletics level one, which gathers a tenth of a second faster.
    assert_eq!(skills.level(Skill::Athletics), 0);
    assert_eq!(sim.task_ticks(0, Task::Gather), Some(60));
    while sim.skills(0).unwrap().level(Skill::Athletics) == 0 {
        walk(&mut sim, &[[4_000, 20_000], [28_000, 20_000]]);
    }
    assert_eq!(sim.task_ticks(0, Task::Gather), Some(54));
    let held = sim.inventory(0).unwrap().items().len();
    for _ in 0..54 {
        sim.step(&[Gather]).unwrap();
    }
    assert_eq!(sim.inventory(0).unwrap().items().len(), held + 1);
    // Standing still and walking into a wall are not practice.
    let xp = sim.skills(0).unwrap().xp(Skill::Athletics);
    walk(&mut sim, &[[18_650, 12_000]]);
    let before = *sim.skills(0).unwrap();
    for _ in 0..30 * SECOND {
        sim.step(&[Move([75, 0, 0])]).unwrap();
    }
    assert!(sim.skills(0).unwrap().xp(Skill::Athletics) <= xp + 1);
    assert_eq!(
        sim.skills(0).unwrap().xp(Skill::Athletics),
        before.xp(Skill::Athletics)
    );
}

#[test]
fn a_checkpoint_mid_task_restores_inventory_skills_and_progress() {
    let bundle = hamlet();
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    go_to_the_clay(&mut sim);
    let pot = make_pot(&mut sim);
    gather(&mut sim, CLAY_PIT);
    gather(&mut sim, REED_BED);
    for _ in 0..70 {
        sim.step(&[Craft(ItemKind::Pot), Gather]).unwrap();
    }
    assert_eq!(sim.task(0), Some((Task::Craft(ItemKind::Pot), 70)));
    assert_eq!(sim.task(1), Some((Task::Gather, 10)));

    let bytes = sim.save().unwrap();
    let mut restored = Simulation::restore(&bundle, &bytes).unwrap();
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
    assert_eq!(restored.save().unwrap(), bytes);
    assert_eq!(restored.inventory(0), sim.inventory(0));
    assert_eq!(restored.inventory(0).unwrap().items()[0], pot);
    assert_eq!(restored.skills(0), sim.skills(0));
    assert_eq!(restored.task(0), Some((Task::Craft(ItemKind::Pot), 70)));
    assert_eq!(restored.task(1), Some((Task::Gather, 10)));
    assert_eq!(
        restored.inventory(1).unwrap().items(),
        [Item::raw(ItemKind::Reed)]
    );

    // Both finish the second pot on the same tick with the same history.
    for _ in 0..50 {
        sim.step(&[Craft(ItemKind::Pot), Gather]).unwrap();
        restored.step(&[Craft(ItemKind::Pot), Gather]).unwrap();
    }
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
    let second = restored.inventory(0).unwrap().items()[1];
    assert_eq!(second.provenance.unwrap().maker_id, 0);
    assert_eq!(second.provenance.unwrap().tick_crafted, restored.tick() - 1);
    assert_eq!(restored.skills(0).unwrap().xp(Skill::Pottery), 2);
    assert_eq!(restored.inventory(1).unwrap().items().len(), 2);

    // A damaged checkpoint, and one from another region, are refused.
    let mut damaged = bytes.clone();
    let digit = damaged.iter().rposition(u8::is_ascii_digit).unwrap();
    damaged[digit] = if damaged[digit] == b'1' { b'2' } else { b'1' };
    assert!(Simulation::restore(&bundle, &damaged).is_err());
    let mut other = bundle.region.clone();
    other.heights_mm[0] += 10;
    assert!(Simulation::restore(&WorldBundle::new(other).unwrap(), &bytes).is_err());
}

#[test]
fn repeated_jumps_into_a_corner_do_not_tunnel_or_trap_the_player() {
    let bundle = hamlet();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    let start = [15_500, 16_000];
    walk(&mut sim, &[start]);
    for tick in 0..240 {
        let delta = if tick % 2 == 0 {
            [-53, 0, -53]
        } else {
            [-30, 60, -30]
        };
        sim.step(&[Move(delta)]).unwrap();
        assert!(
            wall_gap(at(&sim)) >= i64::from(WALL_CONTACT_MM) - 20,
            "tick {tick}: {:?}",
            at(&sim)
        );
        if tick % 17 == 0 {
            sim = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
        }
    }
    walk(&mut sim, &[start]);
}

#[test]
fn interrupted_work_and_first_contact_gifts_are_atomic() {
    let mut sim = Simulation::new(&hamlet(), 1).unwrap();
    go_to_the_clay(&mut sim);
    gather(&mut sim, CLAY_PIT);
    gather(&mut sim, REED_BED);
    let inventory = sim.inventory(0).unwrap().clone();
    for _ in 0..64 {
        sim.step(&[Gather]).unwrap();
        sim.step(&[Craft(ItemKind::Pot)]).unwrap();
        assert_eq!(sim.task(0), Some((Task::Craft(ItemKind::Pot), 1)));
        let before = sim.digest().unwrap();
        assert_eq!(
            sim.step(&[Craft(ItemKind::Blade)]),
            Err("No workshop for that within reach")
        );
        assert_eq!(sim.digest().unwrap(), before);
    }
    assert_eq!(sim.inventory(0), Some(&inventory));
    let ren = potter();
    catch(&mut sim, ren);
    let slot = sim.slot(ren).unwrap();
    assert!(!sim.residents()[slot].routine.people.contains_key(&0));
    assert_eq!(
        sim.step(&[Gift(ren, usize::MAX)]),
        Err("No item in that slot")
    );
    for _ in 0..2 {
        sim.step(&[Gift(ren, 0)]).unwrap();
    }
    let before = sim.digest().unwrap();
    for _ in 0..128 {
        assert_eq!(sim.step(&[Gift(ren, 0)]), Err("No item in that slot"));
    }
    assert_eq!(sim.digest().unwrap(), before);
    assert_eq!(sim.residents()[slot].routine.people[&0].gifts, 2);
    assert!(sim.inventory(0).unwrap().items().is_empty());
}

#[test]
fn doses_spend_only_on_completion_and_replay_across_restores() {
    use ItemKind::*;
    let bundle = hamlet();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    go_to_the_clay(&mut sim);
    gather(&mut sim, CLAY_PIT);
    let before = sim.digest().unwrap();
    assert_eq!(sim.step(&[UseItem(0)]), Err("Not a consumable"));
    assert_eq!(sim.step(&[UseItem(1)]), Err("No item in that slot"));
    assert_eq!(sim.digest().unwrap(), before);
    gather(&mut sim, REED_BED);
    hold(&mut sim, Craft(HerbalTonic), Task::Craft(HerbalTonic));
    assert_eq!(sim.skills(0).unwrap().xp(Skill::Alchemy), 1);
    sim.step(&[UseItem(0)]).unwrap();
    assert!(sim.inventory(0).unwrap().items().is_empty());
    sim.step(&[Gather]).unwrap();
    sim.step(&[]).unwrap();
    assert_eq!(sim.boosts(0).unwrap().gathers, 3);
    for _ in 0..2 {
        assert_eq!(sim.task_ticks(0, Task::Gather), Some(30));
        hold(&mut sim, Gather, Task::Gather);
    }
    hold(&mut sim, Craft(WayfarerRation), Task::Craft(WayfarerRation));
    assert_eq!(sim.skills(0).unwrap().xp(Skill::Cooking), 1);
    sim.step(&[UseItem(0)]).unwrap();
    let bytes = sim.save().unwrap();
    let mut replay = Simulation::restore(&bundle, &bytes).unwrap();
    for run in [&mut sim, &mut replay] {
        assert_eq!(
            run.boosts(0),
            Some(Boosts {
                gathers: 1,
                crafts: 3
            })
        );
        hold(run, Gather, Task::Gather);
        assert_eq!(run.task_ticks(0, Task::Gather), Some(60));
        for i in 0..3 {
            if i > 0 {
                hold(run, Gather, Task::Gather);
            }
            hold(run, Gather, Task::Gather);
            assert_eq!(run.task_ticks(0, Task::Craft(WayfarerRation)), Some(60));
            hold(run, Craft(WayfarerRation), Task::Craft(WayfarerRation));
            if i == 0 {
                let before = run.digest().unwrap();
                assert_eq!(run.step(&[UseItem(0)]), Err("Finish the active dose first"));
                assert_eq!(run.digest().unwrap(), before);
            }
        }
        assert_eq!(run.boosts(0), Some(Boosts::default()));
        assert_eq!(run.task_ticks(0, Task::Craft(Pot)), Some(120));
    }
    assert_eq!(sim.save().unwrap(), replay.save().unwrap());
}

#[test]
fn atlas_preserves_cooking_streak_and_active_ration() {
    let source = |_: RegionId| Ok::<_, ()>(hamlet());
    let mut atlas = Atlas::new(3, 1, source).unwrap();
    for _ in 0..120 {
        atlas.step(&[Gather]).unwrap();
    }
    for _ in 0..120 {
        atlas.step(&[Craft(ItemKind::WayfarerRation)]).unwrap();
    }
    atlas.step(&[UseItem(0)]).unwrap();
    let mut restored = Atlas::restore(source, &atlas.save().unwrap()).unwrap();
    for run in [&mut atlas, &mut restored] {
        for _ in 0..120 {
            run.step(&[Gather]).unwrap();
        }
        for _ in 0..60 {
            run.step(&[Craft(ItemKind::WayfarerRation)]).unwrap();
        }
        let region = run.region([0, 0]).unwrap();
        assert_eq!(region.boosts(0).unwrap().crafts, 2);
        assert_eq!(
            region.inventory(0).unwrap().items()[0]
                .provenance
                .unwrap()
                .streak,
            2
        );
    }
    assert_eq!(atlas.save().unwrap(), restored.save().unwrap());
}

#[test]
fn legendary_delivery_and_both_doses_survive_two_dormant_borders() {
    use ItemKind::*;
    let mut atlas = Atlas::new(3, 1, village).unwrap();
    let home = |a: &Atlas| a.region([0, 0]).unwrap().actor(0).unwrap();
    let walk = |a: &mut Atlas, target| {
        for _ in 0..600 {
            let Some(input) = toward(a.region([0, 0]).unwrap(), target) else {
                return;
            };
            a.step(&[input]).unwrap();
        }
        panic!("stuck at {:?} going to {target:?}", home(a));
    };
    let work = |a: &mut Atlas, task| {
        let intent = match task {
            Task::Gather => Gather,
            Task::Craft(k) => Craft(k),
            Task::Barter { payment, wanted } => Barter { payment, wanted },
        };
        for _ in 0..a.region([0, 0]).unwrap().task_ticks(0, task).unwrap() {
            a.step(&[intent]).unwrap();
        }
    };
    let make = |a: &mut Atlas, kind: ItemKind| {
        for raw in kind.recipe().unwrap().inputs {
            walk(a, if raw == Clay { CLAY_PIT } else { REED_BED });
            work(a, Task::Gather);
        }
        work(a, Task::Craft(kind));
    };
    let ren = potter();
    let deliver = |a: &mut Atlas| {
        for _ in 0..600 {
            let sim = a.region([0, 0]).unwrap();
            let [x, _, z] = sim.residents()[0].position().0;
            if sim.check(0, Gift(ren, 0)).is_ok() {
                a.step(&[Gift(ren, 0)]).unwrap();
                return;
            }
            a.step(&[toward(sim, [x, z]).unwrap()]).unwrap();
        }
        panic!("unreachable potter");
    };
    walk(&mut atlas, [14_950, 15_450]);
    // Clear early pots for pack space. The sixth delivery qualifies and
    // awards one extra practice point. Later gifts cannot award it again.
    for n in 1..=20 {
        make(&mut atlas, Pot);
        if n <= 8 {
            deliver(&mut atlas);
            let sim = atlas.region([0, 0]).unwrap();
            assert_eq!(sim.commission(0).is_none(), n >= 6);
            assert_eq!(
                sim.skills(0).unwrap().xp(Skill::Pottery),
                n + u32::from(n >= 6)
            );
            walk(&mut atlas, [14_950, 15_450]);
        }
    }
    make(&mut atlas, HerbalTonic);
    make(&mut atlas, WayfarerRation);
    for _ in 0..2 {
        atlas.step(&[UseItem(12)]).unwrap();
    }
    let pack = atlas.region([0, 0]).unwrap().inventory(0).unwrap().clone();
    assert_eq!(
        pack.items()[0].provenance.unwrap().tier(),
        QualityTier::Masterwork
    );
    assert_eq!(
        pack.items()[11].provenance.unwrap().tier(),
        QualityTier::Legendary
    );
    walk(&mut atlas, [14_950, 15_450]);
    for _ in 0..660 {
        atlas.step(&[Move([0, 0, 75])]).unwrap();
    }
    assert_eq!(atlas.whereabouts(0).unwrap().0, [0, 2]);
    let stopped = atlas.region([0, 0]).unwrap().tick();
    for _ in 0..5 * SECOND {
        atlas.step(&[]).unwrap();
    }
    assert_eq!(atlas.region([0, 0]).unwrap().tick(), stopped);
    let bytes = atlas.save().unwrap();
    let mut replay = Atlas::restore(village, &bytes).unwrap();
    assert!(replay.region([0, 0]).is_none());
    assert_eq!(replay.save().unwrap(), bytes);
    for _ in 0..660 {
        let input = [Move([0, 0, -75])];
        let crossings = atlas.step(&input).unwrap();
        let resumed = replay.step(&input).unwrap();
        assert_eq!(crossings, resumed);
        if !crossings.is_empty() {
            assert_eq!(atlas.digest().unwrap(), replay.digest().unwrap());
        }
    }
    let sim = replay.region([0, 0]).unwrap();
    assert_eq!(sim.tick(), replay.tick());
    assert_eq!(
        sim.boosts(0),
        Some(Boosts {
            gathers: 3,
            crafts: 3
        })
    );
    assert_eq!(sim.inventory(0), Some(&pack));
    assert_eq!(sim.commission(0), None);
    let receipts: Vec<_> = sim.residents()[0]
        .routine
        .episodes
        .iter()
        .filter_map(|e| match e.event {
            Event::FilledCommission { from: 0, item } => Some(item),
            _ => None,
        })
        .collect();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].provenance.unwrap().quality, 58);
    assert_eq!(atlas.save().unwrap(), replay.save().unwrap());
}
