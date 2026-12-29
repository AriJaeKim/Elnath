//! Read-only projections after an accepted interaction. No locale or text state.
use crate::{Event, GOSSIP_DAYS, HeardFrom, RegionIntent, Simulation};
use elnath_core::{Dialogue, Item};

/// Whether a hearsay item is still within [`GOSSIP_DAYS`] and has a dialogue
/// wording in [`Simulation::reply`].
pub(crate) fn is_fresh_wordable_news(news: &HeardFrom, day: u64) -> bool {
    if news.episode.day.saturating_add(GOSSIP_DAYS) <= day {
        return false;
    }
    match news.episode.event {
        Event::ReceivedGift { item, .. } | Event::FilledCommission { item, .. } => item
            .provenance
            .is_some_and(|stamp| matches!(stamp.maker_id, crate::Maker::Actor(_))),
        Event::HelpedByPlayer(_)
        | Event::ShelteredFromStorm
        | Event::RelievedShortage
        | Event::RelievedByPlayer(_)
        | Event::AskedForSpace(_) => true,
        _ => false,
    }
}

impl Simulation {
    /// The one piece of news a resident would pass on to this actor. `reply`
    /// words it and the zone server sends its witness slot.
    ///
    /// Skips expired gossip (past [`GOSSIP_DAYS`]), non-wordable items, and news
    /// already delivered on an earlier `Help`, so unrelated or repeated news
    /// cannot permanently shadow an active daily commission [`Dialogue::Offer`].
    pub fn shared_news(&self, resident: usize, actor: usize) -> Option<&HeardFrom> {
        let routine = &self.residents().get(resident)?.routine;
        let person = routine.people.get(&actor)?;
        if !person.boundaries.confides {
            return None;
        }
        let day = self.clock().day;
        let latest = routine
            .heard
            .iter()
            .rev()
            .find(|news| is_fresh_wordable_news(news, day))?;
        if person.news_already_shared(latest.heard) {
            return None;
        }
        Some(latest)
    }

    pub fn reply(&self, actor: usize, action: RegionIntent) -> Option<Dialogue<'_>> {
        use Dialogue::*;
        let (RegionIntent::Greet(id) | RegionIntent::Help(id)) = action else {
            return None;
        };
        let slot = self.slot(id)?;
        let resident = &self.residents()[slot];
        let routine = &resident.routine;
        let person = routine.people.get(&actor).filter(|person| person.met())?;
        if person.boundaries.space_until > self.clock().day {
            return None;
        }
        if matches!(action, RegionIntent::Greet(_)) {
            return Some(if person.reputation < 0 {
                Guarded
            } else if person.boundaries.confides {
                Trusted
            } else {
                Greeting(resident.profile.personality)
            });
        }
        if let Some(news) = self.shared_news(slot, actor) {
            let witness = self.residents().get(news.witness)?.profile.name.as_str();
            match news.episode.event {
                Event::ReceivedGift { item, .. } | Event::FilledCommission { item, .. } => {
                    if let Some(stamp) = item.provenance
                        && let crate::Maker::Actor(maker) = stamp.maker_id
                    {
                        return Some(NewsCraft {
                            witness,
                            maker,
                            quality: stamp.quality,
                        });
                    }
                }
                Event::HelpedByPlayer(_) => return Some(NewsHelp { witness }),
                Event::ShelteredFromStorm => return Some(NewsStorm { witness }),
                Event::RelievedShortage | Event::RelievedByPlayer(_) => {
                    return Some(NewsSupplies { witness });
                }
                Event::AskedForSpace(_) => return Some(NewsSpace { witness }),
                _ => {}
            }
        }
        if let Some(order) = self.commission(slot) {
            return Some(Offer {
                kind: order.kind,
                minimum_quality: order.minimum_quality,
            });
        }
        Some(Help {
            favours: person.favours,
        })
    }
}

