use crate::social::{
    Boundaries, CONFIDE_TRUST, HeardFrom, MAX_REPUTATION, MAX_TRUST, PATIENCE_GREETINGS,
    REPUTATION_PER_FAVOUR, TRUST_SECONDS, decayed_trust,
};
use crate::{
    ACTIVITY_SECONDS, BUY_COST, Background, Commission, DAY_TICKS, GOALS, Goal, Item, ItemKind,
    LocalEvent, Memory, Motivation, Npc, Personality, TICKS_PER_SECOND, TimeOfDay, Weather,
    WorldClock,
};
use crate::{NpcDecisionRecord, NpcDecisionSource};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A resident attends to a player for this long per level of familiarity.
const RESPONSE_SECONDS: u64 = 5;
const RESPONSE_TICKS: u64 = RESPONSE_SECONDS * TICKS_PER_SECOND as u64;
/// Unmet needs stop growing here, so the hour and the weather keep their weight.
const NEED_CAP: u16 = 12;
/// Each resident keeps this many neighbour bonds. The weakest gives way to a newcomer.
pub const MAX_BONDS: usize = 16;
/// Each resident remembers at most this many players. The least recently seen
/// entry is evicted deterministically (canonical actor-slot tie-break), never
/// evicting the currently attended player when avoidable.
pub const MAX_KNOWN_PLAYERS: usize = 64;
/// Each resident keeps this many episodes. The oldest is forgotten first.
pub const MAX_EPISODES: usize = 32;
/// Seconds shared at the plaza before two residents count as friends.
pub const FRIEND_SECONDS: u32 = 10;
/// A crafted gift earns one more point of trust per this much quality.
const QUALITY_PER_TRUST: u8 = 25;
/// Extra trust for a gift that meets a shortage.
const SHORTAGE_GIFT_TRUST: u32 = 2;
/// Extra trust for crafted work brought to a dusk gathering.
const GATHERING_GIFT_TRUST: u32 = 1;
/// What a shortage adds to gathering and a dusk gathering to the plaza.
const SHORTAGE_GATHER_SCORE: i32 = 24;
const GATHERING_SOCIAL_SCORE: i32 = 10;
/// The most raw supplies a resident stores. Anything more is lost.
pub const MAX_RESIDENT_SUPPLIES: u16 = 64;
/// The share of a store that spoils at each midnight, in basis points and
/// rounded down: one piece in eight.
pub const DAILY_SPOILAGE_BPS: u32 = 1_250;
const BPS_SCALE: u32 = 10_000;
/// Raw material the stall keeps from every sale. Buyers still pay [`BUY_COST`].
pub const STALL_TAX_RAW: usize = 1;
/// Raw material a sale adds to the seller's store.
pub const SELLER_NET_RAW: usize = BUY_COST - STALL_TAX_RAW;

fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// What one resident knows of one player, keyed by actor slot.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relationship {
    pub favours: u32,
    pub greetings: u32,
    pub last_seen: u64,
    pub gifts: u32,
    /// Earned by gifts, more for better work. Counts as favours for attention.
    pub trust: u32,
    /// What this resident has seen and heard of the player, good or bad.
    pub reputation: i32,
    pub boundaries: Boundaries,
    /// Greetings pressed on a resident already attending, since the last favour or gift.
    pub pestered: u32,
    /// Materialized passive trust decay subtracted from `trust` by
    /// [`Self::effective_trust`], omitted when zero for legacy save parity.
    #[serde(default, skip_serializing_if = "is_zero")]
    trust_decay: u32,
    /// `(news_heard_tick, repeated)` for the newest gossip shared on a `Help`
    /// interaction, independent of `favours` so saturation at `u32::MAX` never
    /// causes gossip to repeat. `repeated == false` while being delivered on the
    /// first `Help`; a subsequent `Help` flips it to `true` so daily offers surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_shared_news: Option<(u64, bool)>,
}

impl Relationship {
    /// A stall purchase can establish reputation before any direct contact.
    pub fn met(&self) -> bool {
        self.greetings > 0 || self.favours > 0 || self.gifts > 0
    }

    /// Effective trust at `current_day` with O(1) lazy decay (`MECHANICS_LOCK.md` #8).
    pub const fn effective_trust(&self, current_day: u64) -> u32 {
        decayed_trust(
            self.trust.saturating_sub(self.trust_decay),
            self.last_seen / DAY_TICKS,
            current_day,
        )
    }

    /// Materialize lazy trust decay up to `current_day` and apply `delta` earned trust.
    pub(crate) fn add_trust(&mut self, delta: u32, current_day: u64) {
        let current = self.effective_trust(current_day);
        let target = current.saturating_add(delta).min(MAX_TRUST);
        self.trust = self.trust.max(target);
        self.trust_decay = self.trust.saturating_sub(target);
    }

    /// Materialize lazy trust decay up to `current_day` before advancing `last_seen`.
    pub(crate) fn apply_trust_decay(&mut self, current_day: u64) {
        self.add_trust(0, current_day);
    }

    /// Whether gossip heard at `heard` was already shared on an earlier `Help`.
    pub(crate) fn news_already_shared(&self, heard: u64) -> bool {
        matches!(
            self.last_shared_news,
            Some((shared_heard, true)) if heard <= shared_heard
        )
    }

    /// Record fresh gossip delivery on a `Help` interaction. The first `Help`
    /// for a given `heard` tick marks it as currently being delivered (`false`)
    /// so immediate `reply`/`shared_news` reads surface it; any subsequent
    /// `Help` marks it as already delivered (`true`) even if `favours` is
    /// saturated at `u32::MAX`.
    pub(crate) fn mark_news_shared(&mut self, heard: u64) {
        match self.last_shared_news {
            Some((shared_heard, _)) if heard <= shared_heard => {
                self.last_shared_news = Some((shared_heard, true));
            }
            _ => {
                self.last_shared_news = Some((heard, false));
            }
        }
    }
}

/// What one resident knows of another, keyed by resident slot.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bond {
    /// Seconds spent together at the plaza.
    pub seconds: u32,
    pub last_seen: u64,
    /// This resident's own trust in the neighbour. The neighbour's may differ.
    pub trust: u32,
    /// What this resident has heard of the neighbour from others.
    pub reputation: i32,
    pub boundaries: Boundaries,
}

impl Bond {
    /// Effective trust at `current_day` with O(1) lazy decay (`MECHANICS_LOCK.md` #8).
    pub const fn effective_trust(&self, current_day: u64) -> u32 {
        decayed_trust(self.trust, self.last_seen / DAY_TICKS, current_day)
    }

    /// Materialize lazy passive trust decay up to `current_day`.
    pub(crate) fn apply_trust_decay(&mut self, current_day: u64) {
        self.trust = self.effective_trust(current_day);
    }
}

/// Players are actor slots and neighbours are resident slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    MetPlayer(usize),
    HelpedByPlayer(usize),
    Befriended(usize),
    ShelteredFromStorm,
    GatheredAtPlaza,
    /// The gift itself, with its maker history, and the player who gave it.
    ReceivedGift {
        from: usize,
        item: Item,
    },
    /// Brought supplies in during a shortage.
    RelievedShortage,
    /// A player's gift met part of a shortage.
    RelievedByPlayer(usize),
    /// Told a player who kept pressing greetings to leave them be for a day.
    AskedForSpace(usize),
    FilledCommission {
        from: usize,
        item: Item,
    },
    SoldAtMarket {
        buyer: usize,
        item: Item,
        payment: ItemKind,
    },
}

