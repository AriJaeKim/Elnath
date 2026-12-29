//! Directed standing and hearsay. A resident learns of an event by living it
//! or by being told at the plaza. Nothing else spreads knowledge.
use crate::{Episode, Event, Routine, WorldClock};
use serde::{Deserialize, Serialize};

/// Trust and reputation are capped per person, in either direction.
pub const MAX_TRUST: u32 = 100;
pub const MAX_REPUTATION: i32 = 20;
/// A resident tells what they know to anyone they trust this much.
pub const CONFIDE_TRUST: u32 = 2;
/// Passive trust decays by this many points per elapsed in-game day (`MECHANICS_LOCK.md` #8).
pub const TRUST_DECAY_PER_DAY: u32 = 1;
/// Passive trust decay never drops an established bond below this floor (`MECHANICS_LOCK.md` #8).
pub const TRUST_DECAY_FLOOR: u32 = 2;

/// Lazy O(1) integer trust decay (`MECHANICS_LOCK.md` #8): `-1` per elapsed
/// in-game day down to [`TRUST_DECAY_FLOOR`] (`2`).
///
/// Bonds with `stored_trust <= TRUST_DECAY_FLOOR` (including `0` or `1`) are
/// returned unchanged so passive decay never raises low trust upward.
pub const fn decayed_trust(stored_trust: u32, last_seen_day: u64, current_day: u64) -> u32 {
    if stored_trust <= TRUST_DECAY_FLOOR {
        return stored_trust;
    }
    let elapsed_days = current_day.saturating_sub(last_seen_day);
    if elapsed_days == 0 {
        return stored_trust;
    }
    let decay_u64 = elapsed_days.saturating_mul(TRUST_DECAY_PER_DAY as u64);
    let decay = if decay_u64 > u32::MAX as u64 {
        u32::MAX
    } else {
        decay_u64 as u32
    };
    let reduced = stored_trust.saturating_sub(decay);
    if reduced < TRUST_DECAY_FLOOR {
        TRUST_DECAY_FLOOR
    } else {
        reduced
    }
}
/// Each resident keeps this many pieces of hearsay. The oldest is forgotten first.
pub const MAX_HEARSAY: usize = 16;
/// News is retold this many times at most, counting the witness's own telling.
pub const MAX_HOPS: u8 = 3;
/// News is passed on for this many days, counting the day it happened.
pub const GOSSIP_DAYS: u64 = 2;
/// A crafted gift of at least this quality is worth talking about.
pub const NOTEWORTHY_QUALITY: u8 = 44;
/// Seconds together at the plaza for one point of trust in a neighbour.
pub(crate) const TRUST_SECONDS: u32 = 5;
/// Greetings pressed on a resident who is already attending, since the last
/// favour or gift, before they ask for space.
pub(crate) const PATIENCE_GREETINGS: u32 = 3;
/// Good repute holds a resident's attention like a favour, per this many points.
pub(crate) const REPUTATION_PER_FAVOUR: i32 = 2;

/// What a resident has decided to allow one person. Set by events, never inferred.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Boundaries {
    /// Tells this person what they have seen and heard.
    pub confides: bool,
    /// Ignores this person's greetings until this day begins. Zero is no limit.
    /// Residents set it for players only.
    pub space_until: u64,
}

impl Boundaries {
    pub(crate) fn valid(&self, trust: u32, day: u64) -> bool {
        (!self.confides || trust >= CONFIDE_TRUST) && self.space_until <= day.saturating_add(1)
    }
}

/// Secondhand knowledge: what `teller` said happened to `witness`. Both are
/// resident slots. The witness lived the episode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeardFrom {
    pub teller: usize,
    pub witness: usize,
    /// One when the witness told it, one more for each retelling.
    pub hops: u8,
    /// The tick it was heard on.
    pub heard: u64,
    pub episode: Episode,
}

