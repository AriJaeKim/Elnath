use crate::{Background, Memory, Motivation, Npc, Personality, TICKS_PER_SECOND};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A compressed local day. Needs age in simulation seconds, never wall time.
pub const DAY_SECONDS: u64 = 240;
const RESPONSE_TICKS: u64 = 5 * TICKS_PER_SECOND as u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Goal {
    Work,
    Gather,
    Socialize,
    Explore,
    Rest,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relationship {
    pub favours: u32,
    pub greetings: u32,
    pub last_seen: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Routine {
    pub goal: Goal,
    pub people: BTreeMap<usize, Relationship>,
    pub responding_to: Option<usize>,
    /// Material carried home from gathering or supplied by a helper.
    pub supplies: u16,
    pub goods_made: u32,
    pub completed: [u32; 5],
    needs: [u16; 5],
    active_seconds: u8,
}

impl Default for Routine {
    fn default() -> Self {
        Self {
            goal: Goal::Work,
            people: BTreeMap::new(),
            responding_to: None,
            supplies: 0,
            goods_made: 0,
            completed: [0; 5],
            needs: [0; 5],
            active_seconds: 0,
        }
    }
}

impl Routine {
    pub(crate) fn valid(&self, actors: usize, tick: u64) -> bool {
        self.active_seconds < 5
            && self
                .people
                .iter()
                .all(|(&i, p)| i < actors && p.last_seen <= tick)
            && self
                .responding_to
                .is_none_or(|i| self.people.contains_key(&i))
    }

    pub(crate) fn meet(&mut self, actor: usize, helped: bool, tick: u64) {
        let person = self.people.entry(actor).or_default();
        person.last_seen = tick;
        if helped {
            person.favours = person.favours.saturating_add(1);
            self.supplies = self.supplies.saturating_add(1);
            self.needs[Goal::Gather as usize] = 0;
        } else {
            person.greetings = person.greetings.saturating_add(1);
        }
        self.responding_to = Some(actor);
        self.select(Goal::Socialize);
    }

    fn select(&mut self, goal: Goal) {
        if self.goal != goal {
            self.goal = goal;
            self.active_seconds = 0;
        }
    }

    /// Age unmet needs, rewarding actual time spent at the destination.
    pub(crate) fn decide(&mut self, npc: &Npc, tick: u64, arrived: bool) {
        use Goal::*;
        let second = tick / u64::from(TICKS_PER_SECOND);
        for need in &mut self.needs {
            *need = need.saturating_add(1);
        }
        if arrived && tick > 0 {
            self.active_seconds += 1;
            if self.active_seconds == 5 {
                let i = self.goal as usize;
                self.completed[i] = self.completed[i].saturating_add(1);
                match self.goal {
                    Gather => self.supplies = self.supplies.saturating_add(1),
                    Work if self.supplies > 0 => {
                        self.supplies -= 1;
                        self.goods_made = self.goods_made.saturating_add(1);
                    }
                    _ => {}
                }
                self.needs[i] = 0;
                self.active_seconds = 0;
            }
        }

        if let Some(actor) = self.responding_to {
            let person = &self.people[&actor];
            // A familiar helper gets more of this resident's time.
            if tick.saturating_sub(person.last_seen)
                < RESPONSE_TICKS * (1 + u64::from(person.favours.min(2)))
            {
                return;
            }
            self.responding_to = None;
        }

        let mut scores = self.needs.map(u32::from);
        if self.supplies == 0 {
            scores[Gather as usize] += 8;
        } else {
            scores[Work as usize] += 8;
        }
        let preference = match npc.personality {
            Personality::Patient => Work,
            Personality::Curious => Explore,
            Personality::Cautious => Rest,
            Personality::Sociable => Socialize,
        };
        scores[preference as usize] += 9;
        let trade = match npc.background {
            Background::RiverPotter => Gather,
            Background::HillFarmer => Work,
            Background::TravellingSmith => Explore,
        };
        scores[trade as usize] += 6;
        let purpose = match npc.motivation {
            Motivation::RestoreCrossing => Work,
            Motivation::KeepCrossingSafe => Explore,
            Motivation::FeedNeighbours => Gather,
            Motivation::TeachAnApprentice => Socialize,
        };
        scores[purpose as usize] += 8;
        for memory in &npc.memories {
            let goal = match memory {
                Memory::Settled(_) => Socialize,
                Memory::WitnessedDelivery(_) => Explore,
            };
            scores[goal as usize] += 3;
        }
        match second % DAY_SECONDS {
            0..60 => scores[Gather as usize] += 6,
            60..150 => scores[Work as usize] += 8,
            150..190 => scores[Socialize as usize] += 10,
            _ => scores[Rest as usize] += 24,
        }
        // Finish a short activity before reconsidering; no perpetual travel lock.
        if self.active_seconds == 0 {
            self.select(
                [Work, Gather, Socialize, Explore, Rest]
                    .into_iter()
                    .max_by_key(|g| scores[*g as usize])
                    .unwrap(),
            );
        }
    }
}