impl Event {
    pub(crate) fn valid(self, actors: usize, residents: usize, tick: u64) -> bool {
        match self {
            Self::MetPlayer(i)
            | Self::HelpedByPlayer(i)
            | Self::RelievedByPlayer(i)
            | Self::AskedForSpace(i) => i < actors,
            Self::Befriended(i) => i < residents,
            Self::FilledCommission { from, item } => {
                from < actors
                    && Commission::actor_quality(item).is_some()
                    && item.valid(actors, tick)
            }
            Self::SoldAtMarket {
                buyer,
                item,
                payment,
            } => {
                buyer < actors
                    && payment.recipe().is_none()
                    && crate::ListingId::of(item).is_some()
                    && item.valid(actors, tick)
            }
            Self::ReceivedGift { from, item } => from < actors && item.valid(actors, tick),
            Self::ShelteredFromStorm | Self::GatheredAtPlaza | Self::RelievedShortage => true,
        }
    }
}

/// One remembered moment, stamped by the world clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Episode {
    pub day: u64,
    pub time: TimeOfDay,
    pub weather: Weather,
    pub event: Event,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Routine {
    pub goal: Goal,
    pub people: BTreeMap<usize, Relationship>,
    pub neighbours: BTreeMap<usize, Bond>,
    /// Oldest first. Each event is recorded at most once per day.
    pub episodes: Vec<Episode>,
    /// What neighbours have told this resident, oldest first, each with its teller.
    pub heard: Vec<HeardFrom>,
    pub responding_to: Option<usize>,
    /// Material carried home from gathering or supplied by a helper.
    pub supplies: u16,
    pub goods_made: u32,
    pub completed: [u32; 5],
    needs: [u16; 5],
    active_seconds: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    filled_day: Option<u64>,
}