/// Whether a memory is worth telling a neighbour.
pub fn noteworthy(event: Event) -> bool {
    match event {
        Event::ReceivedGift { item, .. } => item
            .provenance
            .is_some_and(|made| made.quality >= NOTEWORTHY_QUALITY),
        Event::FilledCommission { .. }
        | Event::HelpedByPlayer(_)
        | Event::RelievedByPlayer(_)
        | Event::AskedForSpace(_)
        | Event::ShelteredFromStorm
        | Event::RelievedShortage => true,
        Event::SoldAtMarket { .. }
        | Event::MetPlayer(_)
        | Event::Befriended(_)
        | Event::GatheredAtPlaza => false,
    }
}

/// How much an event changes what anyone who knows of it thinks of `actor`.
pub(crate) fn esteem(event: Event, actor: usize) -> i32 {
    match event {
        Event::ReceivedGift { from, item } => {
            // The giver and the maker each get the credit, and may be one player.
            let made = item.provenance.is_some_and(|made| made.maker_id == actor);
            i32::from(from == actor) + i32::from(made)
        }
        Event::SoldAtMarket { buyer, .. } if buyer == actor => 1,
        Event::FilledCommission { from, .. } if from == actor => 2,
        Event::HelpedByPlayer(by) if by == actor => 1,
        Event::RelievedByPlayer(by) if by == actor => 2,
        Event::AskedForSpace(of) if of == actor => -2,
        _ => 0,
    }
}

pub(crate) fn clamp_reputation(value: i32) -> i32 {
    value.clamp(-MAX_REPUTATION, MAX_REPUTATION)
}

impl Routine {
    /// Revise what this resident thinks of every player the event involves.
    /// Hearsay sets initial standing at the first meeting or purchase.
    pub(crate) fn regard(&mut self, event: Event) {
        for (&actor, person) in &mut self.people {
            person.reputation = clamp_reputation(person.reputation + esteem(event, actor));
        }
    }

    /// The reputation a player has with this resident before they meet.
    pub(crate) fn preceded(&self, actor: usize) -> i32 {
        clamp_reputation(
            self.heard
                .iter()
                .map(|heard| esteem(heard.episode.event, actor))
                .sum(),
        )
    }

    /// What this resident would tell a player. Empty until they confide in them.
    pub fn confidences(&self, actor: usize) -> &[HeardFrom] {
        match self.people.get(&actor) {
            Some(person) if person.boundaries.confides => &self.heard,
            _ => &[],
        }
    }

    /// Firsthand trust in neighbours and players. The settlement's morale is its mean.
    pub fn goodwill(&self) -> u64 {
        let neighbours = self.neighbours.values().map(|bond| u64::from(bond.trust));
        let people = self.people.values().map(|person| u64::from(person.trust));
        neighbours.chain(people).sum()
    }

    /// Firsthand trust in neighbours and players at `current_day`, applying O(1)
    /// lazy trust decay (`MECHANICS_LOCK.md` #8) without mutating stored state.
    pub fn goodwill_at(&self, current_day: u64) -> u64 {
        let neighbours = self
            .neighbours
            .values()
            .map(|bond| u64::from(bond.effective_trust(current_day)));
        let people = self
            .people
            .values()
            .map(|person| u64::from(person.effective_trust(current_day)));
        neighbours.chain(people).sum()
    }

    /// Effective trust toward `actor` at `current_day` with O(1) lazy decay (`MECHANICS_LOCK.md` #8).
    pub fn effective_trust(&self, actor: usize, current_day: u64) -> u32 {
        self.people
            .get(&actor)
            .map_or(0, |person| person.effective_trust(current_day))
    }

    /// One recent piece of news for a plaza partner this resident confides in.
    /// The choice rotates each second and never depends on what the listener knows.
    pub(crate) fn tell(
        &self,
        me: usize,
        to: usize,
        tick: u64,
        clock: &WorldClock,
    ) -> Option<HeardFrom> {
        if !self.neighbours.get(&to)?.boundaries.confides {
            return None;
        }
        let recent = |episode: &Episode| episode.day.saturating_add(GOSSIP_DAYS) > clock.day;
        let own = self
            .episodes
            .iter()
            .filter(|episode| recent(episode) && noteworthy(episode.event))
            .map(|&episode| (me, 1, episode));
        // Never the listener's own story, and never back to whoever told it.
        let retold = self
            .heard
            .iter()
            .filter(|heard| {
                heard.hops < MAX_HOPS
                    && heard.witness != to
                    && heard.teller != to
                    && recent(&heard.episode)
            })
            .map(|heard| (heard.witness, heard.hops + 1, heard.episode));
        let mut news = own.chain(retold);
        let count = news.clone().count().max(1) as u64;
        let second = tick / u64::from(crate::TICKS_PER_SECOND);
        let (witness, hops, episode) = news.nth((second % count) as usize)?;
        Some(HeardFrom {
            teller: me,
            witness,
            hops,
            heard: tick,
            episode,
        })
    }