impl crate::Resident {
    pub fn gift_reply(&self, actor: usize, item: Item) -> Dialogue<'static> {
        let Some(stamp) = item.provenance else {
            return Dialogue::Thanks;
        };
        if self
            .routine
            .episodes
            .iter()
            .any(|e| e.event == Event::FilledCommission { from: actor, item })
        {
            Dialogue::OrderFilled {
                quality: stamp.quality,
            }
        } else {
            Dialogue::Gift {
                quality: stamp.quality,
                skill_level: stamp.skill_level,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Background, Building, BuildingKind, DAY_SECONDS, DAY_TICKS, LotId, Memory, Motivation, Npc,
        NpcId, Paving, Personality, PositionMm, Region, RegionId, Settlement, TICKS_PER_SECOND,
        WEATHER_PERIOD_SECONDS, Weather, WorldBundle, WorldClock,
    };

    #[test]
    fn gift_reply_requires_the_same_giver_and_exact_piece() {
        let bundle = two_resident_bundle(fair_seed());
        let mut r = Simulation::new(&bundle, 2).unwrap().residents()[0].clone();
        let p = Item::crafted(
            elnath_core::ItemKind::Pot,
            elnath_core::Maker::Actor(0),
            10,
            2,
            0,
        );
        let q = Item::crafted(
            elnath_core::ItemKind::Pot,
            elnath_core::Maker::Actor(0),
            11,
            2,
            0,
        );
        let raw = Item::raw(elnath_core::ItemKind::Reed);
        let filled = Event::FilledCommission { from: 0, item: p };
        let gifted = Event::ReceivedGift { from: 0, item: p };
        let gift = Dialogue::Gift {
            quality: 58,
            skill_level: 2,
        };
        let order_filled = Dialogue::OrderFilled { quality: 58 };

        let cases = [
            (vec![], 0, p, gift),
            (vec![gifted], 0, p, gift),
            (vec![filled], 0, p, order_filled),
            (vec![filled], 1, p, gift),
            (vec![filled], 0, q, gift),
            (vec![filled], 1, q, gift),
            (vec![filled, gifted], 0, p, order_filled),
            (vec![filled, gifted], 0, raw, Dialogue::Thanks),
        ];
        for (row, (events, actor, item, expected)) in cases.into_iter().enumerate() {
            r.routine.episodes = events
                .into_iter()
                .map(|event| crate::Episode {
                    day: 1,
                    time: crate::TimeOfDay::Dawn,
                    weather: Weather::Breeze,
                    event,
                })
                .collect();
            assert_eq!(r.gift_reply(actor, item), expected, "row {}", row + 1);
        }
    }

    fn fair_seed() -> u64 {
        (0..10_000)
            .find(|&seed| {
                (0..2 * DAY_SECONDS / WEATHER_PERIOD_SECONDS).all(|p| {
                    WorldClock::at_second(seed, p * WEATHER_PERIOD_SECONDS).weather
                        <= Weather::Breeze
                })
            })
            .unwrap()
    }

    fn two_resident_bundle(seed: u64) -> WorldBundle {
        let id = RegionId { seed, x: 0, z: 0 };
        let lot0 = LotId {
            region: id,
            slot: 0,
        };
        let lot1 = LotId {
            region: id,
            slot: 1,
        };
        WorldBundle::new(Region {
            schema: 2,
            generator: 2,
            id,
            side: 4,
            spacing_mm: 4_000,
            water_mm: vec![None; 16],
            heights_mm: vec![0; 16],
            biome_weights: vec![[255, 0, 0, 0]; 16],
            scatter: Vec::new(),
            settlement: Settlement {
                centre: PositionMm([6_000, 0, 6_000]),
                plaza: Some(Paving {
                    centre: PositionMm([6_000, 0, 8_000]),
                    size_xz_mm: [4_000; 2],
                }),
                roads: Vec::new(),
                buildings: vec![
                    Building {
                        id: lot0,
                        base: PositionMm([4_000, 0, 4_000]),
                        kind: BuildingKind::Cottage,
                        size_mm: [1_000; 3],
                        layers: Vec::new(),
                        resident: elnath_core::Resident {
                            npc: Npc {
                                id: NpcId::Resident(lot0),
                                personality: Personality::Sociable,
                                background: Background::RiverPotter,
                                motivation: Motivation::TeachAnApprentice,
                                memories: vec![Memory::Settled(lot0)],
                            },
                            name: "Ren".to_string(),
                            secondary_trait: Personality::Sociable,
                            history: "Keeps the kiln.".to_string(),
                            daily_drive: "Fires clay.".to_string(),
                            home: lot0,
                            workplace: lot0,
                        },
                    },
                    Building {
                        id: lot1,
                        base: PositionMm([8_000, 0, 4_000]),
                        kind: BuildingKind::Forge,
                        size_mm: [1_000; 3],
                        layers: Vec::new(),
                        resident: elnath_core::Resident {
                            npc: Npc {
                                id: NpcId::Resident(lot1),
                                personality: Personality::Sociable,
                                background: Background::TravellingSmith,
                                motivation: Motivation::TeachAnApprentice,
                                memories: vec![Memory::Settled(lot1)],
                            },
                            name: "Mio".to_string(),
                            secondary_trait: Personality::Sociable,
                            history: "Keeps the forge.".to_string(),
                            daily_drive: "Shapes blades.".to_string(),
                            home: lot1,
                            workplace: lot1,
                        },
                    },
                ],
            },
        })
        .unwrap()
    }

    fn catch(sim: &mut Simulation, slot: usize) {
        for _ in 0..60 * u64::from(TICKS_PER_SECOND) {
            let [px, _, pz] = sim.actor(0).unwrap().0;
            let [rx, _, rz] = sim.residents()[slot].position().0;
            let (dx, dz) = (i64::from(rx - px), i64::from(rz - pz));
            let dist = (dx * dx + dz * dz).isqrt();
            if dist <= 1_200 {
                return;
            }
            let step = dist.min(i64::from(crate::MM_PER_TICK));
            sim.step(&[RegionIntent::Move([
                (dx * step / dist) as i16,
                0,
                (dz * step / dist) as i16,
            ])])
            .unwrap();
        }
        panic!("never caught resident {slot}");
    }

    #[test]
    fn unrelated_later_shared_news_never_permanently_shadows_active_offer() {
        let bundle = two_resident_bundle(fair_seed());
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        let ren_id = sim.residents()[0].profile.id;
        let mio_id = sim.residents()[1].profile.id;
        let expected_order = sim.commission(1).unwrap();

        // Actor 0 earns Mio's confidence (2 reeds -> trust 2) and observes Mio's Offer.
        let gather_ticks = sim.task_ticks(0, crate::Task::Gather).unwrap();
        for _ in 0..2 * gather_ticks {
            sim.step(&[RegionIntent::Gather]).unwrap();
        }
        catch(&mut sim, 1);
        sim.step(&[RegionIntent::Gift(mio_id, 0)]).unwrap();
        sim.step(&[RegionIntent::Gift(mio_id, 0)]).unwrap();
        assert!(sim.residents()[1].routine.people[&0].boundaries.confides);
        assert_eq!(
            sim.reply(0, RegionIntent::Help(mio_id)),
            Some(Dialogue::Offer {
                kind: expected_order.kind,
                minimum_quality: expected_order.minimum_quality,
            })
        );

        // Now create an unrelated news event on Ren and let plaza gossip carry it to Mio.
        catch(&mut sim, 0);
        sim.step(&[RegionIntent::Help(ren_id)]).unwrap();
        for _ in 0..DAY_TICKS {
            if !sim.residents()[1].routine.heard.is_empty() {
                break;
            }
            sim.step(&[]).unwrap();
        }
        assert!(
            !sim.residents()[1].routine.heard.is_empty(),
            "expected Mio to hear plaza news from Ren"
        );
        let before_help_save = sim.save().unwrap();
        let order_now = sim.commission(1).unwrap();

        // Catch Mio and ask for Help: first Help shares the fresh news once,
        // and the next Help surfaces the active daily Offer (never permanently shadowed!).
        catch(&mut sim, 1);
        sim.step(&[RegionIntent::Help(mio_id)]).unwrap();
        assert_eq!(
            sim.reply(0, RegionIntent::Help(mio_id)),
            Some(Dialogue::NewsHelp { witness: "Ren" })
        );
        sim.step(&[RegionIntent::Help(mio_id)]).unwrap();
        assert_eq!(sim.shared_news(1, 0), None);
        assert_eq!(
            sim.reply(0, RegionIntent::Help(mio_id)),
            Some(Dialogue::Offer {
                kind: order_now.kind,
                minimum_quality: order_now.minimum_quality,
            })
        );

        // Save/restore preserves shared-news delivery tracking so Offer stays surfaced.
        let restored = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
        assert_eq!(
            restored.reply(0, RegionIntent::Help(mio_id)),
            Some(Dialogue::Offer {
                kind: order_now.kind,
                minimum_quality: order_now.minimum_quality,
            })
        );

        // Even without a prior Help, stale gossip past GOSSIP_DAYS never shadows Offer.
        let mut aged = Simulation::restore(&bundle, &before_help_save).unwrap();
        aged.fast_forward(aged.tick() + GOSSIP_DAYS * DAY_TICKS + u64::from(TICKS_PER_SECOND));
        let fresh_order = aged.commission(1).unwrap();
        assert_eq!(aged.shared_news(1, 0), None);
        assert_eq!(
            aged.reply(0, RegionIntent::Help(mio_id)),
            Some(Dialogue::Offer {
                kind: fresh_order.kind,
                minimum_quality: fresh_order.minimum_quality,
            })
        );
    }

    #[test]
    fn retelling_does_not_restart_news_age() {
        let episode = crate::Episode {
            day: 10,
            time: crate::TimeOfDay::Dawn,
            weather: Weather::Breeze,
            event: Event::ShelteredFromStorm,
        };
        let direct = HeardFrom {
            teller: 0,
            witness: 0,
            hops: 1,
            heard: 10 * DAY_TICKS,
            episode,
        };
        let relayed = HeardFrom {
            teller: 1,
            witness: 0,
            hops: 3,
            heard: 11 * DAY_TICKS,
            episode,
        };

        for news in [direct, relayed] {
            for (day, fresh) in [(11, true), (12, false), (13, false)] {
                assert_eq!(
                    is_fresh_wordable_news(&news, day),
                    fresh,
                    "hops {} evaluated on day {day}",
                    news.hops
                );
            }
        }
    }

    #[test]
    fn shared_news_stops_repeating_when_favours_saturate_at_u32_max() {
        let bundle = two_resident_bundle(fair_seed());
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        let ren_id = sim.residents()[0].profile.id;
        let mio_id = sim.residents()[1].profile.id;

        // Earn Mio's confidence (2 reeds -> trust 2).
        let gather_ticks = sim.task_ticks(0, crate::Task::Gather).unwrap();
        for _ in 0..2 * gather_ticks {
            sim.step(&[RegionIntent::Gather]).unwrap();
        }
        catch(&mut sim, 1);
        sim.step(&[RegionIntent::Gift(mio_id, 0)]).unwrap();
        sim.step(&[RegionIntent::Gift(mio_id, 0)]).unwrap();

        // Generate fresh plaza gossip on Ren and wait until Mio hears it.
        catch(&mut sim, 0);
        sim.step(&[RegionIntent::Help(ren_id)]).unwrap();
        for _ in 0..DAY_TICKS {
            if !sim.residents()[1].routine.heard.is_empty() {
                break;
            }
            sim.step(&[]).unwrap();
        }
        assert!(!sim.residents()[1].routine.heard.is_empty());

        // Saturate favours at u32::MAX and round-trip through a checkpoint so
        // Help cannot increment favours any further.
        sim.residents_mut()[1]
            .routine
            .people
            .get_mut(&0)
            .unwrap()
            .favours = u32::MAX;
        let saturated_bytes = sim.save().unwrap();
        let mut sim = Simulation::restore(&bundle, &saturated_bytes).unwrap();
        assert_eq!(sim.residents()[1].routine.people[&0].favours, u32::MAX);

        let order = sim.commission(1).unwrap();
        catch(&mut sim, 1);

        // First Help at u32::MAX delivers the fresh gossip once.
        sim.step(&[RegionIntent::Help(mio_id)]).unwrap();
        assert_eq!(sim.residents()[1].routine.people[&0].favours, u32::MAX);
        assert_eq!(
            sim.reply(0, RegionIntent::Help(mio_id)),
            Some(Dialogue::NewsHelp { witness: "Ren" })
        );

        // Second Help at u32::MAX MUST NOT repeat the news; daily Offer surfaces!
        sim.step(&[RegionIntent::Help(mio_id)]).unwrap();
        assert_eq!(sim.residents()[1].routine.people[&0].favours, u32::MAX);
        assert_eq!(sim.shared_news(1, 0), None);
        assert_eq!(
            sim.reply(0, RegionIntent::Help(mio_id)),
            Some(Dialogue::Offer {
                kind: order.kind,
                minimum_quality: order.minimum_quality,
            })
        );

        // Round-trip save/restore preserves delivery state at u32::MAX.
        let restored = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
        assert_eq!(restored.shared_news(1, 0), None);
        assert_eq!(
            restored.reply(0, RegionIntent::Help(mio_id)),
            Some(Dialogue::Offer {
                kind: order.kind,
                minimum_quality: order.minimum_quality,
            })
        );
    }
}
