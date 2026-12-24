//! Directed standing, plaza gossip and settlement events in the region simulation.
use RegionIntent::*;
use elnath_core::Dialogue;
use elnath_sim::*;

const SECOND: u64 = TICKS_PER_SECOND as u64;
const DAY_TICKS: u64 = DAY_SECONDS * SECOND;
/// Clay lies under the potter's south wall and reeds a step east of it.
const CLAY_PIT: [i32; 2] = [11_000, 15_450];
const REED_BED: [i32; 2] = [12_500, 15_450];
const REN: usize = 0;
const MIO: usize = 1;
const AYA: usize = 2;
const OTO: usize = 3;

/// Four households around a plaza on flat ground 32 m wide. Ren, Mio and Aya
/// seek company. Oto keeps to his own lot.
fn settlement(seed: u64) -> WorldBundle {
    let id = RegionId { seed, x: 0, z: 0 };
    let lot = |slot| LotId { region: id, slot };
    use Background::*;
    use Motivation::*;
    use Personality::*;
    let people = [
        ("Ren", Sociable, Patient, RiverPotter, TeachAnApprentice),
        ("Mio", Sociable, Curious, TravellingSmith, TeachAnApprentice),
        ("Aya", Patient, Sociable, HillFarmer, FeedNeighbours),
        ("Oto", Cautious, Cautious, HillFarmer, RestoreCrossing),
    ];
    let lots = [
        (BuildingKind::Cottage, [12_000, 12_000], [5_000, 6_000]),
        (BuildingKind::Forge, [22_000, 12_000], [6_000, 6_000]),
        (BuildingKind::Cottage, [26_000, 26_000], [3_000, 3_000]),
        (BuildingKind::Cottage, [5_000, 27_000], [3_000, 3_000]),
    ];
    let (grass, dirt, rock) = ([255, 0, 0, 0], [0, 255, 0, 0], [0, 0, 255, 0]);
    let row = [grass, dirt, grass, rock, rock];
    let buildings = people.into_iter().zip(lots).enumerate();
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
            // Under the potter's roof: players start at the nearest open ground.
            centre: PositionMm([12_000, 0, 12_000]),
            plaza: Some(Paving {
                centre: PositionMm([15_000, 0, 24_000]),
                size_xz_mm: [4_800; 2],
            }),
            roads: Vec::new(),
            buildings: buildings
                .map(|(slot, (person, (kind, [x, z], [width, depth])))| {
                    let (name, personality, secondary_trait, background, motivation) = person;
                    let home = lot(slot as u8);
                    // Oto has no tie to the settlement to draw him out.
                    let memories = if slot == OTO {
                        Vec::new()
                    } else {
                        vec![Memory::Settled(home)]
                    };
                    Building {
                        id: home,
                        base: PositionMm([x, 0, z]),
                        kind,
                        size_mm: [width, 3_000, depth],
                        layers: Vec::new(),
                        resident: elnath_core::Resident {
                            npc: Npc {
                                id: NpcId::Resident(home),
                                personality,
                                background,
                                motivation,
                                memories,
                            },
                            name: name.to_string(),
                            secondary_trait,
                            history: format!("{name} came over the pass."),
                            daily_drive: format!("{name} keeps the kiln warm."),
                            home,
                            workplace: home,
                        },
                    }
                })
                .collect(),
        },
    })
    .unwrap()
}