impl Default for Routine {
    fn default() -> Self {
        Self {
            goal: Goal::Work,
            people: BTreeMap::new(),
            neighbours: BTreeMap::new(),
            episodes: Vec::new(),
            heard: Vec::new(),
            responding_to: None,
            supplies: 0,
            goods_made: 0,
            completed: [0; 5],
            needs: [0; 5],
            active_seconds: 0,
            filled_day: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct DecisionTime<'a> {
    pub local: Option<LocalEvent>,
    pub clock: &'a WorldClock,
    pub tick: u64,
}

impl Routine {
    pub fn has_met(&self, actor: usize) -> bool {
        self.people.get(&actor).is_some_and(Relationship::met)
    }

    /// Validate every `people` entry's per-relationship invariants regardless
    /// of map length, used both by [`Self::valid`] and before legacy trimming
    /// of pre-cap saves with `> MAX_KNOWN_PLAYERS` entries.
    pub(crate) fn people_entries_valid(&self, actors: usize, tick: u64, day: u64) -> bool {
        self.people.iter().all(|(&i, p)| {
            i < actors
                && p.last_seen <= tick
                && p.trust <= MAX_TRUST
                && p.trust_decay <= p.trust
                && (-MAX_REPUTATION..=MAX_REPUTATION).contains(&p.reputation)
                && p.boundaries
                    .valid(p.trust.saturating_sub(p.trust_decay), day)
                && p.last_shared_news
                    .is_none_or(|(heard, _)| heard <= tick && p.favours > 0)
        })
    }

    pub(crate) fn valid(&self, actors: usize, residents: usize, tick: u64, day: u64) -> bool {
        self.filled_day.is_none_or(|filled| filled <= day)
            && self.valid_receipts()
            && self.active_seconds < ACTIVITY_SECONDS
            && self.needs.iter().all(|&need| need <= NEED_CAP)
            && self.people.len() <= MAX_KNOWN_PLAYERS
            && self.people_entries_valid(actors, tick, day)
            && self.responding_to.is_none_or(|i| self.has_met(i))
            && self.neighbours.len() <= MAX_BONDS
            && self.neighbours.iter().all(|(&i, b)| {
                i < residents
                    && b.last_seen <= tick
                    && b.trust <= MAX_TRUST
                    && (-MAX_REPUTATION..=MAX_REPUTATION).contains(&b.reputation)
                    && b.boundaries.valid(b.trust, day)
                    && b.boundaries.space_until == 0
            })
            && self.episodes.len() <= MAX_EPISODES
            && self
                .episodes
                .iter()
                .all(|e| e.day <= day && e.event.valid(actors, residents, tick))
            && self.hearsay_valid(actors, residents, tick, day)
    }

    // Receipts are appended in day order and evicted oldest first. A full
    // history can lose every receipt, but never just the newest one.
    fn valid_receipts(&self) -> bool {
        let mut last = None;
        for episode in &self.episodes {
            if matches!(episode.event, Event::FilledCommission { .. }) {
                if last.is_some_and(|day| day >= episode.day) {
                    return false;
                }
                last = Some(episode.day);
            }
        }
        last.is_none() || last == self.filled_day
    }

    /// Neighbours with at least [`FRIEND_SECONDS`] of shared plaza time.
    pub fn friends(&self) -> usize {
        self.neighbours
            .values()
            .filter(|b| b.seconds >= FRIEND_SECONDS)
            .count()
    }

    /// Record an event once per day and let it colour what this resident
    /// thinks of the players involved.
    pub(crate) fn remember(&mut self, clock: &WorldClock, event: Event) {
        if self
            .episodes
            .iter()
            .any(|e| e.event == event && e.day == clock.day)
        {
            return;
        }
        self.regard(event);
        if self.episodes.len() == MAX_EPISODES {
            self.episodes.remove(0);
        }
        self.episodes.push(Episode {
            day: clock.day,
            time: clock.time,
            weather: clock.weather,
            event,
        });
    }

    /// Evict the oldest-seen known player with canonical actor-slot tie-break,
    /// keeping the currently attended player when avoidable.
    fn evict_known_player(&mut self) {
        let victim = self
            .people
            .iter()
            .min_by_key(|(slot, person)| {
                (self.responding_to == Some(**slot), person.last_seen, **slot)
            })
            .map(|(&slot, _)| slot);
        if let Some(slot) = victim {
            self.people.remove(&slot);
            if self.responding_to == Some(slot) {
                self.responding_to = None;
            }
        }
    }

    /// Trade can establish standing before the first in-person meeting.
    fn establish_standing(&mut self, actor: usize) {
        if !self.people.contains_key(&actor) {
            while self.people.len() >= MAX_KNOWN_PLAYERS {
                self.evict_known_player();
            }
            let reputation = self.preceded(actor);
            self.people.insert(
                actor,
                Relationship {
                    reputation,
                    ..Relationship::default()
                },
            );
        }
    }

    /// Deterministically trim legacy saves containing more than
    /// [`MAX_KNOWN_PLAYERS`] entries using the same eviction order as live
    /// inserts, preserving `responding_to` when avoidable. Returns whether any
    /// entry was evicted.
    pub(crate) fn trim_known_players(&mut self) -> bool {
        let over = self.people.len() > MAX_KNOWN_PLAYERS;
        while self.people.len() > MAX_KNOWN_PLAYERS {
            self.evict_known_player();
        }
        over
    }

    /// Put raw supplies away. Whatever does not fit is lost.
    fn store(&mut self, raw: u16) {
        self.supplies = self.supplies.saturating_add(raw);
        self.clamp_supplies();
    }

    /// Drop supplies above the cap, as a save from before the cap can hold.
    /// Returns whether there were any.
    pub(crate) fn clamp_supplies(&mut self) -> bool {
        let over = self.supplies > MAX_RESIDENT_SUPPLIES;
        self.supplies = self.supplies.min(MAX_RESIDENT_SUPPLIES);
        over
    }

    /// Midnight: [`DAILY_SPOILAGE_BPS`] of the store spoils.
    pub(crate) fn spoil(&mut self) {
        let spoiled = u32::from(self.supplies) * DAILY_SPOILAGE_BPS / BPS_SCALE;
        self.supplies -= spoiled as u16;
    }

    fn acquaint(&mut self, actor: usize, clock: &WorldClock) {
        self.establish_standing(actor);
        if !self.has_met(actor) {
            self.remember(clock, Event::MetPlayer(actor));
        }
    }

    pub(crate) fn meet(&mut self, actor: usize, helped: bool, tick: u64, clock: &WorldClock) {
        self.acquaint(actor, clock);
        let attending = self.responding_to == Some(actor);
        let latest_news_heard = if helped {
            self.heard
                .iter()
                .rev()
                .find(|news| crate::dialogue::is_fresh_wordable_news(news, clock.day))
                .map(|news| news.heard)
        } else {
            None
        };
        let Some(person) = self.people.get_mut(&actor) else {
            return;
        };
        if helped {
            person.apply_trust_decay(clock.day);
            person.favours = person.favours.saturating_add(1);
            person.pestered = 0;
            person.boundaries.space_until = 0;
            if person.boundaries.confides
                && let Some(heard) = latest_news_heard
            {
                person.mark_news_shared(heard);
            }
            person.last_seen = tick;
            self.store(1);
            self.needs[Goal::Gather as usize] = 0;
            self.remember(clock, Event::HelpedByPlayer(actor));
        } else {
            person.greetings = person.greetings.saturating_add(1);
            if person.boundaries.space_until > clock.day {
                // Asked for space: the greeting is noticed and not answered.
                return;
            }
            if attending {
                person.pestered = person.pestered.saturating_add(1);
            }
            if person.pestered >= PATIENCE_GREETINGS {
                person.pestered = 0;
                person.boundaries = Boundaries {
                    confides: false,
                    space_until: clock.day + 1,
                };
                self.responding_to = None;
                self.remember(clock, Event::AskedForSpace(actor));
                return;
            }
            person.apply_trust_decay(clock.day);
            person.last_seen = tick;
        }
        self.responding_to = Some(actor);
        self.select(Goal::Socialize);
    }

    pub(crate) fn commission(
        &self,
        role: Background,
        day: u64,
        local: Option<LocalEvent>,
    ) -> Option<Commission> {
        if self.filled_day == Some(day) {
            return None;
        }
        Some(Commission::daily(
            role,
            day,
            local == Some(LocalEvent::SupplyShortage),
        ))
    }

    /// Called after receive so the giver is known and ordinary gift credit is preserved.
    pub(crate) fn fill(&mut self, from: usize, item: Item, clock: &WorldClock) {
        self.filled_day = Some(clock.day);
        if let Some(person) = self.people.get_mut(&from) {
            person.add_trust(2, clock.day);
            person.boundaries.confides = person.effective_trust(clock.day) >= CONFIDE_TRUST
                && person.boundaries.space_until <= clock.day;
        }
        self.remember(clock, Event::FilledCommission { from, item });
    }

    /// A sale is neither a gift nor a commission. The raw payment less
    /// [`STALL_TAX_RAW`] replenishes the workshop. The seller remembers the
    /// buyer and `payment`, the material in the first slot offered.
    pub(crate) fn sell(&mut self, buyer: usize, item: Item, payment: ItemKind, clock: &WorldClock) {
        self.establish_standing(buyer);
        self.store(SELLER_NET_RAW as u16);
        self.remember(
            clock,
            Event::SoldAtMarket {
                buyer,
                item,
                payment,
            },
        );
    }

    /// Accept a gift. The episode keeps the item and its maker history. A gift
    /// earns more in a shortage, and crafted work more at a dusk gathering.
    pub(crate) fn receive(
        &mut self,
        actor: usize,
        item: Item,
        tick: u64,
        clock: &WorldClock,
        local: Option<LocalEvent>,
    ) {
        self.acquaint(actor, clock);
        let mut earned = item
            .provenance
            .map_or(1, |made| 1 + u32::from(made.quality / QUALITY_PER_TRUST));
        match local {
            Some(LocalEvent::SupplyShortage) => {
                earned += SHORTAGE_GIFT_TRUST;
                if item.provenance.is_none() {
                    // Raw material goes straight into the stores.
                    self.store(1);
                    self.needs[Goal::Gather as usize] = 0;
                }
            }
            Some(LocalEvent::DuskGathering) if item.provenance.is_some() => {
                earned += GATHERING_GIFT_TRUST;
            }
            _ => {}
        }
        let Some(person) = self.people.get_mut(&actor) else {
            return;
        };
        let needs_space = person.boundaries.space_until > clock.day;
        person.apply_trust_decay(clock.day);
        person.last_seen = tick;
        person.gifts = person.gifts.saturating_add(1);
        if needs_space {
            // An active personal-space boundary cannot be shortened or cleared
            // by raw-reed or repeat gifting.
            person.boundaries.confides = false;
            self.remember(clock, Event::ReceivedGift { from: actor, item });
            if local == Some(LocalEvent::SupplyShortage) {
                self.remember(clock, Event::RelievedByPlayer(actor));
            }
            return;
        }
        person.add_trust(earned, clock.day);
        person.pestered = 0;
        person.boundaries = Boundaries {
            confides: person.effective_trust(clock.day) >= CONFIDE_TRUST,
            space_until: 0,
        };
        self.remember(clock, Event::ReceivedGift { from: actor, item });
        if local == Some(LocalEvent::SupplyShortage) {
            self.remember(clock, Event::RelievedByPlayer(actor));
        }
        self.responding_to = Some(actor);
        self.select(Goal::Socialize);
    }

    /// One second in the company of another resident.
    pub(crate) fn chat(&mut self, neighbour: usize, tick: u64, clock: &WorldClock) {
        if self.neighbours.len() == MAX_BONDS && !self.neighbours.contains_key(&neighbour) {
            let weakest = self
                .neighbours
                .iter()
                .min_by_key(|(_, b)| (b.seconds, b.last_seen))
                .map(|(&slot, _)| slot);
            if let Some(slot) = weakest {
                self.neighbours.remove(&slot);
            }
        }
        let bond = self.neighbours.entry(neighbour).or_default();
        bond.apply_trust_decay(clock.day);
        bond.seconds = bond.seconds.saturating_add(1);
        bond.last_seen = tick;
        if bond.seconds.is_multiple_of(TRUST_SECONDS) {
            bond.trust = (bond.trust + 1).min(MAX_TRUST);
            bond.boundaries.confides |= bond.trust >= CONFIDE_TRUST;
        }
        if bond.seconds == FRIEND_SECONDS {
            self.remember(clock, Event::Befriended(neighbour));
        }
    }

    fn select(&mut self, goal: Goal) {
        if self.goal != goal {
            self.goal = goal;
            self.active_seconds = 0;
        }
    }

    /// Age unmet needs, rewarding actual time spent at the destination. Generated
    /// residents pass their secondary trait. The valley potter has none.
    pub(crate) fn decide(
        &mut self,
        npc: &Npc,
        secondary: Option<Personality>,
        clock: &WorldClock,
        tick: u64,
        arrived: bool,
    ) {
        self.decide_amid(
            DecisionTime {
                local: None,
                clock,
                tick,
            },
            npc,
            secondary,
            arrived,
            true,
            &mut NpcDecisionSource::Authored,
        );
    }

    /// Whether the next decision may finish a piece of goods, which is the only
    /// time it asks for `room`.
    pub(crate) fn finishing_goods(&self) -> bool {
        self.goal == Goal::Work && self.supplies > 0 && self.active_seconds + 1 == ACTIVITY_SECONDS
    }

    /// [`Self::decide`] under the settlement's current event, if any. Without
    /// `room` for the product, a work session is practice: the material is
    /// worked and kept, and no goods are made.
    pub(crate) fn decide_amid(
        &mut self,
        time: DecisionTime<'_>,
        npc: &Npc,
        secondary: Option<Personality>,
        arrived: bool,
        room: bool,
        source: &mut NpcDecisionSource<'_>,
    ) {
        use Goal::*;
        let DecisionTime { local, clock, tick } = time;
        let storm = clock.weather == Weather::Storm;
        for need in &mut self.needs {
            *need = (*need + 1).min(NEED_CAP);
        }
        // Whoever held this resident's attention during the second just spent.
        let attended = self.responding_to;
        if let Some(actor) = attended {
            let person = &self.people[&actor];
            // A familiar helper or giver gets more of this resident's time, even in
            // a storm. The response ends before the storm check, so it shelters no
            // errand after.
            // Good repute counts too, whether seen or heard.
            let repute = (person.reputation.max(0) / REPUTATION_PER_FAVOUR) as u32;
            let familiarity = person
                .favours
                .saturating_add(person.effective_trust(clock.day))
                .saturating_add(repute)
                .min(2);
            if tick.saturating_sub(person.last_seen)
                >= RESPONSE_TICKS * (1 + u64::from(familiarity))
            {
                self.responding_to = None;
            }
        }
        if storm && self.goal.outdoors() && self.responding_to.is_none() {
            // Abandon the errand without credit and reconsider below.
            self.active_seconds = 0;
        } else if arrived && tick > 0 {
            if storm && !self.goal.outdoors() {
                self.remember(clock, Event::ShelteredFromStorm);
            }
            self.active_seconds += 1;
            if self.active_seconds == ACTIVITY_SECONDS {
                let i = self.goal as usize;
                self.completed[i] = self.completed[i].saturating_add(1);
                match self.goal {
                    Gather => self.store(1),
                    Work if self.supplies > 0 && room => {
                        self.supplies -= 1;
                        self.goods_made = self.goods_made.saturating_add(1);
                    }
                    Socialize if attended.is_none() => {
                        self.remember(clock, Event::GatheredAtPlaza);
                    }
                    _ => {}
                }
                self.needs[i] = 0;
                self.active_seconds = 0;
            }
        }

        let record = |goal| NpcDecisionRecord {
            tick,
            resident: npc.id,
            goal,
        };
        // A continuing response or activity is still recorded every second,
        // but an outside choice cannot interrupt it or claim premature credit.
        if self.responding_to.is_some()
            || self.active_seconds != 0
            || (storm && !self.goal.outdoors())
        {
            source.choose(record(self.goal), |g| g == self.goal);
            return;
        }

        let mut scores = self.needs.map(i32::from);
        if self.supplies == 0 {
            scores[Gather as usize] += 8;
        } else {
            scores[Work as usize] += 8;
        }
        scores[npc.personality.preferred_goal() as usize] += 9;
        if let Some(trait_) = secondary {
            scores[trait_.preferred_goal() as usize] += 4;
        }
        scores[npc.background.trade_goal() as usize] += 6;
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
        match clock.time {
            TimeOfDay::Dawn => scores[Gather as usize] += 8,
            TimeOfDay::Morning | TimeOfDay::Midday => scores[Work as usize] += 14,
            // Friends make the evening plaza worth the walk.
            TimeOfDay::Dusk => scores[Socialize as usize] += 12 + 2 * self.friends().min(3) as i32,
            TimeOfDay::Night => scores[Rest as usize] += 24,
        }
        match clock.weather {
            Weather::Clear => {}
            Weather::Breeze => scores[Explore as usize] += 3,
            Weather::Rain => {
                scores[Gather as usize] -= 6;
                scores[Explore as usize] -= 6;
                scores[Socialize as usize] -= 4;
                scores[Work as usize] += 4;
                scores[Rest as usize] += 4;
            }
            Weather::Storm => scores[Rest as usize] += 12,
        }
        match local {
            Some(LocalEvent::SupplyShortage) => scores[Gather as usize] += SHORTAGE_GATHER_SCORE,
            Some(LocalEvent::DuskGathering) => scores[Socialize as usize] += GATHERING_SOCIAL_SCORE,
            None => {}
        }
        let legal = |goal: Goal| !(storm && goal.outdoors());
        let authored = GOALS
            .into_iter()
            .filter(|&goal| legal(goal))
            .max_by_key(|g| scores[*g as usize])
            .unwrap();
        self.select(source.choose(record(authored), legal));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CraftedProvenance, ItemKind, Maker, NpcId, quality};

    #[test]
    fn older_heard_ticks_close_the_current_delivery_without_rewinding_it() {
        let mut rel = Relationship {
            favours: 1,
            ..Relationship::default()
        };

        for (mark, delivery, shared) in [
            (None, None, [false; 4]),
            (Some(300), Some((300, false)), [false; 4]),
            (Some(299), Some((300, true)), [true, true, false, false]),
            (Some(300), Some((300, true)), [true, true, false, false]),
            (Some(301), Some((301, false)), [false; 4]),
            (Some(301), Some((301, true)), [true, true, true, false]),
            (Some(300), Some((301, true)), [true, true, true, false]),
            (Some(302), Some((302, false)), [false; 4]),
        ] {
            if let Some(tick) = mark {
                rel.mark_news_shared(tick);
            }
            assert_eq!(rel.last_shared_news, delivery, "mark {mark:?}");
            assert_eq!(
                [299, 300, 301, 302].map(|tick| rel.news_already_shared(tick)),
                shared,
                "mark {mark:?}"
            );
        }
    }

    const SECOND: u64 = TICKS_PER_SECOND as u64;

    fn npc(personality: Personality) -> Npc {
        Npc {
            id: NpcId::Potter,
            personality,
            background: Background::HillFarmer,
            motivation: Motivation::FeedNeighbours,
            memories: Vec::new(),
        }
    }

    fn clock(time: TimeOfDay, weather: Weather) -> WorldClock {
        WorldClock {
            day: 0,
            second_of_day: 0,
            time,
            weather,
        }
    }

    fn choice(personality: Personality, time: TimeOfDay, weather: Weather, supplies: u16) -> Goal {
        let mut routine = Routine {
            supplies,
            ..Routine::default()
        };
        routine.decide(
            &npc(personality),
            None,
            &clock(time, weather),
            SECOND,
            false,
        );
        routine.goal
    }

    #[test]
    fn time_of_day_sets_the_daily_rhythm() {
        use Personality::Patient;
        use TimeOfDay::*;
        use Weather::Clear;
        assert_eq!(choice(Patient, Dawn, Clear, 0), Goal::Gather);
        assert_eq!(choice(Patient, Morning, Clear, 1), Goal::Work);
        assert_eq!(choice(Patient, Midday, Clear, 1), Goal::Work);
        assert_eq!(
            choice(Personality::Sociable, Dusk, Clear, 0),
            Goal::Socialize
        );
        assert_eq!(choice(Patient, Night, Clear, 1), Goal::Rest);
    }

    #[test]
    fn rain_moves_work_indoors_and_storms_forbid_outdoor_goals() {
        use Personality::*;
        use TimeOfDay::*;
        use Weather::*;
        // Without supplies a farmer gathers at dawn, except in the rain.
        assert_eq!(choice(Patient, Dawn, Clear, 0), Goal::Gather);
        assert_eq!(choice(Patient, Dawn, Rain, 0), Goal::Work);
        // A breeze tips a curious smith from foraging to the hills.
        let smith = Npc {
            background: Background::TravellingSmith,
            ..npc(Curious)
        };
        let outing = |weather| {
            let mut routine = Routine::default();
            routine.decide(&smith, None, &clock(Morning, weather), SECOND, false);
            routine.goal
        };
        assert_eq!(
            (outing(Clear), outing(Breeze)),
            (Goal::Gather, Goal::Explore)
        );
        for personality in [Patient, Curious, Cautious, Sociable] {
            for time in [Dawn, Morning, Midday, Dusk, Night] {
                for supplies in [0, 1] {
                    let goal = choice(personality, time, Storm, supplies);
                    assert!(!goal.outdoors(), "{personality:?} {time:?} chose {goal:?}");
                }
            }
        }
    }

    #[test]
    fn storm_interrupts_an_outdoor_activity_and_is_remembered_once_a_day() {
        let farmer = npc(Personality::Patient);
        let mut routine = Routine::default();
        let fair = clock(TimeOfDay::Dawn, Weather::Clear);
        let storm = clock(TimeOfDay::Dawn, Weather::Storm);
        routine.decide(&farmer, None, &fair, SECOND, false);
        routine.decide(&farmer, None, &fair, 2 * SECOND, true);
        assert_eq!((routine.goal, routine.active_seconds), (Goal::Gather, 1));
        routine.decide(&farmer, None, &storm, 3 * SECOND, true);
        assert!(!routine.goal.outdoors());
        assert_eq!(routine.completed, [0; 5]);
        assert!(routine.episodes.is_empty());
        for second in 4..10 {
            routine.decide(&farmer, None, &storm, second * SECOND, true);
        }
        assert_eq!(
            routine.episodes,
            [Episode {
                day: 0,
                time: TimeOfDay::Dawn,
                weather: Weather::Storm,
                event: Event::ShelteredFromStorm
            }]
        );
    }

    #[test]
    fn a_response_that_ends_in_a_storm_earns_no_credit_and_sends_the_resident_in() {
        let farmer = npc(Personality::Patient);
        let fair = clock(TimeOfDay::Dusk, Weather::Clear);
        let storm = clock(TimeOfDay::Dusk, Weather::Storm);
        let mut routine = Routine::default();
        routine.meet(0, false, 0, &fair);
        // Standing with the player through the storm for the whole response.
        for second in 1..RESPONSE_SECONDS {
            routine.decide(&farmer, None, &storm, second * SECOND, true);
            assert_eq!(
                (routine.goal, routine.responding_to),
                (Goal::Socialize, Some(0))
            );
        }
        assert_eq!(routine.active_seconds, ACTIVITY_SECONDS - 1);
        // The response ends on this second. The storm rule applies to it at once:
        // the fifth second outdoors is not credited as a finished visit.
        routine.decide(&farmer, None, &storm, RESPONSE_TICKS, true);
        assert_eq!(routine.responding_to, None);
        assert!(!routine.goal.outdoors(), "{:?}", routine.goal);
        assert_eq!(routine.completed, [0; 5]);
        assert_eq!(routine.active_seconds, 0);
        assert_eq!(
            routine.episodes.iter().map(|e| e.event).collect::<Vec<_>>(),
            [Event::MetPlayer(0)]
        );

        // In fair weather the same second completes the visit, and time spent
        // with a player is not remembered as a plaza gathering.
        let mut routine = Routine::default();
        routine.meet(0, false, 0, &fair);
        for second in 1..=RESPONSE_SECONDS {
            routine.decide(&farmer, None, &fair, second * SECOND, true);
        }
        assert_eq!(routine.responding_to, None);
        assert_eq!(routine.completed[Goal::Socialize as usize], 1);
        assert_eq!(
            routine.episodes.iter().map(|e| e.event).collect::<Vec<_>>(),
            [Event::MetPlayer(0)]
        );
    }

    #[test]
    fn first_contact_requires_a_greeting_favour_or_gift() {
        let mut person = Relationship {
            reputation: 1,
            ..Relationship::default()
        };
        assert!(!person.met());
        for (greetings, favours, gifts) in [(1, 0, 0), (0, 1, 0), (0, 0, 1), (u32::MAX, 1, 0)] {
            (person.greetings, person.favours, person.gifts) = (greetings, favours, gifts);
            assert!(person.met());
        }
    }

    #[test]
    fn commission_receipts_cannot_reopen_or_duplicate_a_daily_order() {
        let mut routine = Routine::default();
        let day = clock(TimeOfDay::Dusk, Weather::Clear);
        let pot = Item {
            kind: ItemKind::Pot,
            provenance: Some(CraftedProvenance {
                streak: 5,
                maker_id: elnath_core::Maker::Actor(0),
                tick_crafted: 30,
                quality: quality(2),
                skill_level: 2,
            }),
            purity: 0,
            craft_stamp: None,
        };
        routine.receive(0, pot, 60, &day, None);
        routine.fill(0, pot, &day);
        assert!(routine.valid(1, 1, 60, 0));
        let receipt = *routine.episodes.last().unwrap();
        routine.filled_day = None;
        assert!(!routine.valid(1, 1, 60, 0));
        routine.filled_day = Some(0);
        routine.episodes.push(receipt);
        assert!(!routine.valid(1, 1, 60, 0));
        // The bounded history can evict the receipt without reopening the order.
        routine.episodes.clear();
        assert!(routine.valid(1, 1, 60, 0));
        assert_eq!(routine.commission(Background::RiverPotter, 0, None), None);
    }

    #[test]
    fn a_gift_is_remembered_with_its_maker_and_earns_trust() {
        let farmer = npc(Personality::Patient);
        let dusk = clock(TimeOfDay::Dusk, Weather::Clear);
        let blade = Item {
            kind: ItemKind::Blade,
            provenance: Some(CraftedProvenance {
                streak: 0,
                maker_id: elnath_core::Maker::Actor(1),
                tick_crafted: 30,
                quality: quality(2),
                skill_level: 2,
            }),
            purity: 0,
            craft_stamp: None,
        };
        let mut routine = Routine::default();
        routine.receive(0, Item::raw(ItemKind::Reed), 60, &dusk, None);
        assert_eq!((routine.people[&0].gifts, routine.people[&0].trust), (1, 1));
        routine.receive(0, blade, 120, &dusk, None);
        // Quality 58 is worth two more points than a raw reed.
        assert_eq!((routine.people[&0].gifts, routine.people[&0].trust), (2, 4));
        assert_eq!(routine.people[&0].favours, 0);
        assert_eq!(
            routine.episodes.iter().map(|e| e.event).collect::<Vec<_>>(),
            [
                Event::MetPlayer(0),
                Event::ReceivedGift {
                    from: 0,
                    item: Item::raw(ItemKind::Reed)
                },
                Event::ReceivedGift {
                    from: 0,
                    item: blade
                },
            ]
        );
        assert!(routine.valid(2, 1, 120, 0));
        // The maker must be a known actor and the item must already exist.
        assert!(!routine.valid(1, 1, 120, 0));
        assert!(!routine.valid(2, 1, 20, 0));
        // Trust holds attention as long as favours do: three response spans, not one.
        for second in 3..=2 + 3 * RESPONSE_SECONDS {
            assert_eq!(routine.responding_to, Some(0), "second {second}");
            routine.decide(&farmer, None, &dusk, second * SECOND, true);
        }
        assert_eq!(routine.responding_to, None);
    }

    #[test]
    fn needs_above_the_cap_are_invalid() {
        let mut routine = Routine {
            needs: [NEED_CAP; 5],
            ..Routine::default()
        };
        assert!(routine.valid(0, 0, 0, 0));
        routine.needs[Goal::Rest as usize] = NEED_CAP + 1;
        assert!(!routine.valid(0, 0, 0, 0));
        // Unchecked, the next decision would overflow this counter.
        routine.needs[Goal::Rest as usize] = u16::MAX;
        assert!(!routine.valid(0, 0, 0, 0));
    }

    #[test]
    fn secondary_trait_and_friends_change_the_choice() {
        let dusk = clock(TimeOfDay::Dusk, Weather::Clear);
        let rover = npc(Personality::Curious);
        let stocked = Routine {
            supplies: 1,
            ..Routine::default()
        };
        let mut plain = stocked.clone();
        plain.decide(&rover, None, &dusk, SECOND, false);
        let mut wanderer = stocked;
        wanderer.needs[Goal::Explore as usize] = 4;
        let mut homebody = wanderer.clone();
        wanderer.decide(&rover, Some(Personality::Curious), &dusk, SECOND, false);
        homebody.decide(&rover, None, &dusk, SECOND, false);
        assert_eq!(
            (plain.goal, wanderer.goal, homebody.goal),
            (Goal::Work, Goal::Explore, Goal::Work)
        );

        let farmer = npc(Personality::Patient);
        let mut lonely = Routine::default();
        let mut befriended = Routine::default();
        for second in 1..=u64::from(FRIEND_SECONDS) {
            befriended.chat(3, second * SECOND, &dusk);
        }
        assert_eq!(befriended.friends(), 1);
        assert_eq!(befriended.episodes[0].event, Event::Befriended(3));
        lonely.needs[Goal::Socialize as usize] = 3;
        befriended.needs[Goal::Socialize as usize] = 3;
        lonely.decide(&farmer, None, &dusk, 20 * SECOND, false);
        befriended.decide(&farmer, None, &dusk, 20 * SECOND, false);
        assert_eq!(
            (lonely.goal, befriended.goal),
            (Goal::Gather, Goal::Socialize)
        );
    }

    #[test]
    fn bonds_and_episodes_are_bounded() {
        let dusk = clock(TimeOfDay::Dusk, Weather::Clear);
        let mut routine = Routine::default();
        for second in 0..u64::from(FRIEND_SECONDS) {
            routine.chat(0, second, &dusk);
        }
        for neighbour in 1..=2 * MAX_BONDS {
            routine.chat(neighbour, 100 + neighbour as u64, &dusk);
        }
        assert_eq!(routine.neighbours.len(), MAX_BONDS);
        assert_eq!(routine.neighbours[&0].seconds, FRIEND_SECONDS);
        for day in 0..2 * MAX_EPISODES as u64 {
            routine.remember(&WorldClock { day, ..dusk }, Event::GatheredAtPlaza);
            routine.remember(&WorldClock { day, ..dusk }, Event::GatheredAtPlaza);
        }
        assert_eq!(routine.episodes.len(), MAX_EPISODES);
        assert_eq!(routine.episodes[0].day, MAX_EPISODES as u64);
        assert!(routine.valid(0, 2 * MAX_BONDS + 1, 1_000, 2 * MAX_EPISODES as u64));
        assert!(!routine.valid(0, 2 * MAX_BONDS, 1_000, 2 * MAX_EPISODES as u64));
        assert!(!routine.valid(0, 2 * MAX_BONDS + 1, 1_000, 3));
    }

    #[test]
    fn gift_counts_outlive_same_day_episode_coalescing() {
        let reed = Item::raw(ItemKind::Reed);
        let mut routine = Routine::default();
        for (actor, tick, expected) in [
            (0, 60, (1, 2)),
            (0, 120, (2, 2)),
            (1, 180, (2, 4)),
            (0, 14400, (3, 5)),
        ] {
            routine.receive(actor, reed, tick, &WorldClock::at(7, tick), None);
            assert_eq!(
                (routine.people[&0].gifts, routine.episodes.len()),
                expected,
                "actor {actor} tick {tick}"
            );
        }
        assert_eq!(routine.people[&1].gifts, 1);
        let gift = |from| Event::ReceivedGift { from, item: reed };
        assert_eq!(
            routine
                .episodes
                .iter()
                .map(|e| (e.day, e.event))
                .collect::<Vec<_>>(),
            [
                (0, Event::MetPlayer(0)),
                (0, gift(0)),
                (0, Event::MetPlayer(1)),
                (0, gift(1)),
                (1, gift(0)),
            ]
        );
    }

    fn amid(local: Option<LocalEvent>, time: TimeOfDay, weather: Weather, supplies: u16) -> Goal {
        let mut routine = Routine {
            supplies,
            ..Routine::default()
        };
        let farmer = npc(Personality::Patient);
        routine.decide_amid(
            DecisionTime {
                local,
                clock: &clock(time, weather),
                tick: SECOND,
            },
            &farmer,
            None,
            false,
            true,
            &mut NpcDecisionSource::Authored,
        );
        routine.goal
    }

    #[test]
    fn settlement_events_shift_the_same_resident_to_another_goal() {
        use LocalEvent::*;
        use TimeOfDay::*;
        use Weather::*;
        // A stocked farmer works through dawn, and gathers when stores run short.
        assert_eq!(amid(None, Dawn, Clear, 1), Goal::Work);
        assert_eq!(amid(Some(SupplyShortage), Dawn, Clear, 1), Goal::Gather);
        assert_eq!(amid(Some(SupplyShortage), Dawn, Rain, 1), Goal::Gather);
        // The need is felt at night too, and never sends anyone into a storm.
        assert_eq!(amid(None, Night, Clear, 1), Goal::Rest);
        assert_eq!(amid(Some(SupplyShortage), Night, Clear, 1), Goal::Gather);
        assert!(!amid(Some(SupplyShortage), Dawn, Storm, 1).outdoors());
        // A dusk gathering draws out a farmer who would have gone foraging.
        assert_eq!(amid(None, Dusk, Clear, 0), Goal::Gather);
        assert_eq!(amid(Some(DuskGathering), Dusk, Clear, 0), Goal::Socialize);
        // Neither event changes a choice it has no stake in.
        assert_eq!(amid(Some(DuskGathering), Dawn, Clear, 1), Goal::Work);
    }

    #[test]
    fn gifts_that_answer_an_event_earn_more() {
        use LocalEvent::*;
        let dusk = clock(TimeOfDay::Dusk, Weather::Clear);
        let reed = Item::raw(ItemKind::Reed);
        let pot = Item {
            kind: ItemKind::Pot,
            provenance: Some(CraftedProvenance {
                streak: 0,
                maker_id: elnath_core::Maker::Actor(0),
                tick_crafted: 30,
                quality: quality(0),
                skill_level: 0,
            }),
            purity: 0,
            craft_stamp: None,
        };
        let given = |item, local| {
            let mut routine = Routine::default();
            routine.needs[Goal::Gather as usize] = 5;
            routine.receive(0, item, 60, &dusk, local);
            assert!(routine.valid(1, 1, 60, 0));
            let person = routine.people[&0].clone();
            let relieved = routine
                .episodes
                .iter()
                .any(|e| e.event == Event::RelievedByPlayer(0));
            let need = routine.needs[Goal::Gather as usize];
            (
                person.trust,
                person.reputation,
                routine.supplies,
                need,
                relieved,
            )
        };
        // Trust, reputation, supplies, the need to gather, and the memory of relief.
        assert_eq!(given(reed, None), (1, 1, 0, 5, false));
        assert_eq!(given(pot, None), (2, 2, 0, 5, false));
        // Anything helps in a shortage. Raw material is put straight to use.
        assert_eq!(given(reed, Some(SupplyShortage)), (3, 3, 1, 0, true));
        assert_eq!(given(pot, Some(SupplyShortage)), (4, 4, 0, 5, true));
        // A gathering admires crafted work and has no use for a loose reed.
        assert_eq!(given(reed, Some(DuskGathering)), (1, 1, 0, 5, false));
        assert_eq!(given(pot, Some(DuskGathering)), (3, 2, 0, 5, false));
    }

    #[test]
    fn standing_is_bounded_and_checked_on_restore() {
        let dusk = clock(TimeOfDay::Dusk, Weather::Clear);
        let mut routine = Routine::default();
        for tick in 0..300 {
            routine.receive(0, Item::raw(ItemKind::Reed), tick, &dusk, None);
            routine.chat(1, tick, &dusk);
        }
        assert_eq!(routine.people[&0].trust, MAX_TRUST);
        // Identical gifts on one day earn reputation once. Exercise both caps
        // directly so the episode deduplication rule stays independent.
        assert_eq!(routine.people[&0].reputation, 1);
        let mut pressured = routine.clone();
        for _ in 0..100 {
            pressured.regard(Event::HelpedByPlayer(0));
        }
        assert_eq!(pressured.people[&0].reputation, MAX_REPUTATION);
        for _ in 0..100 {
            pressured.regard(Event::AskedForSpace(0));
        }
        assert_eq!(pressured.people[&0].reputation, -MAX_REPUTATION);
        assert!(routine.neighbours[&1].trust <= MAX_TRUST);
        assert!(routine.valid(1, 2, 300, 0));
        let forged = |edit: fn(&mut Routine)| {
            let mut copy = routine.clone();
            edit(&mut copy);
            copy.valid(1, 2, 300, 0)
        };
        assert!(!forged(
            |r| r.people.get_mut(&0).unwrap().trust = MAX_TRUST + 1
        ));
        assert!(!forged(
            |r| r.people.get_mut(&0).unwrap().reputation = MAX_REPUTATION + 1
        ));
        assert!(!forged(
            |r| r.people.get_mut(&0).unwrap().reputation = -MAX_REPUTATION - 1
        ));
        // Space is asked for one day at a time.
        assert!(forged(|r| r
            .people
            .get_mut(&0)
            .unwrap()
            .boundaries
            .space_until = 1));
        assert!(!forged(|r| r
            .people
            .get_mut(&0)
            .unwrap()
            .boundaries
            .space_until = 2));
        // Nobody confides without trust, and residents ask no space of each other.
        assert!(!forged(|r| {
            let person = r.people.get_mut(&0).unwrap();
            (person.trust, person.boundaries.confides) = (CONFIDE_TRUST - 1, true);
        }));
        assert!(!forged(
            |r| r.neighbours.get_mut(&1).unwrap().trust = MAX_TRUST + 1
        ));
        assert!(!forged(
            |r| r.neighbours.get_mut(&1).unwrap().reputation = -MAX_REPUTATION - 1
        ));
        assert!(!forged(|r| r
            .neighbours
            .get_mut(&1)
            .unwrap()
            .boundaries
            .space_until = 1));
        // Hearsay names residents who exist, a telling that happened, and news worth telling.
        let news = HeardFrom {
            teller: 1,
            witness: 1,
            hops: 1,
            heard: 300,
            episode: Episode {
                day: 0,
                time: TimeOfDay::Dusk,
                weather: Weather::Clear,
                event: Event::ShelteredFromStorm,
            },
        };
        let heard = |news: HeardFrom| {
            let mut copy = routine.clone();
            copy.heard.push(news);
            copy.valid(1, 2, 300, 0)
        };
        assert!(heard(news));
        assert!(!heard(HeardFrom { teller: 2, ..news }));
        assert!(!heard(HeardFrom { witness: 2, ..news }));
        assert!(!heard(HeardFrom { hops: 0, ..news }));
        assert!(!heard(HeardFrom { hops: 2, ..news }));
        assert!(!heard(HeardFrom {
            hops: crate::MAX_HOPS + 1,
            teller: 0,
            ..news
        }));
        assert!(heard(HeardFrom {
            hops: 2,
            teller: 0,
            ..news
        }));
        assert!(!heard(HeardFrom { heard: 301, ..news }));
        let about = |event| {
            heard(HeardFrom {
                episode: Episode {
                    event,
                    ..news.episode
                },
                ..news
            })
        };
        assert!(about(Event::RelievedByPlayer(0)));
        assert!(!about(Event::RelievedByPlayer(1)));
        assert!(!about(Event::GatheredAtPlaza));
        assert!(!heard(HeardFrom {
            episode: Episode {
                day: 1,
                ..news.episode
            },
            ..news
        }));
        let mut full = routine.clone();
        full.heard = vec![news; crate::MAX_HEARSAY + 1];
        assert!(!full.valid(1, 2, 300, 0));
    }

    #[test]
    fn stores_hold_64_lose_an_eighth_a_day_and_sales_pay_one_less() {
        assert_eq!((BUY_COST, STALL_TAX_RAW, SELLER_NET_RAW), (3, 1, 2));
        assert_eq!(MAX_RESIDENT_SUPPLIES, 64);
        let mut store = Routine::default();
        for supplies in 0..=u16::MAX {
            store.supplies = supplies;
            store.spoil();
            assert_eq!(store.supplies, supplies - (supplies >> 3));
        }
        let dawn = clock(TimeOfDay::Dawn, Weather::Clear);
        let shortage = Some(LocalEvent::SupplyShortage);
        let pot = Item::crafted(ItemKind::Pot, Maker::Actor(0), 1, 1, 1);
        let reed = Item::raw(ItemKind::Reed);
        type Fill<'a> = &'a dyn Fn(&mut Routine);
        let sites: [(Fill, u16); 3] = [
            (&|r| r.meet(0, true, 0, &dawn), 1),
            (&|r| r.sell(0, pot, ItemKind::Reed, &dawn), 2),
            (&|r| r.receive(0, reed, 0, &dawn, shortage), 1),
        ];
        for (fill, added) in sites {
            for before in [0, 62, 63, 64] {
                let mut routine = Routine {
                    supplies: before,
                    ..Routine::default()
                };
                fill(&mut routine);
                assert_eq!(routine.supplies, (before + added).min(64));
            }
        }
        // A resident's own gathering stops at the cap too.
        let mut routine = Routine {
            supplies: MAX_RESIDENT_SUPPLIES,
            ..Routine::default()
        };
        let farmer = npc(Personality::Patient);
        for second in 1..600 {
            routine.decide(&farmer, None, &dawn, second * SECOND, true);
            assert!(routine.supplies <= MAX_RESIDENT_SUPPLIES);
        }
        // Saves from before the cap stay valid. Loading cuts them down.
        let mut old = Routine {
            supplies: 200,
            ..Routine::default()
        };
        assert!(old.valid(0, 0, 0, 0));
        assert!(old.clamp_supplies());
        assert_eq!(old.supplies, MAX_RESIDENT_SUPPLIES);
        assert!(!old.clamp_supplies());
    }

    #[test]
    fn raw_reed_gift_cannot_clear_or_shorten_active_space_until() {
        let day3 = WorldClock {
            day: 3,
            second_of_day: 0,
            time: TimeOfDay::Dusk,
            weather: Weather::Clear,
        };
        let mut routine = Routine::default();
        // Pester the resident until they ask for a day of space (space_until = 4).
        routine.meet(0, false, SECOND, &day3);
        for _ in 0..PATIENCE_GREETINGS {
            routine.meet(0, false, SECOND, &day3);
        }
        assert_eq!(routine.people[&0].boundaries.space_until, 4);
        assert!(!routine.people[&0].boundaries.confides);
        assert_eq!(routine.responding_to, None);

        // Spamming a raw reed while space_until is active must not shorten or clear it.
        let trust_before = routine.effective_trust(0, 3);
        routine.receive(0, Item::raw(ItemKind::Reed), 2 * SECOND, &day3, None);
        assert_eq!(routine.people[&0].boundaries.space_until, 4);
        assert!(!routine.people[&0].boundaries.confides);
        assert_eq!(routine.responding_to, None);
        assert_eq!(routine.effective_trust(0, 3), trust_before);
        assert!(routine.valid(1, 1, 2 * SECOND, 3));

        // Even a crafted gift cannot bypass the active cooldown on the same day.
        let pot = Item::crafted(ItemKind::Pot, Maker::Actor(0), SECOND, 2, 1);
        routine.receive(0, pot, 3 * SECOND, &day3, None);
        assert_eq!(routine.people[&0].boundaries.space_until, 4);
        assert!(!routine.people[&0].boundaries.confides);
        assert_eq!(routine.responding_to, None);
        assert!(routine.valid(1, 1, 3 * SECOND, 3));

        // Once day 4 arrives, the cooldown has elapsed and gifts work normally again.
        let day4 = WorldClock { day: 4, ..day3 };
        let tick4 = 4 * DAY_TICKS + SECOND;
        routine.receive(0, pot, tick4, &day4, None);
        assert_eq!(routine.people[&0].boundaries.space_until, 0);
        assert!(routine.people[&0].boundaries.confides);
        assert_eq!(routine.responding_to, Some(0));
        assert!(routine.valid(1, 1, tick4, 4));
    }

    #[test]
    fn known_players_are_bounded_with_deterministic_eviction_and_round_trip() {
        assert_eq!(MAX_KNOWN_PLAYERS, 64);
        let dusk = clock(TimeOfDay::Dusk, Weather::Clear);
        let mut a = Routine::default();
        let mut b = Routine::default();

        // Actor 0 is actively being attended (responding_to = Some(0)) with the
        // oldest last_seen; actors 1..=80 arrive later via sales/meetings.
        for routine in [&mut a, &mut b] {
            routine.meet(0, false, 10, &dusk);
            assert_eq!(routine.responding_to, Some(0));
            let maker = Maker::Resident(crate::LotId {
                region: crate::RegionId {
                    seed: 1,
                    x: 0,
                    z: 0,
                },
                slot: 0,
            });
            let pot = Item::crafted(ItemKind::Pot, maker, SECOND, 1, 1);
            // Insert 80 additional distinct players while actor 0 stays actively attended.
            for actor in 1..=80 {
                // Sales do not hijack responding_to, exercising active-player protection
                // and canonical ActorId tie-breaking (all share last_seen == 0).
                routine.sell(actor, pot, ItemKind::Reed, &dusk);
                assert!(routine.people.len() <= MAX_KNOWN_PLAYERS);
            }
        }

        assert_eq!(a.people.len(), MAX_KNOWN_PLAYERS);
        // Deterministic state across independent runs.
        assert_eq!(a, b);
        // Actively interacting player 0 was protected from eviction.
        assert!(a.people.contains_key(&0));
        assert_eq!(a.responding_to, Some(0));
        // Lowest ActorIds among the tied oldest-seen sales (1..=17) were evicted first,
        // retaining 0 plus the 63 newest players (18..=80).
        for evicted in 1..=17 {
            assert!(
                !a.people.contains_key(&evicted),
                "expected {evicted} evicted"
            );
        }
        for retained in 18..=80 {
            assert!(
                a.people.contains_key(&retained),
                "expected {retained} retained"
            );
        }
        assert!(a.valid(81, 1, 100, 0));

        // Round-trip serialization preserves exact deterministic state.
        let json = serde_json::to_vec(&a).unwrap();
        let restored: Routine = serde_json::from_slice(&json).unwrap();
        assert_eq!(restored, a);
        assert_eq!(serde_json::to_vec(&restored).unwrap(), json);
        assert!(restored.valid(81, 1, 100, 0));

        // A forged save with > MAX_KNOWN_PLAYERS fails Routine::valid.
        let mut forged = a.clone();
        forged.people.insert(99, Relationship::default());
        assert_eq!(forged.people.len(), MAX_KNOWN_PLAYERS + 1);
        assert!(!forged.valid(100, 1, 100, 0));
    }
}