    /// Keep news from a plaza partner, once, with whoever told it first.
    pub(crate) fn hear(&mut self, me: usize, news: HeardFrom) {
        let known = |heard: &HeardFrom| {
            heard.witness == news.witness
                && heard.episode.day == news.episode.day
                && heard.episode.event == news.episode.event
        };
        if news.witness == me || self.heard.iter().any(known) {
            return;
        }
        if self.heard.len() == MAX_HEARSAY {
            self.heard.remove(0);
        }
        self.heard.push(news);
        self.regard(news.episode.event);
        // Being confided in earns the teller trust. Pitching in earns the
        // witness a name with those who know them.
        if let Some(bond) = self.neighbours.get_mut(&news.teller) {
            bond.apply_trust_decay(news.heard / crate::DAY_TICKS);
            bond.trust = (bond.trust + 1).min(MAX_TRUST);
            bond.boundaries.confides |= bond.trust >= CONFIDE_TRUST;
        }
        if news.episode.event == Event::RelievedShortage
            && let Some(bond) = self.neighbours.get_mut(&news.witness)
        {
            bond.reputation = clamp_reputation(bond.reputation + 1);
        }
    }

    pub(crate) fn hearsay_valid(
        &self,
        actors: usize,
        residents: usize,
        tick: u64,
        day: u64,
    ) -> bool {
        self.heard.len() <= MAX_HEARSAY
            && self.heard.iter().all(|heard| {
                heard.teller < residents
                    && heard.witness < residents
                    && (1..=MAX_HOPS).contains(&heard.hops)
                    && (heard.hops == 1) == (heard.teller == heard.witness)
                    && heard.heard <= tick
                    && heard.episode.day <= day
                    && noteworthy(heard.episode.event)
                    && heard.episode.event.valid(actors, residents, tick)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CraftedProvenance, Item, ItemKind, TimeOfDay, Weather};

    const SECOND: u64 = crate::TICKS_PER_SECOND as u64;

    fn on(day: u64) -> WorldClock {
        WorldClock {
            day,
            second_of_day: 0,
            time: TimeOfDay::Dusk,
            weather: Weather::Clear,
        }
    }

    fn pot(maker_id: usize, quality: u8) -> Item {
        Item {
            kind: ItemKind::Pot,
            provenance: Some(CraftedProvenance {
                streak: 0,
                maker_id: crate::Maker::Actor(maker_id),
                tick_crafted: 1,
                quality,
                skill_level: 1,
            }),
            purity: 0,
            craft_stamp: None,
        }
    }

    /// Residents `a` and `b` spend `seconds` together at the plaza.
    fn talk(routines: &mut [Routine], a: usize, b: usize, seconds: u32, tick: u64) {
        for _ in 0..seconds {
            routines[a].chat(b, tick, &on(0));
            routines[b].chat(a, tick, &on(0));
        }
    }

    #[test]
    fn news_reaches_only_those_told_and_names_its_teller() {
        let now = on(0);
        let mut town = vec![Routine::default(); 5];
        // Actor 1 made the pot and actor 0 gave it to resident 0.
        let gift = Event::ReceivedGift {
            from: 0,
            item: pot(1, NOTEWORTHY_QUALITY),
        };
        town[0].receive(0, pot(1, NOTEWORTHY_QUALITY), SECOND, &now, None);
        let witnessed = *town[0].episodes.last().unwrap();
        assert_eq!(witnessed.event, gift);
        // Nine seconds together is not yet a confidence.
        talk(
            &mut town,
            0,
            1,
            TRUST_SECONDS * CONFIDE_TRUST - 1,
            2 * SECOND,
        );
        assert_eq!(town[0].tell(0, 1, 2 * SECOND, &now), None);
        talk(&mut town, 0, 1, 1, 3 * SECOND);
        assert!(town[0].neighbours[&1].boundaries.confides);
        let first = town[0].tell(0, 1, 3 * SECOND, &now).unwrap();
        let told = |teller, hops, heard| HeardFrom {
            teller,
            witness: 0,
            hops,
            heard,
            episode: witnessed,
        };
        assert_eq!(first, told(0, 1, 3 * SECOND));
        town[1].hear(1, first);
        town[1].hear(1, first);
        assert_eq!(town[1].heard, [first]);
        // Being told earns the teller trust, one way.
        assert_eq!(
            town[1].neighbours[&0].trust,
            town[0].neighbours[&1].trust + 1
        );
        // Hearing of a player is not meeting them.
        assert!(town[1].people.is_empty());
        // Nobody else knows, and the witness has no one else to tell.
        assert!(town[2..].iter().all(|routine| routine.heard.is_empty()));
        assert_eq!(town[0].tell(0, 2, 3 * SECOND, &now), None);
        // The listener never hears their own story back.
        assert_eq!(town[1].tell(1, 0, 3 * SECOND, &now), None);

        // Retold, the news keeps its witness and counts the tellings.
        talk(&mut town, 1, 2, 10, 4 * SECOND);
        let second = town[1].tell(1, 2, 4 * SECOND, &now).unwrap();
        assert_eq!(second, told(1, 2, 4 * SECOND));
        town[2].hear(2, second);
        talk(&mut town, 2, 3, 10, 5 * SECOND);
        let third = town[2].tell(2, 3, 5 * SECOND, &now).unwrap();
        assert_eq!(third, told(2, MAX_HOPS, 5 * SECOND));
        town[3].hear(3, third);
        // A third telling is the last.
        talk(&mut town, 3, 4, 10, 6 * SECOND);
        assert_eq!(town[3].tell(3, 4, 6 * SECOND, &now), None);
        assert!(town[4].heard.is_empty());
        // Old news is dropped from conversation.
        assert!(
            town[0]
                .tell(0, 1, 7 * SECOND, &on(GOSSIP_DAYS - 1))
                .is_some()
        );
        assert_eq!(town[0].tell(0, 1, 7 * SECOND, &on(GOSSIP_DAYS)), None);
        for (slot, routine) in town.iter().enumerate() {
            assert!(routine.valid(2, 5, 7 * SECOND, 0), "resident {slot}");
        }

        // A reputation precedes the giver and the maker, each for their part.
        town[2].meet(0, false, 8 * SECOND, &now);
        town[2].meet(1, false, 8 * SECOND, &now);
        assert_eq!(town[2].people[&0].reputation, 1);
        assert_eq!(town[2].people[&1].reputation, 1);
        town[4].meet(0, false, 8 * SECOND, &now);
        assert_eq!(town[4].people[&0].reputation, 0);
        // The witness saw it firsthand.
        assert_eq!(town[0].people[&0].reputation, 1);

        // What a resident has heard is told to a player only in confidence.
        assert_eq!(town[2].confidences(0), []);
        assert_eq!(town[4].confidences(0), []);
        town[2].receive(0, pot(0, 30), 9 * SECOND, &now, None);
        assert_eq!(town[2].confidences(0), [second]);
    }

    #[test]
    fn only_noteworthy_memories_are_told() {
        let gift = |item| Event::ReceivedGift { from: 0, item };
        assert!(noteworthy(gift(pot(0, NOTEWORTHY_QUALITY))));
        assert!(!noteworthy(gift(pot(0, NOTEWORTHY_QUALITY - 1))));
        assert!(!noteworthy(gift(Item::raw(ItemKind::Reed))));
        assert!(noteworthy(Event::ShelteredFromStorm));
        assert!(noteworthy(Event::RelievedShortage));
        assert!(noteworthy(Event::RelievedByPlayer(0)));
        assert!(!noteworthy(Event::MetPlayer(0)));
        assert!(!noteworthy(Event::GatheredAtPlaza));
        // An ordinary gift gives a confidant nothing to pass on.
        let mut town = vec![Routine::default(); 2];
        town[0].receive(0, pot(0, 30), SECOND, &on(0), None);
        talk(&mut town, 0, 1, 10, 2 * SECOND);
        assert_eq!(town[0].tell(0, 1, 2 * SECOND, &on(0)), None);
    }

    #[test]
    fn a_pestered_resident_asks_for_a_day_of_space() {
        let mut routine = Routine::default();
        let now = on(3);
        routine.meet(0, false, SECOND, &now);
        // Three more greetings pressed on a resident already listening.
        for _ in 0..PATIENCE_GREETINGS - 1 {
            routine.meet(0, false, SECOND, &now);
            assert_eq!(routine.responding_to, Some(0));
        }
        routine.meet(0, false, SECOND, &now);
        let person = &routine.people[&0];
        assert_eq!(person.boundaries.space_until, 4);
        assert_eq!((person.greetings, person.reputation), (4, -2));
        assert_eq!(routine.responding_to, None);
        let asked = routine.episodes.last().unwrap().event;
        assert_eq!(asked, Event::AskedForSpace(0));
        assert!(routine.valid(1, 1, SECOND, 3));
        // Greetings are noticed and go unanswered until the next day.
        routine.meet(0, false, 2 * SECOND, &now);
        assert_eq!(routine.responding_to, None);
        assert_eq!(routine.people[&0].greetings, 5);
        assert_eq!(routine.people[&0].last_seen, SECOND);
        let mut later = routine.clone();
        later.meet(0, false, 3 * SECOND, &on(4));
        assert_eq!(later.responding_to, Some(0));
        // A favour is welcome at once and ends the matter.
        routine.meet(0, true, 3 * SECOND, &now);
        assert_eq!(routine.responding_to, Some(0));
        assert_eq!(routine.people[&0].boundaries.space_until, 0);
        // Other players were never refused.
        routine.meet(1, false, 3 * SECOND, &now);
        assert_eq!(routine.responding_to, Some(1));
    }

    #[test]
    fn unanswered_greeting_leaves_the_other_speaker_in_place() {
        let now = on(3);
        for (a, b) in [(0, 1), (1, 0)] {
            let traces = [
                (
                    [a, a, a, a, b, a],
                    [Some(a), Some(a), Some(a), None, Some(b), Some(b)],
                    (5, 0, 4, -2, 3),
                    (1, 0, 0, 0, 5),
                ),
                (
                    [a, a, a, b, a, a],
                    [Some(a), Some(a), Some(a), Some(b), Some(a), None],
                    (5, 0, 4, -2, 5),
                    (1, 0, 0, 0, 4),
                ),
            ];
            for (actors, responses, expected_a, expected_b) in traces {
                let mut routine = Routine::default();
                let seen: [Option<usize>; 6] = std::array::from_fn(|i| {
                    routine.meet(actors[i], false, i as u64 + 1, &now);
                    routine.responding_to
                });
                assert_eq!(seen, responses, "greetings {actors:?}");
                for (actor, expected) in [(a, expected_a), (b, expected_b)] {
                    let person = &routine.people[&actor];
                    assert_eq!(
                        (
                            person.greetings,
                            person.pestered,
                            person.boundaries.space_until,
                            person.reputation,
                            person.last_seen,
                        ),
                        expected,
                        "actor {actor} after {actors:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn hearsay_is_bounded_and_forgets_the_oldest() {
        let mut routine = Routine::default();
        let news = |day| HeardFrom {
            teller: 1,
            witness: 1,
            hops: 1,
            heard: day,
            episode: Episode {
                day,
                time: TimeOfDay::Dusk,
                weather: Weather::Clear,
                event: Event::ShelteredFromStorm,
            },
        };
        for day in 0..MAX_HEARSAY as u64 + 3 {
            routine.hear(0, news(day));
        }
        assert_eq!(routine.heard.len(), MAX_HEARSAY);
        assert_eq!(routine.heard[0], news(3));
        // Their own story told back is not news.
        let mut own = news(99);
        own.witness = 0;
        routine.hear(0, own);
        assert!(!routine.heard.contains(&own));
    }

    #[test]
    fn lazy_trust_decay_floors_at_two_and_never_raises_low_trust() {
        assert_eq!(TRUST_DECAY_PER_DAY, 1);
        assert_eq!(TRUST_DECAY_FLOOR, 2);

        // Pure O(1) decay math across short, long, and extreme intervals.
        assert_eq!(decayed_trust(10, 0, 0), 10);
        assert_eq!(decayed_trust(10, 0, 1), 9);
        assert_eq!(decayed_trust(10, 0, 7), 3);
        assert_eq!(decayed_trust(10, 0, 8), 2);
        assert_eq!(decayed_trust(10, 0, 500), 2);
        assert_eq!(decayed_trust(MAX_TRUST, 0, u64::MAX), 2);
        // Backwards clock never increases trust.
        assert_eq!(decayed_trust(10, 5, 2), 10);
        // Players below the floor are never mutated upward.
        for low in [0, 1] {
            for elapsed in [0, 1, 10, 10_000, u64::MAX] {
                assert_eq!(decayed_trust(low, 0, elapsed), low);
            }
        }
        assert_eq!(decayed_trust(2, 0, 10_000), 2);

        // Routine-level lazy read and on-interaction materialization.
        let mut routine = Routine::default();
        // Actor 0 earns trust 1 (raw reed): stays 1 across 50 days, never raised to 2.
        routine.receive(0, Item::raw(ItemKind::Reed), SECOND, &on(0), None);
        assert_eq!(routine.effective_trust(0, 0), 1);
        assert_eq!(routine.effective_trust(0, 50), 1);
        // Actor 1 earns trust 6 (three fine pots, quality 44 -> +2 trust each):
        // decays -1/day down to floor 2.
        for step in 1..=3_u64 {
            routine.receive(1, pot(1, NOTEWORTHY_QUALITY), step * SECOND, &on(0), None);
        }
        assert_eq!(routine.effective_trust(1, 0), 6);
        assert_eq!(routine.effective_trust(1, 2), 4);
        assert_eq!(routine.effective_trust(1, 4), 2);
        assert_eq!(routine.effective_trust(1, 100), 2);
        // Goodwill reflects lazy decay without mutating stored entries.
        assert_eq!(routine.goodwill_at(0), 7);
        assert_eq!(routine.goodwill_at(2), 5);
        assert_eq!(routine.goodwill_at(100), 3);

        // Greeting actor 1 on day 100 materializes decay to floor 2 rather than
        // snapping back up to 6 when last_seen advances.
        let day100 = 100 * crate::DAY_TICKS + SECOND;
        routine.meet(1, false, day100, &on(100));
        assert_eq!(routine.effective_trust(1, 100), 2);
        assert!(routine.people[&1].boundaries.confides);
        // A raw gift on day 100 builds from the decayed floor (2 + 1 = 3).
        routine.receive(
            1,
            Item::raw(ItemKind::Reed),
            day100 + SECOND,
            &on(100),
            None,
        );
        assert_eq!(routine.effective_trust(1, 100), 3);
        assert_eq!(routine.effective_trust(1, 101), 2);
        assert!(routine.valid(2, 1, day100 + SECOND, 100));

        // Greeting actor 0 on day 100 never raises trust 1 upward.
        routine.meet(0, false, day100 + 2 * SECOND, &on(100));
        assert_eq!(routine.effective_trust(0, 100), 1);

        // Neighbour bonds also decay lazily down to floor 2 on read and on chat.
        for s in 1..=20 {
            routine.chat(2, s * SECOND, &on(0));
        }
        assert_eq!(routine.neighbours[&2].effective_trust(0), 4);
        assert_eq!(routine.neighbours[&2].effective_trust(1), 3);
        assert_eq!(routine.neighbours[&2].effective_trust(50), 2);
        routine.chat(2, day100, &on(100));
        assert_eq!(routine.neighbours[&2].trust, 2);
        assert_eq!(routine.neighbours[&2].effective_trust(100), 2);
    }
}