fn id(sim: &Simulation, slot: usize) -> NpcId {
    sim.residents()[slot].profile.id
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

/// One full-speed step of actor 0 toward a point. `None` once within 40 mm.
fn toward(sim: &Simulation, [x, z]: [i32; 2]) -> Option<RegionIntent> {
    let [px, _, pz] = sim.actor(0).unwrap().0;
    let (dx, dz) = (i64::from(x - px), i64::from(z - pz));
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

fn walk(sim: &mut Simulation, route: &[[i32; 2]]) {
    for &point in route {
        while let Some(step) = toward(sim, point) {
            sim.step(&[step]).unwrap();
        }
    }
}

fn hold(sim: &mut Simulation, intent: RegionIntent, task: Task) {
    for _ in 0..sim.task_ticks(0, task).unwrap() {
        sim.step(&[intent]).unwrap();
    }
}

fn gather(sim: &mut Simulation, spot: [i32; 2]) {
    walk(sim, &[spot]);
    hold(sim, Gather, Task::Gather);
}

/// Follow a resident until they are within reach. They walk half as fast.
fn catch(sim: &mut Simulation, slot: usize) {
    for _ in 0..120 * SECOND {
        let [x, _, z] = sim.residents()[slot].position().0;
        let [px, _, pz] = sim.actor(0).unwrap().0;
        let (dx, dz) = (i64::from(x - px), i64::from(z - pz));
        if (dx * dx + dz * dz).isqrt() <= 1_200 {
            return;
        }
        let step = toward(sim, [x, z]).unwrap();
        sim.step(&[step]).unwrap();
    }
    panic!("never caught resident {slot}");
}

/// Practise at the potter's wall until a pot is good enough to be talked about.
fn fine_pot(sim: &mut Simulation) -> Item {
    walk(sim, &[[14_950, 15_450], CLAY_PIT]);
    loop {
        gather(sim, CLAY_PIT);
        gather(sim, REED_BED);
        hold(sim, Craft(ItemKind::Pot), Task::Craft(ItemKind::Pot));
        let pot = *sim.inventory(0).unwrap().items().last().unwrap();
        if pot.provenance.unwrap().quality >= NOTEWORTHY_QUALITY {
            return pot;
        }
    }
}

/// Give actor 0's last item to a resident within reach.
fn give(sim: &mut Simulation, slot: usize) {
    let last = sim.inventory(0).unwrap().items().len() - 1;
    sim.step(&[Gift(id(sim, slot), last)]).unwrap();
}

fn fair(days: u64) -> u64 {
    seed_where(days, |weather| {
        weather.iter().all(|&w| w <= Weather::Breeze)
    })
}

#[test]
fn a_fine_gift_is_known_only_to_those_told_of_it_at_the_plaza() {
    let bundle = settlement(fair(2));
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    let pot = fine_pot(&mut sim);
    assert_eq!(pot.provenance.unwrap().maker_id, 0);
    catch(&mut sim, REN);
    give(&mut sim, REN);
    let gift = Event::ReceivedGift { from: 0, item: pot };
    let told = |sim: &Simulation, slot: usize| {
        let heard = &sim.residents()[slot].routine.heard;
        heard.iter().find(|h| h.episode.event == gift).copied()
    };
    // Ren has the pot. Nobody else was there, and nobody else knows.
    let ren = &sim.residents()[REN].routine;
    assert!(ren.episodes.iter().any(|episode| episode.event == gift));
    assert_eq!(told(&sim, REN), None);
    for slot in [MIO, AYA, OTO] {
        let routine = &sim.residents()[slot].routine;
        assert!(routine.heard.is_empty() && routine.people.is_empty());
    }

    // Slot by slot: how many tellings from Ren the news is, once known.
    let mut hops = [Some(0), None, None, None];
    let mut order = Vec::new();
    while sim.tick() < 2 * DAY_TICKS {
        sim.step(&[]).unwrap();
        let before = hops;
        for slot in [MIO, AYA, OTO] {
            let Some(news) = told(&sim, slot) else {
                assert_eq!(before[slot], None, "news is not unlearned");
                continue;
            };
            if before[slot].is_some() {
                continue;
            }
            // Heard this second, from a neighbour who already knew, about Ren.
            assert_eq!(news.heard, sim.tick());
            assert_eq!(news.witness, REN);
            assert_ne!(news.teller, slot);
            let source = before[news.teller].expect("the teller did not know");
            assert_eq!(news.hops, source + 1);
            assert_eq!((news.teller == REN), (news.hops == 1));
            // The two were talking at the plaza, and the teller confides in the listener.
            for resident in [slot, news.teller] {
                assert_eq!(sim.whereabouts(resident), Some(Whereabouts::Plaza));
            }
            let routines = [slot, news.teller].map(|i| &sim.residents()[i].routine);
            assert_eq!(routines[0].neighbours[&news.teller].last_seen, sim.tick());
            assert_eq!(routines[1].neighbours[&slot].last_seen, sim.tick());
            assert!(routines[1].neighbours[&slot].boundaries.confides);
            hops[slot] = Some(news.hops);
            order.push((slot, news.teller, sim.tick() / SECOND));
        }
        // At noon Mio has heard it from Ren. Aya and Oto have talked to no one
        // since, and know nothing of the gift or the player.
        if sim.tick() == 120 * SECOND {
            assert_eq!(hops, [Some(0), Some(1), None, None]);
            for slot in [AYA, OTO] {
                let routine = &sim.residents()[slot].routine;
                assert!(routine.neighbours.is_empty(), "resident {slot}");
                assert!(routine.heard.is_empty() && routine.people.is_empty());
            }
        }
    }
    // By the second night it has gone round, at second hand for Aya and Oto.
    assert_eq!(hops, [Some(0), Some(1), Some(2), Some(2)], "{order:?}");
    for slot in [AYA, OTO] {
        assert_eq!(told(&sim, slot).unwrap().teller, MIO);
    }
    // Hearing of the player is not knowing them.
    for slot in [MIO, AYA, OTO] {
        assert!(sim.residents()[slot].routine.people.is_empty());
    }
    // Aya has never met the player, and has heard who made and gave the pot.
    catch(&mut sim, AYA);
    sim.step(&[Greet(id(&sim, AYA))]).unwrap();
    let aya = &sim.residents()[AYA].routine;
    assert_eq!(aya.people[&0].reputation, 2);
    assert_eq!(aya.people[&0].trust, 0);
    // She does not repeat it to a stranger. Ren, who was given the pot, would
    // tell the player what he has heard, and has heard nothing.
    assert_eq!(aya.confidences(0), []);
    assert!(!aya.heard.is_empty());
    let ren = &sim.residents()[REN].routine;
    assert!(ren.people[&0].boundaries.confides);
    assert_eq!(ren.confidences(0), ren.heard);
}

#[test]
fn directed_standing_hearsay_and_events_survive_a_checkpoint() {
    let bundle = settlement(fair(2));
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    fine_pot(&mut sim);
    catch(&mut sim, REN);
    give(&mut sim, REN);
    let ren = sim.residents()[REN].routine.people[&0].clone();
    // Quality 44 is one point over a raw gift. Giver and maker are one player.
    assert_eq!((ren.trust, ren.reputation), (2, 2));
    assert_eq!(
        ren.boundaries,
        Boundaries {
            confides: true,
            space_until: 0
        }
    );
    // Greetings pressed on Mio without pause end in a request for space.
    catch(&mut sim, MIO);
    let mio = id(&sim, MIO);
    let day = sim.clock().day;
    for _ in 0..4 {
        sim.step(&[Greet(mio)]).unwrap();
    }
    let asked = Boundaries {
        confides: false,
        space_until: day + 1,
    };
    let routine = &sim.residents()[MIO].routine;
    assert_eq!(routine.people[&0].boundaries, asked);
    assert_eq!(routine.people[&0].reputation, -2);
    assert_eq!(routine.responding_to, None);
    assert_eq!(sim.reply(0, Greet(mio)), None);
    // Further greetings are counted and not answered.
    sim.step(&[Greet(mio)]).unwrap();
    let routine = &sim.residents()[MIO].routine;
    assert_eq!(
        (routine.people[&0].greetings, routine.responding_to),
        (5, None)
    );

    // The first dusk gathering, with the news of the pot on its way round.
    while sim.local_event() != Some(LocalEvent::DuskGathering) {
        sim.step(&[]).unwrap();
        assert!(sim.tick() < DAY_TICKS, "no gathering on the first day");
    }
    assert_eq!(sim.clock().time, TimeOfDay::Dusk);
    for _ in 0..20 * SECOND {
        sim.step(&[]).unwrap();
    }
    assert_eq!(sim.local_event(), Some(LocalEvent::DuskGathering));
    let residents = sim.residents();
    assert!(residents.iter().any(|r| !r.routine.heard.is_empty()));
    // Trust runs one way: Aya was told the news by Mio, and told Mio nothing.
    let trust = |from: usize, to: usize| residents[from].routine.neighbours[&to].trust;
    assert!(trust(AYA, MIO) > trust(MIO, AYA));
    assert_eq!(residents[MIO].routine.people[&0].boundaries, asked);

    catch(&mut sim, MIO);
    assert_eq!(sim.local_event(), Some(LocalEvent::DuskGathering));
    let bytes = sim.save().unwrap();
    let mut restored = Simulation::restore(&bundle, &bytes).unwrap();
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
    assert_eq!(restored.local_event(), Some(LocalEvent::DuskGathering));
    for (saved, loaded) in sim.residents().iter().zip(restored.residents()) {
        assert_eq!(saved.routine, loaded.routine);
        assert_eq!(saved.routine.heard, loaded.routine.heard);
    }
    let loaded = &restored.residents()[MIO].routine;
    assert_eq!(loaded.people[&0].boundaries, asked);
    assert_eq!(restored.residents()[REN].routine.people[&0].trust, 2);
    // Both copies carry on identically through the end of the gathering,
    // more gossip and Mio's refusal.
    for step in 0..60 * SECOND {
        let input = if step == 0 {
            vec![Greet(mio)]
        } else {
            Vec::new()
        };
        sim.step(&input).unwrap();
        restored.step(&input).unwrap();
    }
    assert_eq!(restored.local_event(), None);
    assert_eq!(restored.residents()[MIO].routine.responding_to, None);
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
    // A checkpoint belongs to its world.
    assert!(Simulation::restore(&settlement(fair(2) + 1), &bytes).is_err());
}

#[test]
fn a_storm_leaves_a_shortage_that_residents_and_gifts_relieve() {
    // One storm, on the first morning.
    let seed = seed_where(1, |weather| {
        (0..8).all(|period| (weather[period] == Weather::Storm) == (period == 2))
    });
    let bundle = settlement(seed);
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    // The player cuts two reeds before the storm and waits it out beside Ren.
    walk(&mut sim, &[[14_950, 15_450], REED_BED]);
    hold(&mut sim, Gather, Task::Gather);
    hold(&mut sim, Gather, Task::Gather);
    let reed = Item::raw(ItemKind::Reed);
    assert_eq!(sim.inventory(0).unwrap().items(), [reed, reed]);
    let mut stormed = false;
    while sim.local_event().is_none() {
        assert_eq!(sim.shortage(), 0);
        stormed |= sim.clock().weather == Weather::Storm;
        catch(&mut sim, REN);
        sim.step(&[]).unwrap();
        assert!(sim.tick() < DAY_TICKS, "no shortage after the storm");
    }
    // Nothing scheduled it: it begins the second the storm passes.
    assert!(stormed);
    assert_eq!(sim.tick(), 3 * WEATHER_PERIOD_SECONDS * SECOND);
    assert_eq!(sim.local_event(), Some(LocalEvent::SupplyShortage));
    assert_eq!(sim.commission(AYA).unwrap().kind, ItemKind::HerbalTonic);
    let wanted = SHORTAGE_PER_RESIDENT * sim.residents().len() as u16;
    assert_eq!(sim.shortage(), wanted);

    // A reed given now is worth more than a reed, and goes into the stores.
    catch(&mut sim, REN);
    let (supplies, left) = (sim.residents()[REN].routine.supplies, sim.shortage());
    give(&mut sim, REN);
    assert_eq!(sim.shortage(), left - SHORTAGE_GIFT_RELIEF);
    let ren = &sim.residents()[REN].routine;
    assert_eq!(ren.supplies, supplies + 1);
    assert_eq!((ren.people[&0].trust, ren.people[&0].reputation), (3, 3));
    let events: Vec<Event> = ren.episodes.iter().map(|episode| episode.event).collect();
    assert!(events.contains(&Event::RelievedByPlayer(0)), "{events:?}");
    assert!(events.contains(&Event::ShelteredFromStorm), "{events:?}");

    // The residents gather the rest themselves.
    let gathers = |sim: &Simulation| -> u32 {
        let residents = sim.residents().iter();
        residents
            .map(|r| r.routine.completed[Goal::Gather as usize])
            .sum()
    };
    let before = gathers(&sim);
    let started = sim.tick();
    let mut gathering = 0;
    while sim.local_event() == Some(LocalEvent::SupplyShortage) {
        sim.step(&[]).unwrap();
        if sim.tick().is_multiple_of(SECOND) {
            let residents = sim.residents().iter();
            gathering += residents.filter(|r| r.routine.goal == Goal::Gather).count();
        }
    }
    let seconds = (sim.tick() - started) / SECOND;
    assert!(seconds < SHORTAGE_SECONDS / 2, "lapsed after {seconds} s");
    assert_eq!(sim.shortage(), 0);
    assert!(gathers(&sim) - before >= u32::from(wanted - SHORTAGE_GIFT_RELIEF));
    // On average more than one resident was out gathering throughout.
    assert!(gathering as u64 > seconds, "{gathering} of {seconds} s");
    let relieved = |slot: usize| {
        let episodes = &sim.residents()[slot].routine.episodes;
        episodes.iter().any(|e| e.event == Event::RelievedShortage)
    };
    assert!((0..4).filter(|&slot| relieved(slot)).count() >= 2);

    // With the stores full again a reed is only a reed.
    catch(&mut sim, REN);
    give(&mut sim, REN);
    let ren = &sim.residents()[REN].routine;
    assert_eq!((ren.people[&0].trust, ren.people[&0].gifts), (4, 2));
    assert_eq!(sim.local_event(), None);
}

#[test]
fn daily_commission_pays_once_and_the_maker_story_reaches_the_plaza() {
    let bundle = settlement(fair(2));
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    let order = sim.commission(REN).unwrap();
    assert_eq!((order.kind, order.minimum_quality), (ItemKind::Pot, 58));
    assert_eq!(sim.commission(MIO).unwrap().kind, ItemKind::Blade);
    assert_eq!(sim.commission(AYA).unwrap().kind, ItemKind::WayfarerRation);
    let ordinary = fine_pot(&mut sim);
    assert!(!order.accepts(ordinary));
    catch(&mut sim, REN);
    give(&mut sim, REN);
    assert_eq!(sim.commission(REN), Some(order));
    assert!(matches!(
        sim.residents()[REN].gift_reply(0, ordinary),
        Dialogue::Gift { .. }
    ));
    // Keep two qualifying pots to test duplicate deliveries.
    for _ in 0..4 {
        gather(&mut sim, CLAY_PIT);
        gather(&mut sim, REED_BED);
        hold(&mut sim, Craft(ItemKind::Pot), Task::Craft(ItemKind::Pot));
    }
    catch(&mut sim, REN);
    let item = *sim.inventory(0).unwrap().items().last().unwrap();
    let story = Event::FilledCommission { from: 0, item };
    let before = sim.residents()[REN].routine.people[&0].clone();
    give(&mut sim, REN);
    let person = &sim.residents()[REN].routine.people[&0];
    assert_eq!(person.trust, before.trust + 5);
    assert_eq!(person.reputation, before.reputation + 4);
    assert_eq!(sim.skills(0).unwrap().xp(Skill::Pottery), 8);
    assert_eq!(sim.commission(REN), None);
    assert_eq!(
        sim.residents()[REN].gift_reply(0, item),
        Dialogue::OrderFilled {
            quality: item.provenance.unwrap().quality
        }
    );
    let bytes = sim.save().unwrap();
    let mut restored = Simulation::restore(&bundle, &bytes).unwrap();
    for run in [&mut sim, &mut restored] {
        give(run, REN);
        assert_eq!(run.skills(0).unwrap().xp(Skill::Pottery), 8);
        assert_eq!(
            run.residents()[REN]
                .routine
                .episodes
                .iter()
                .filter(|e| matches!(e.event, Event::FilledCommission { .. }))
                .count(),
            1
        );
        while run.tick() < DAY_TICKS {
            run.step(&[]).unwrap();
        }
        assert_eq!(run.commission(REN), Some(order));
        assert_eq!(run.commission(AYA).unwrap().kind, ItemKind::HerbalTonic);
        assert!(
            run.residents()[MIO]
                .routine
                .heard
                .iter()
                .any(|h| h.witness == REN && h.episode.event == story)
        );
    }
    assert_eq!(sim.digest().unwrap(), restored.digest().unwrap());
}

#[test]
fn dialogue_only_repeats_plaza_news_to_a_confidant() {
    let bundle = settlement(fair(2));
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    fine_pot(&mut sim);
    let pot = fine_pot(&mut sim);
    catch(&mut sim, REN);
    give(&mut sim, REN);
    while sim.tick() < 120 * SECOND {
        sim.step(&[]).unwrap();
    }
    catch(&mut sim, MIO);
    let mio = id(&sim, MIO);
    assert!(!sim.residents()[MIO].routine.heard.is_empty());
    sim.step(&[Greet(mio)]).unwrap();
    assert_eq!(
        sim.reply(0, Greet(mio)),
        Some(Dialogue::Greeting(Personality::Sociable))
    );
    sim.step(&[Help(mio)]).unwrap();
    assert!(matches!(
        sim.reply(0, Help(mio)),
        Some(Dialogue::Offer {
            kind: ItemKind::Blade,
            ..
        })
    ));
    // Heard, but not for this actor yet.
    assert_eq!(sim.shared_news(MIO, 0), None);
    give(&mut sim, MIO);
    sim.step(&[Greet(mio)]).unwrap();
    assert_eq!(sim.reply(0, Greet(mio)), Some(Dialogue::Trusted));
    sim.step(&[Help(mio)]).unwrap();
    let news = sim.shared_news(MIO, 0).unwrap();
    assert_eq!(Some(news), sim.residents()[MIO].routine.heard.last());
    assert_eq!(sim.residents()[news.witness].profile.name, "Ren");
    assert_eq!(sim.shared_news(MIO, 1), None);
    assert_eq!(sim.shared_news(usize::MAX, 0), None);
    let digest = sim.digest().unwrap();
    assert_eq!(
        sim.reply(0, Help(mio)),
        Some(Dialogue::NewsCraft {
            witness: "Ren",
            maker: 0,
            quality: pot.provenance.unwrap().quality
        })
    );
    assert_eq!(sim.digest().unwrap(), digest);
}
