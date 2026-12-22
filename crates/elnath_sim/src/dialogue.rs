//! Read-only projections after an accepted interaction. No locale or text state.
use crate::{Event, HeardFrom, RegionIntent, Simulation};
use elnath_core::{Dialogue, Item};

impl Simulation {
    /// The one piece of news a resident would pass on to this actor. `reply`
    /// words it and the zone server sends its witness slot.
    pub fn shared_news(&self, resident: usize, actor: usize) -> Option<&HeardFrom> {
        self.residents()
            .get(resident)?
            .routine
            .confidences(actor)
            .last()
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
