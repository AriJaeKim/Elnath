//! Bounded NPC episodic memory ring buffers and deterministic resident-to-resident
//! gossip propagation.
//!
//! All storage, ordering, distance checks, decay, and attenuation use integer
//! arithmetic only (zero floating-point operations) so replays and BLAKE3
//! canonical digests agree bit-for-bit across platforms.

use crate::{
    Actor, DAY_SECONDS, ItemKind, MAX_QUALITY, Maker, PositionMm, TICKS_PER_SECOND, digest, seal,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as DeError};
use std::collections::BTreeMap;

/// Schema version for standalone [`ResidentMemoryBank`] snapshots.
pub const NPC_MEMORY_SCHEMA: u32 = 1;
/// Maximum episodic memories retained per resident (bounded ring buffer).
pub const MAX_MEMORIES_PER_RESIDENT: usize = 16;
/// Maximum gossip propagation hops from the firsthand witness (`hops == 0`).
pub const MAX_GOSSIP_HOPS: u8 = 2;
/// Default hearing radius for resident-to-resident gossip, in millimetres (6.0 m).
pub const GOSSIP_HEARING_RADIUS_MM: i64 = 6_000;
const GOSSIP_BUFFER_MM: i64 = 2_000;
const GOSSIP_CANDIDATE_RADIUS_MM: i64 = GOSSIP_HEARING_RADIUS_MM + GOSSIP_BUFFER_MM;
const GOSSIP_REBUILD_MM: i128 = (GOSSIP_BUFFER_MM / 2) as i128;
/// Fixed-tick cadence for spatial gossip propagation (5 seconds at 60 Hz).
pub const GOSSIP_INTERVAL_TICKS: u64 = TICKS_PER_SECOND as u64 * 5;
/// Hyperbolic integer half-life for memory sentiment decay (1 in-game day = 14,400 ticks).
pub const MEMORY_DECAY_HALF_LIFE_TICKS: u64 = DAY_SECONDS * TICKS_PER_SECOND as u64;
/// Basis-point denominator (10,000 = 100%).
pub const SENTIMENT_BPS_SCALE: i32 = 10_000;
/// Sentiment retention per gossip hop in basis points (5,000 = 50% per hop).
pub const GOSSIP_ATTENUATION_BPS: i32 = 5_000;
/// Maximum magnitude of a single event's initial sentiment delta (milli-sentiment units).
pub const MAX_SENTIMENT_DELTA: i32 = 10_000;
/// Maximum magnitude of summed net sentiment toward one subject (milli-sentiment units).
pub const MAX_NET_SENTIMENT: i32 = 100_000;

/// Who an episodic memory is about: a player actor slot or a resident slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MemorySubject {
    Actor(usize),
    Resident(usize),
}

/// Coarse event discriminator used in the canonical gossip deduplication key
/// `(origin_tick, subject_actor, event_kind)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MemoryEventKind {
    GiftedCraft,
    HelpedTask,
    BridgeRepair,
    MarketTrade,
}

/// Canonical deduplication key for episodic memories and gossip propagation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryDedupeKey {
    pub origin_tick: u64,
    pub subject_actor: MemorySubject,
    pub event_kind: MemoryEventKind,
}

/// Salient player or world event stored in a resident's episodic memory ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemoryEvent {
    GiftedCraft {
        item_kind: ItemKind,
        quality: u8,
        maker: Maker,
    },
    HelpedTask,
    BridgeRepair {
        carrier: Actor,
        maker: Option<Actor>,
    },
    MarketTrade {
        item_kind: ItemKind,
        price_coins: u64,
        quantity: u32,
    },
}

impl MemoryEvent {
    pub const fn kind(self) -> MemoryEventKind {
        match self {
            Self::GiftedCraft { .. } => MemoryEventKind::GiftedCraft,
            Self::HelpedTask => MemoryEventKind::HelpedTask,
            Self::BridgeRepair { .. } => MemoryEventKind::BridgeRepair,
            Self::MarketTrade { .. } => MemoryEventKind::MarketTrade,
        }
    }

    /// Intrinsic validity independent of world population size.
    pub fn valid(self) -> bool {
        match self {
            Self::GiftedCraft {
                item_kind, quality, ..
            } => item_kind.recipe().is_some() && quality <= MAX_QUALITY,
            Self::HelpedTask | Self::BridgeRepair { .. } => true,
            Self::MarketTrade {
                price_coins,
                quantity,
                ..
            } => price_coins > 0 && quantity > 0,
        }
    }

    pub fn valid_for_world(self, actors: usize) -> bool {
        self.valid()
            && match self {
                Self::GiftedCraft {
                    maker: Maker::Actor(slot),
                    ..
                } => slot < actors,
                _ => true,
            }
    }

    /// Deterministic integer milli-sentiment delta suggested for this event.
    pub fn default_sentiment(self) -> i32 {
        match self {
            Self::GiftedCraft { quality, .. } => 200 + i32::from(quality.min(MAX_QUALITY)) * 10,
            Self::HelpedTask => 400,
            Self::BridgeRepair { .. } => 1_000,
            Self::MarketTrade {
                price_coins,
                quantity,
                ..
            } => {
                let notional = u128::from(price_coins).saturating_mul(u128::from(quantity));
                let bonus = (notional / 10).min(350) as i32;
                150 + bonus
            }
        }
    }
}

/// One bounded episodic memory entry (either firsthand with `hops == 0` or
/// received through resident-to-resident gossip with `1..=MAX_GOSSIP_HOPS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EpisodicMemory {
    pub origin_tick: u64,
    pub recorded_tick: u64,
    pub subject_actor: MemorySubject,
    pub event: MemoryEvent,
    /// Initial milli-sentiment delta at this resident (attenuated by hop count).
    pub initial_sentiment: i32,
    /// `0` for firsthand witness; `1..=MAX_GOSSIP_HOPS` for gossip.
    pub hops: u8,
    /// Resident slot who told this memory (`None` when firsthand).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_resident: Option<usize>,
}

impl EpisodicMemory {
    /// Construct a firsthand memory entry (`hops == 0`, `source_resident == None`).
    pub fn firsthand(
        origin_tick: u64,
        subject_actor: MemorySubject,
        event: MemoryEvent,
        sentiment_delta: i32,
    ) -> Result<Self, &'static str> {
        if !event.valid() {
            return Err("Invalid episodic memory event");
        }
        let memory = Self {
            origin_tick,
            recorded_tick: origin_tick,
            subject_actor,
            event,
            initial_sentiment: clamp_sentiment_delta(sentiment_delta),
            hops: 0,
            source_resident: None,
        };
        Ok(memory)
    }

    pub const fn dedupe_key(&self) -> MemoryDedupeKey {
        MemoryDedupeKey {
            origin_tick: self.origin_tick,
            subject_actor: self.subject_actor,
            event_kind: self.event.kind(),
        }
    }

    /// Exact integer-decayed sentiment at `current_tick`.
    pub fn decayed_sentiment(&self, current_tick: u64) -> i32 {
        decayed_sentiment(self.initial_sentiment, self.origin_tick, current_tick)
    }

    pub fn valid(&self) -> bool {
        self.event.valid()
            && self.hops <= MAX_GOSSIP_HOPS
            && (self.hops == 0) == self.source_resident.is_none()
            && self.recorded_tick >= self.origin_tick
            && (-MAX_SENTIMENT_DELTA..=MAX_SENTIMENT_DELTA).contains(&self.initial_sentiment)
    }

    pub fn valid_for_world(
        &self,
        owner: usize,
        actors: usize,
        residents: usize,
        tick: u64,
    ) -> bool {
        let subject_ok = match self.subject_actor {
            MemorySubject::Actor(slot) => slot < actors,
            MemorySubject::Resident(slot) => slot < residents,
        };
        let source_ok = self
            .source_resident
            .is_none_or(|teller| teller < residents && teller != owner);
        self.valid()
            && self.event.valid_for_world(actors)
            && subject_ok
            && source_ok
            && self.recorded_tick <= tick
    }
}

/// Clamp a single event's milli-sentiment delta to `[-MAX_SENTIMENT_DELTA, MAX_SENTIMENT_DELTA]`.
pub const fn clamp_sentiment_delta(value: i32) -> i32 {
    if value > MAX_SENTIMENT_DELTA {
        MAX_SENTIMENT_DELTA
    } else if value < -MAX_SENTIMENT_DELTA {
        -MAX_SENTIMENT_DELTA
    } else {
        value
    }
}

/// Monotonic, sign-preserving integer decay with half-life [`MEMORY_DECAY_HALF_LIFE_TICKS`].
///
/// Uses `i128` intermediates: zero floats and overflow-free across the entire `u64` tick range.
pub fn decayed_sentiment(initial_sentiment: i32, origin_tick: u64, current_tick: u64) -> i32 {
    let elapsed = current_tick.saturating_sub(origin_tick);
    if elapsed == 0 || initial_sentiment == 0 {
        return initial_sentiment;
    }
    let half_life = i128::from(MEMORY_DECAY_HALF_LIFE_TICKS);
    let denom = half_life + i128::from(elapsed);
    let mag = i128::from(initial_sentiment.unsigned_abs());
    let decayed = ((mag * half_life) / denom) as i32;
    if initial_sentiment < 0 {
        -decayed
    } else {
        decayed
    }
}

/// Integer sentiment attenuation across one gossip hop (`GOSSIP_ATTENUATION_BPS / 10_000`).
pub const fn attenuate_sentiment(sentiment: i32) -> i32 {
    let mag = sentiment.unsigned_abs() as i64;
    let attenuated = ((mag * GOSSIP_ATTENUATION_BPS as i64) / SENTIMENT_BPS_SCALE as i64) as i32;
    if sentiment < 0 {
        -attenuated
    } else {
        attenuated
    }
}

/// Integer-only 3D Euclidean hearing radius check (`dx^2 + dy^2 + dz^2 <= radius^2`).
pub fn within_hearing_radius(a: PositionMm, b: PositionMm, radius_mm: i64) -> bool {
    radius_mm >= 0 && distance_squared_mm(a, b) <= i128::from(radius_mm).pow(2)
}

#[cfg(test)]
thread_local! {
    static DISTANCE_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn distance_squared_mm(a: PositionMm, b: PositionMm) -> i128 {
    #[cfg(test)]
    DISTANCE_CHECKS.with(|count| count.set(count.get() + 1));
    let dx = i128::from(a.0[0]) - i128::from(b.0[0]);
    let dy = i128::from(a.0[1]) - i128::from(b.0[1]);
    let dz = i128::from(a.0[2]) - i128::from(b.0[2]);
    dx * dx + dy * dy + dz * dz
}

/// Fixed-capacity, zero-allocation ring buffer of at most [`MAX_MEMORIES_PER_RESIDENT`]
/// episodic memories in canonical oldest-to-newest order.
#[derive(Clone, Debug)]
pub struct ResidentMemoryRing {
    slots: [Option<EpisodicMemory>; MAX_MEMORIES_PER_RESIDENT],
    head: usize,
    len: usize,
}

impl Default for ResidentMemoryRing {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for ResidentMemoryRing {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.iter().eq(other.iter())
    }
}

impl Eq for ResidentMemoryRing {}

impl Serialize for ResidentMemoryRing {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for ResidentMemoryRing {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let entries = Vec::<EpisodicMemory>::deserialize(deserializer)?;
        if entries.len() > MAX_MEMORIES_PER_RESIDENT {
            return Err(DeError::custom("Resident memory ring exceeds capacity"));
        }
        let mut ring = Self::new();
        for entry in entries {
            if !entry.valid() {
                return Err(DeError::custom("Invalid episodic memory entry"));
            }
            if ring.contains_key(entry.dedupe_key()) {
                return Err(DeError::custom("Duplicate episodic memory dedupe key"));
            }
            ring.push_unchecked(entry);
        }
        Ok(ring)
    }
}

/// Canonical oldest-to-newest iterator over a [`ResidentMemoryRing`].
pub struct ResidentMemoryIter<'a> {
    ring: &'a ResidentMemoryRing,
    front: usize,
    back: usize,
}

impl<'a> Iterator for ResidentMemoryIter<'a> {
    type Item = &'a EpisodicMemory;

    fn next(&mut self) -> Option<Self::Item> {
        if self.front >= self.back {
            return None;
        }
        let idx = (self.ring.head + self.front) % MAX_MEMORIES_PER_RESIDENT;
        self.front += 1;
        self.ring.slots[idx].as_ref()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.back - self.front;
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for ResidentMemoryIter<'_> {}

impl DoubleEndedIterator for ResidentMemoryIter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.front >= self.back {
            return None;
        }
        self.back -= 1;
        let idx = (self.ring.head + self.back) % MAX_MEMORIES_PER_RESIDENT;
        self.ring.slots[idx].as_ref()
    }
}

impl ResidentMemoryRing {
    pub const fn new() -> Self {
        Self {
            slots: [None; MAX_MEMORIES_PER_RESIDENT],
            head: 0,
            len: 0,
        }
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn iter(&self) -> ResidentMemoryIter<'_> {
        ResidentMemoryIter {
            ring: self,
            front: 0,
            back: self.len,
        }
    }

    pub fn oldest(&self) -> Option<&EpisodicMemory> {
        self.iter().next()
    }

    pub fn newest(&self) -> Option<&EpisodicMemory> {
        self.iter().next_back()
    }

    pub fn contains_key(&self, key: MemoryDedupeKey) -> bool {
        self.iter().any(|entry| entry.dedupe_key() == key)
    }

    fn push_unchecked(&mut self, memory: EpisodicMemory) {
        if self.len < MAX_MEMORIES_PER_RESIDENT {
            let tail = (self.head + self.len) % MAX_MEMORIES_PER_RESIDENT;
            self.slots[tail] = Some(memory);
            self.len += 1;
        } else {
            self.slots[self.head] = Some(memory);
            self.head = (self.head + 1) % MAX_MEMORIES_PER_RESIDENT;
        }
    }

    /// Insert a validated memory into the ring buffer, deduplicating by
    /// `(origin_tick, subject_actor, event_kind)`.
    ///
    /// Returns `Ok(true)` if inserted (evicting the oldest entry when full),
    /// or `Ok(false)` if an entry with the same deduplication key is already retained.
    pub fn record(&mut self, memory: EpisodicMemory) -> Result<bool, &'static str> {
        if !memory.valid() {
            return Err("Invalid episodic memory");
        }
        if self.contains_key(memory.dedupe_key()) {
            return Ok(false);
        }
        self.push_unchecked(memory);
        Ok(true)
    }

    /// Summed decayed milli-sentiment toward `subject` at `current_tick`,
    /// clamped to `[-MAX_NET_SENTIMENT, MAX_NET_SENTIMENT]`.
    pub fn net_sentiment(&self, subject: MemorySubject, current_tick: u64) -> i32 {
        let mut total: i64 = 0;
        for entry in self.iter() {
            if entry.subject_actor == subject {
                total += i64::from(entry.decayed_sentiment(current_tick));
            }
        }
        total.clamp(-i64::from(MAX_NET_SENTIMENT), i64::from(MAX_NET_SENTIMENT)) as i32
    }

    /// Compact out memories whose decayed sentiment has reached zero at `current_tick`,
    /// preserving oldest-to-newest order with zero heap allocations.
    pub fn prune_decayed(&mut self, current_tick: u64) -> usize {
        let mut kept = [None; MAX_MEMORIES_PER_RESIDENT];
        let mut count = 0usize;
        let mut removed = 0usize;
        for entry in self.iter().copied() {
            if entry.decayed_sentiment(current_tick) == 0 {
                removed += 1;
            } else {
                kept[count] = Some(entry);
                count += 1;
            }
        }
        self.slots = kept;
        self.head = 0;
        self.len = count;
        removed
    }

    pub fn valid(&self) -> bool {
        if self.len > MAX_MEMORIES_PER_RESIDENT || self.head >= MAX_MEMORIES_PER_RESIDENT {
            return false;
        }
        for i in 0..self.len {
            let Some(entry) = self.slots[(self.head + i) % MAX_MEMORIES_PER_RESIDENT] else {
                return false;
            };
            if !entry.valid() {
                return false;
            }
            let key = entry.dedupe_key();
            for j in 0..i {
                let Some(prev) = self.slots[(self.head + j) % MAX_MEMORIES_PER_RESIDENT] else {
                    return false;
                };
                if prev.dedupe_key() == key {
                    return false;
                }
            }
        }
        true
    }
}

/// What a speaker could pass on this tick, before any listener is considered.
#[derive(Clone, Copy, Debug)]
struct Shareable {
    priority_abs: u32,
    next_initial: i32,
    entry: EpisodicMemory,
}

type Shareables = [Option<Shareable>; MAX_MEMORIES_PER_RESIDENT];

/// Strength depends only on the memory and the tick, so one pass serves every
/// listener of a speaker. Keeps ring order, packed at the front.
fn shareables(ring: &ResidentMemoryRing, tick: u64) -> Shareables {
    let mut out = [None; MAX_MEMORIES_PER_RESIDENT];
    let known = ring.iter().filter_map(|&entry| {
        if entry.hops >= MAX_GOSSIP_HOPS || entry.origin_tick > tick {
            return None;
        }
        let next_initial = attenuate_sentiment(entry.initial_sentiment);
        let effective_now = decayed_sentiment(next_initial, entry.origin_tick, tick);
        (effective_now != 0).then_some(Shareable {
            priority_abs: effective_now.unsigned_abs(),
            next_initial,
            entry,
        })
    });
    for (slot, shareable) in out.iter_mut().zip(known) {
        *slot = Some(shareable);
    }
    out
}

#[derive(Clone, Copy, Debug)]
struct GossipTransfer {
    listener: usize,
    speaker: usize,
    priority_abs: u32,
    memory: EpisodicMemory,
}

/// Buffered neighbor list (JAX-MD pattern). Until either endpoint moves half
/// the buffer, a pair outside the candidate radius cannot come within earshot.
#[derive(Clone, Debug, Default)]
struct GossipNeighborCache {
    current: Vec<PositionMm>,
    reference: Vec<PositionMm>,
    by_x: Vec<usize>,
    adjacency: Vec<u64>,
}

fn reserve_total<T>(buffer: &mut Vec<T>, total: usize) {
    buffer.reserve(total.saturating_sub(buffer.len()));
}

impl GossipNeighborCache {
    const WORD_BITS: usize = u64::BITS as usize;

    fn preallocate(&mut self, count: usize) {
        reserve_total(&mut self.current, count);
        reserve_total(&mut self.reference, count);
        reserve_total(&mut self.by_x, count);
        reserve_total(&mut self.adjacency, count * count.div_ceil(Self::WORD_BITS));
    }

    fn update(&mut self, count: usize, position_of: impl Fn(usize) -> PositionMm) {
        self.current.clear();
        self.current.extend((0..count).map(position_of));
        if self.reference.len() != count
            || self
                .current
                .iter()
                .zip(&self.reference)
                .any(|(&now, &then)| distance_squared_mm(now, then) >= GOSSIP_REBUILD_MM.pow(2))
        {
            self.rebuild();
        }
    }

    fn rebuild(&mut self) {
        self.reference.clone_from(&self.current);
        let count = self.current.len();
        let stride = count.div_ceil(Self::WORD_BITS);
        self.adjacency.clear();
        self.adjacency.resize(count * stride, 0);
        self.by_x.clear();
        self.by_x.extend(0..count);
        self.by_x
            .sort_unstable_by_key(|&slot| (self.current[slot].0[0], slot));
        for (index, &a) in self.by_x.iter().enumerate() {
            let p = self.current[a];
            for &b in &self.by_x[index + 1..] {
                let q = self.current[b];
                if i64::from(q.0[0]) - i64::from(p.0[0]) > GOSSIP_CANDIDATE_RADIUS_MM {
                    break;
                }
                if i64::from(p.0[1].abs_diff(q.0[1])) > GOSSIP_CANDIDATE_RADIUS_MM
                    || i64::from(p.0[2].abs_diff(q.0[2])) > GOSSIP_CANDIDATE_RADIUS_MM
                    || !within_hearing_radius(p, q, GOSSIP_CANDIDATE_RADIUS_MM)
                {
                    continue;
                }
                for (row, col) in [(a, b), (b, a)] {
                    self.adjacency[row * stride + col / Self::WORD_BITS] |=
                        1_u64 << (col % Self::WORD_BITS);
                }
            }
        }
    }

    fn listeners(&self, speaker: usize) -> impl Iterator<Item = usize> + '_ {
        let stride = self.current.len().div_ceil(Self::WORD_BITS);
        let start = speaker * stride;
        self.adjacency[start..start + stride]
            .iter()
            .copied()
            .enumerate()
            .flat_map(|(word, mut bits)| {
                std::iter::from_fn(move || {
                    if bits == 0 {
                        return None;
                    }
                    let bit = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    Some(word * Self::WORD_BITS + bit)
                })
            })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BankSnapshot<'a> {
    schema: u32,
    residents: std::borrow::Cow<'a, BTreeMap<usize, ResidentMemoryRing>>,
}

/// Sparse, deterministic collection of per-resident episodic memory rings.
///
/// Empty by default (zero heap allocations and omitted from parent checkpoints).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResidentMemoryBank {
    residents: BTreeMap<usize, ResidentMemoryRing>,
    /// Reusable buffer for two-phase simultaneous gossip propagation. Never serialized.
    #[serde(skip)]
    gossip_scratch: Vec<GossipTransfer>,
    #[serde(skip)]
    neighbors: GossipNeighborCache,
}

impl PartialEq for ResidentMemoryBank {
    fn eq(&self, other: &Self) -> bool {
        self.residents == other.residents
    }
}

impl Eq for ResidentMemoryBank {}

impl ResidentMemoryBank {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.residents.values().all(ResidentMemoryRing::is_empty)
    }

    pub fn ring(&self, resident_slot: usize) -> Option<&ResidentMemoryRing> {
        self.residents.get(&resident_slot)
    }

    /// Record a firsthand episodic memory for `resident_slot`.
    pub fn record_firsthand(
        &mut self,
        resident_slot: usize,
        origin_tick: u64,
        subject_actor: MemorySubject,
        event: MemoryEvent,
        sentiment_delta: i32,
    ) -> Result<bool, &'static str> {
        let memory = EpisodicMemory::firsthand(origin_tick, subject_actor, event, sentiment_delta)?;
        self.residents
            .entry(resident_slot)
            .or_default()
            .record(memory)
    }

    /// Summed decayed milli-sentiment of `resident_slot` toward `subject` at `current_tick`.
    pub fn net_sentiment(
        &self,
        resident_slot: usize,
        subject: MemorySubject,
        current_tick: u64,
    ) -> i32 {
        self.residents
            .get(&resident_slot)
            .map_or(0, |ring| ring.net_sentiment(subject, current_tick))
    }

    /// Prune memories whose decayed sentiment has reached zero across all residents.
    pub fn prune_decayed(&mut self, current_tick: u64) -> usize {
        let mut removed = 0;
        for ring in self.residents.values_mut() {
            removed += ring.prune_decayed(current_tick);
        }
        self.residents.retain(|_, ring| !ring.is_empty());
        removed
    }

    /// Two-phase deterministic gossip propagation across residents positioned at `positions`.
    pub fn propagate_gossip(
        &mut self,
        positions: &[PositionMm],
        tick: u64,
        hearing_radius_mm: i64,
    ) -> usize {
        self.propagate_gossip_with(
            positions.len(),
            |slot| positions[slot],
            tick,
            hearing_radius_mm,
        )
    }

    /// Two-phase deterministic gossip propagation using a position lookup over
    /// `0..resident_count`. Preallocate all resident slots for allocation-free ticks.
    ///
    /// Phase 1 reads all current rings and collects at most one highest-salience shareable
    /// memory per `(speaker, listener)` pair within `hearing_radius_mm`.
    /// Phase 2 applies up to one ring of strongest new reports per listener, deduplicating by
    /// `(origin_tick, subject_actor, event_kind)`. Because Phase 1 finishes before Phase 2
    /// writes, news advances at most one hop per propagation tick and never exceeds
    /// [`MAX_GOSSIP_HOPS`]. The return value counts distinct deliveries, including
    /// reports that fall below the retention cutoff.
    pub fn propagate_gossip_with(
        &mut self,
        resident_count: usize,
        position_of: impl Fn(usize) -> PositionMm,
        tick: u64,
        hearing_radius_mm: i64,
    ) -> usize {
        if self.neighbors.reference.len() != resident_count {
            // Even a skipped tick (e.g. one remaining resident) breaks continuity.
            self.neighbors.reference.clear();
        }
        if resident_count < 2 || hearing_radius_mm < 0 || self.residents.is_empty() {
            return 0;
        }
        if hearing_radius_mm == GOSSIP_HEARING_RADIUS_MM {
            self.neighbors.update(resident_count, position_of);
            Self::propagate_pairs(
                &mut self.residents,
                &mut self.gossip_scratch,
                resident_count,
                |slot| self.neighbors.current[slot],
                |speaker| self.neighbors.listeners(speaker),
                tick,
                hearing_radius_mm,
            )
        } else {
            Self::propagate_pairs(
                &mut self.residents,
                &mut self.gossip_scratch,
                resident_count,
                position_of,
                |_| 0..resident_count,
                tick,
                hearing_radius_mm,
            )
        }
    }

    fn propagate_pairs<I: Iterator<Item = usize>>(
        residents: &mut BTreeMap<usize, ResidentMemoryRing>,
        scratch: &mut Vec<GossipTransfer>,
        resident_count: usize,
        position_of: impl Fn(usize) -> PositionMm,
        listeners_of: impl Fn(usize) -> I,
        tick: u64,
        hearing_radius_mm: i64,
    ) -> usize {
        scratch.clear();
        for (&speaker, ring) in residents.iter() {
            if speaker >= resident_count || ring.is_empty() {
                continue;
            }
            let speaker_pos = position_of(speaker);
            // Filled for the first listener in earshot, then reused.
            let mut known: Option<Shareables> = None;
            for listener in listeners_of(speaker) {
                if listener == speaker {
                    continue;
                }
                if !within_hearing_radius(speaker_pos, position_of(listener), hearing_radius_mm) {
                    continue;
                }
                let listener_ring = residents.get(&listener);
                let mut best: Option<Shareable> = None;
                let known = known.get_or_insert_with(|| shareables(ring, tick));
                for &shareable in known.iter().map_while(Option::as_ref) {
                    let entry = shareable.entry;
                    if entry.source_resident == Some(listener)
                        || entry.subject_actor == MemorySubject::Resident(listener)
                        || listener_ring.is_some_and(|lr| lr.contains_key(entry.dedupe_key()))
                    {
                        continue;
                    }
                    let better = best.is_none_or(|current| {
                        (
                            shareable.priority_abs,
                            entry.origin_tick,
                            entry.subject_actor,
                            entry.event.kind(),
                        ) > (
                            current.priority_abs,
                            current.entry.origin_tick,
                            current.entry.subject_actor,
                            current.entry.event.kind(),
                        )
                    });
                    if better {
                        best = Some(shareable);
                    }
                }
                if let Some(Shareable {
                    priority_abs,
                    next_initial,
                    entry: chosen,
                }) = best
                {
                    scratch.push(GossipTransfer {
                        listener,
                        speaker,
                        priority_abs,
                        memory: EpisodicMemory {
                            origin_tick: chosen.origin_tick,
                            recorded_tick: tick,
                            subject_actor: chosen.subject_actor,
                            event: chosen.event,
                            initial_sentiment: next_initial,
                            hops: chosen.hops + 1,
                            source_resident: Some(speaker),
                        },
                    });
                }
            }
        }
        // Canonical application order: listener ascending, stronger sentiment first,
        // then earlier speaker slot so simultaneous speakers resolve deterministically.
        scratch.sort_unstable_by(|a, b| {
            a.listener
                .cmp(&b.listener)
                .then_with(|| b.priority_abs.cmp(&a.priority_abs))
                .then_with(|| a.speaker.cmp(&b.speaker))
        });
        let mut delivered = 0usize;
        for batch in scratch.chunk_by_mut(|a, b| a.listener == b.listener) {
            let ring = residents.entry(batch[0].listener).or_default();
            let mut accepted = 0;
            for (index, transfer) in batch.iter().enumerate() {
                if ring.record(transfer.memory).unwrap_or(false) {
                    accepted += 1;
                    if accepted == MAX_MEMORIES_PER_RESIDENT {
                        // Count distinct overflow deliveries without pushing the
                        // strongest reports out of this listener's ring.
                        let overflow = &mut batch[index + 1..];
                        overflow.sort_unstable_by_key(|t| t.memory.dedupe_key());
                        delivered += overflow
                            .chunk_by(|a, b| a.memory.dedupe_key() == b.memory.dedupe_key())
                            .filter(|group| !ring.contains_key(group[0].memory.dedupe_key()))
                            .count();
                        break;
                    }
                }
            }
            delivered += accepted;
        }
        scratch.clear();
        delivered
    }

    /// Pre-allocate resident slots and scratch space so hot-path gossip ticks allocate nothing.
    pub fn preallocate_for_residents(&mut self, resident_count: usize) {
        for slot in 0..resident_count {
            self.residents.entry(slot).or_default();
        }
        let pair_cap = resident_count.saturating_mul(resident_count.saturating_sub(1));
        reserve_total(&mut self.gossip_scratch, pair_cap);
        self.neighbors.preallocate(resident_count);
    }

    pub fn valid(&self) -> bool {
        self.residents.values().all(ResidentMemoryRing::valid)
    }

    pub fn valid_for_world(&self, actors: usize, residents: usize, tick: u64) -> bool {
        self.valid()
            && self.residents.iter().all(|(&slot, ring)| {
                slot < residents
                    && ring
                        .iter()
                        .all(|entry| entry.valid_for_world(slot, actors, residents, tick))
            })
    }

    /// Canonical BLAKE3 digest over the bank's serialized state.
    pub fn digest(&self) -> serde_json::Result<String> {
        let snapshot = BankSnapshot {
            schema: NPC_MEMORY_SCHEMA,
            residents: std::borrow::Cow::Borrowed(&self.residents),
        };
        digest(&snapshot)
    }

    /// Seal a standalone snapshot with its BLAKE3 digest.
    pub fn save(&self) -> serde_json::Result<Vec<u8>> {
        let snapshot = BankSnapshot {
            schema: NPC_MEMORY_SCHEMA,
            residents: std::borrow::Cow::Borrowed(&self.residents),
        };
        seal(&snapshot, 0).and_then(|(_, bytes)| crate::checked_save(bytes))
    }

    /// Restore and validate a standalone snapshot.
    pub fn restore(bytes: &[u8]) -> Result<Self, &'static str> {
        let (hash, snapshot): (String, BankSnapshot<'static>) =
            crate::decode_save(bytes, "Invalid NPC memory snapshot")?;
        if snapshot.schema != NPC_MEMORY_SCHEMA {
            return Err("Unsupported NPC memory schema");
        }
        if digest(&snapshot).ok() != Some(hash) {
            return Err("NPC memory digest mismatch");
        }
        let bank = Self {
            residents: snapshot.residents.into_owned(),
            ..Self::default()
        };
        if !bank.valid() {
            return Err("Invalid NPC memory invariants");
        }
        Ok(bank)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflicting_trade_reports_keep_the_first_payload_per_memory_key() {
        let actor = MemorySubject::Actor(0);
        let pot = MemoryEvent::MarketTrade {
            item_kind: ItemKind::Pot,
            price_coins: 2,
            quantity: 1,
        };
        let blade = MemoryEvent::MarketTrade {
            item_kind: ItemKind::Blade,
            price_coins: 9,
            quantity: 3,
        };
        let a = EpisodicMemory::firsthand(300, actor, pot, 80).unwrap();
        let b = EpisodicMemory::firsthand(300, actor, blade, -40).unwrap();
        let c = EpisodicMemory::firsthand(300, MemorySubject::Resident(0), pot, 80).unwrap();
        let d = EpisodicMemory::firsthand(300, actor, MemoryEvent::HelpedTask, 20).unwrap();
        let e = EpisodicMemory::firsthand(301, actor, pot, 80).unwrap();
        let f = EpisodicMemory::firsthand(300, MemorySubject::Actor(1), pot, 80).unwrap();
        for memory in [a, b, c, d, e, f] {
            assert_eq!(memory.recorded_tick, memory.origin_tick);
            assert_eq!(memory.hops, 0);
            assert_eq!(memory.source_resident, None);
        }

        for (first, conflict) in [(a, b), (b, a)] {
            let mut ring = ResidentMemoryRing::new();
            let expected = [first, c, d, e, f];
            for (report, inserted, len) in [
                (first, true, 1),
                (conflict, false, 1),
                (c, true, 2),
                (d, true, 3),
                (e, true, 4),
                (f, true, 5),
                (conflict, false, 5),
            ] {
                assert_eq!(ring.record(report), Ok(inserted));
                assert_eq!(ring.len(), len);
                assert_eq!(ring.iter().copied().collect::<Vec<_>>(), expected[..len]);
            }
        }
    }

    fn pos(x_mm: i32, z_mm: i32) -> PositionMm {
        PositionMm([x_mm, 0, z_mm])
    }

    // Exercise the original exhaustive listener range with the same transfer rules.
    fn compare_tick(
        bank: &mut ResidentMemoryBank,
        oracle: &mut ResidentMemoryBank,
        positions: &[PositionMm],
        tick: u64,
        radius: i64,
    ) -> (usize, usize) {
        let count = positions.len();
        DISTANCE_CHECKS.set(0);
        let delivered = bank.propagate_gossip(positions, tick, radius);
        let buffered_checks = DISTANCE_CHECKS.replace(0);
        let expected = ResidentMemoryBank::propagate_pairs(
            &mut oracle.residents,
            &mut oracle.gossip_scratch,
            count,
            |slot| positions[slot],
            |_| 0..count,
            tick,
            radius,
        );
        let exhaustive_checks = DISTANCE_CHECKS.replace(0);
        assert_eq!(delivered, expected, "tick {tick}");
        assert_eq!(bank.residents, oracle.residents, "tick {tick}");
        assert_eq!(
            serde_json::to_vec(bank).unwrap(),
            serde_json::to_vec(oracle).unwrap()
        );
        assert_eq!(bank.save().unwrap(), oracle.save().unwrap());
        assert_eq!(bank.digest().unwrap(), oracle.digest().unwrap());
        (buffered_checks, exhaustive_checks)
    }

    fn seed(bank: &mut ResidentMemoryBank, slot: usize, tick: u64) {
        assert_eq!(
            bank.record_firsthand(
                slot,
                tick,
                MemorySubject::Actor(slot),
                MemoryEvent::HelpedTask,
                1_000
            ),
            Ok(true)
        );
    }

    /// The previous choice: strength recomputed for each `(speaker, listener)`.
    fn per_listener_choice(
        bank: &ResidentMemoryBank,
        speaker: usize,
        listener: usize,
        tick: u64,
    ) -> Option<(MemorySubject, u64, u8, i32)> {
        bank.ring(speaker)?
            .iter()
            .filter(|entry| {
                entry.hops < MAX_GOSSIP_HOPS
                    && entry.origin_tick <= tick
                    && entry.source_resident != Some(listener)
                    && entry.subject_actor != MemorySubject::Resident(listener)
                    && !bank
                        .ring(listener)
                        .is_some_and(|ring| ring.contains_key(entry.dedupe_key()))
            })
            .filter_map(|&entry| {
                let next = attenuate_sentiment(entry.initial_sentiment);
                let now = decayed_sentiment(next, entry.origin_tick, tick).unsigned_abs();
                (now != 0).then_some((now, next, entry))
            })
            .max_by_key(|&(now, _, entry)| {
                (
                    now,
                    entry.origin_tick,
                    entry.subject_actor,
                    entry.event.kind(),
                )
            })
            .map(|(_, next, entry)| (entry.subject_actor, entry.origin_tick, entry.hops + 1, next))
    }

    #[test]
    fn cached_strengths_match_per_listener_evaluation() {
        // Everyone is in earshot of the speaker. Rings overlap, so each
        // listener skips different entries.
        const SPEAKER: usize = 0;
        let mut state = 0x2545_f491_u32;
        let mut roll = |bound: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % bound
        };
        for _ in 0..256 {
            let positions = [pos(0, 0), pos(100, 0), pos(200, 0), pos(300, 0)];
            let mut bank = ResidentMemoryBank::new();
            for _ in 0..24 {
                let slot = roll(4) as usize;
                let subject = if roll(2) == 0 {
                    MemorySubject::Actor(roll(3) as usize)
                } else {
                    MemorySubject::Resident(roll(4) as usize)
                };
                let sentiment = roll(9) as i32 * 250 - 1_000;
                bank.record_firsthand(
                    slot,
                    u64::from(roll(6)) * 5_000,
                    subject,
                    MemoryEvent::HelpedTask,
                    sentiment,
                )
                .unwrap();
            }
            let tick = u64::from(roll(40_000));
            let before = bank.clone();
            bank.propagate_gossip(&positions, tick, GOSSIP_HEARING_RADIUS_MM);
            for listener in 1..positions.len() {
                let chosen = bank.ring(listener).and_then(|ring| {
                    ring.iter()
                        .find(|m| m.source_resident == Some(SPEAKER) && m.recorded_tick == tick)
                        .map(|m| (m.subject_actor, m.origin_tick, m.hops, m.initial_sentiment))
                });
                let expected = per_listener_choice(&before, SPEAKER, listener, tick);
                // The speaker sorts first among equal strengths, so another
                // speaker can only deliver this key first with a stronger copy.
                if let Some(expected) = expected {
                    let delivered = bank.ring(listener).is_some_and(|ring| {
                        ring.iter()
                            .any(|m| (m.subject_actor, m.origin_tick) == (expected.0, expected.1))
                    });
                    assert!(delivered, "listener {listener} at tick {tick}");
                }
                if chosen.is_some() {
                    assert_eq!(chosen, expected, "listener {listener} at tick {tick}");
                }
            }
        }
    }

    #[test]
    fn buffered_gossip_matches_exhaustive_across_boundaries_and_restore() {
        let mut bank = ResidentMemoryBank::new();
        let mut oracle = ResidentMemoryBank::new();
        let mut positions = [
            pos(0, 0),
            pos(5_999, 0),
            pos(6_000, 0),
            pos(6_001, 0),
            pos(7_999, 0),
            pos(8_000, 0),
            pos(8_001, 0),
            PositionMm([0, 6_000, 0]),
            PositionMm([0, 6_001, 0]),
            pos(3_600, 4_800),
            pos(3_601, 4_800),
            pos(6_000, 6_000),
        ];
        let radius = GOSSIP_HEARING_RADIUS_MM;
        seed(&mut bank, 0, 1);
        seed(&mut oracle, 0, 1);
        compare_tick(&mut bank, &mut oracle, &positions, 1, radius);
        assert_eq!(
            bank.neighbors.listeners(0).collect::<Vec<_>>(),
            [1, 2, 3, 4, 5, 7, 8, 9, 10]
        );
        assert_eq!(
            bank.residents.keys().copied().collect::<Vec<_>>(),
            [0, 1, 2, 7, 9]
        );
        for slot in 1..positions.len() {
            assert_eq!(
                bank.neighbors.listeners(slot).any(|other| other == 0),
                bank.neighbors.listeners(0).any(|other| other == slot)
            );
        }

        // Two endpoints approach by 999 mm each. A previously inaudible pair
        // comes into range without rebuilding, while others move out of range.
        let initial = positions;
        positions[0] = pos(999, 0);
        positions[4] = pos(7_000, 0);
        positions[3] = pos(5_002, 0);
        seed(&mut bank, 0, 2);
        seed(&mut oracle, 0, 2);
        compare_tick(&mut bank, &mut oracle, &positions, 2, radius);
        assert_eq!(bank.neighbors.reference, initial);
        assert!(
            bank.ring(3)
                .unwrap()
                .iter()
                .any(|entry| entry.origin_tick == 2)
        );

        // Cumulative displacement is measured from the build, including Y.
        for (tick, movement) in [
            (3, pos(1_000, 0)),
            (4, PositionMm([1_000, 1_001, 0])),
            (5, PositionMm([1_000, 1_601, 800])),
            (6, PositionMm([i32::MIN, i32::MAX, i32::MIN])),
            (7, PositionMm([i32::MAX, i32::MIN, i32::MAX])),
        ] {
            positions[0] = movement;
            seed(&mut bank, 0, tick);
            seed(&mut oracle, 0, tick);
            compare_tick(&mut bank, &mut oracle, &positions, tick, radius);
            assert_eq!(bank.neighbors.reference, positions);
        }

        for (tick, count) in [(8, 3), (9, 1), (10, 3), (11, positions.len())] {
            compare_tick(&mut bank, &mut oracle, &positions[..count], tick, radius);
            if count >= 2 {
                assert_eq!(bank.neighbors.reference, positions[..count]);
            }
        }
        let saved = bank.save().unwrap();
        bank = ResidentMemoryBank::restore(&saved).unwrap();
        assert!(bank.neighbors.reference.is_empty());
        positions[1] = positions[2];
        for (tick, hearing) in [
            (12, -1),
            (13, 0),
            (14, 5_999),
            (15, 8_001),
            (16, i64::MAX),
            (17, radius),
        ] {
            seed(&mut bank, 1, tick);
            seed(&mut oracle, 1, tick);
            compare_tick(&mut bank, &mut oracle, &positions, tick, hearing);
            assert_eq!(bank.neighbors.reference.is_empty(), hearing != radius);
        }
    }

    #[test]
    fn sparse_gossip_reduces_total_distance_checks() {
        // 128 pairs, separated from the next pair by 15 m. Pair partners
        // straddle bitset words, and every resident has something to share.
        let mut positions: Vec<_> = (0..256)
            .map(|slot| pos((slot % 128) * 20_000 + (slot / 128) * 5_000, 0))
            .collect();
        let mut bank = ResidentMemoryBank::new();
        let mut oracle = ResidentMemoryBank::new();
        let mut buffered = 0;
        let mut exhaustive = 0;
        for (tick, elevation) in [(1, 0), (2, 999), (3, 1_000)] {
            positions[255].0[1] = elevation;
            for slot in 0..positions.len() {
                seed(&mut bank, slot, tick);
                seed(&mut oracle, slot, tick);
            }
            let (actual, baseline) = compare_tick(
                &mut bank,
                &mut oracle,
                &positions,
                tick,
                GOSSIP_HEARING_RADIUS_MM,
            );
            buffered += actual;
            exhaustive += baseline;
        }
        assert_eq!(exhaustive, 3 * 256 * 255);
        assert_eq!(buffered, 2 * 128 + 2 * 256 + 3 * 256);
        eprintln!("3D distance checks: {buffered} buffered, {exhaustive} exhaustive");
        assert!(buffered * 5 <= exhaustive);
    }

    #[test]
    fn ring_buffer_bounds_capacity_and_evicts_oldest_in_canonical_order() {
        let mut ring = ResidentMemoryRing::new();
        for tick in 0..(MAX_MEMORIES_PER_RESIDENT as u64 + 5) {
            let mem = EpisodicMemory::firsthand(
                tick,
                MemorySubject::Actor(0),
                MemoryEvent::HelpedTask,
                400,
            )
            .unwrap();
            assert_eq!(ring.record(mem), Ok(true));
        }
        assert_eq!(ring.len(), MAX_MEMORIES_PER_RESIDENT);
        assert_eq!(ring.oldest().unwrap().origin_tick, 5);
        assert_eq!(
            ring.newest().unwrap().origin_tick,
            MAX_MEMORIES_PER_RESIDENT as u64 + 4
        );
        let ticks: Vec<u64> = ring.iter().map(|m| m.origin_tick).collect();
        let expected: Vec<u64> = (5..MAX_MEMORIES_PER_RESIDENT as u64 + 5).collect();
        assert_eq!(ticks, expected);

        // Two rings with identical logical entries have identical JSON & digest even if
        // one wrapped its internal ring head and the other did not.
        let mut fresh = ResidentMemoryRing::new();
        for tick in expected {
            fresh
                .record(
                    EpisodicMemory::firsthand(
                        tick,
                        MemorySubject::Actor(0),
                        MemoryEvent::HelpedTask,
                        400,
                    )
                    .unwrap(),
                )
                .unwrap();
        }
        assert_eq!(ring, fresh);
        assert_eq!(digest(&ring).unwrap(), digest(&fresh).unwrap());
    }

    #[test]
    fn decay_is_monotonic_sign_preserving_and_overflow_free() {
        assert_eq!(decayed_sentiment(1_000, 100, 100), 1_000);
        assert_eq!(
            decayed_sentiment(1_000, 100, 100 + MEMORY_DECAY_HALF_LIFE_TICKS),
            500
        );
        assert_eq!(
            decayed_sentiment(-1_000, 100, 100 + MEMORY_DECAY_HALF_LIFE_TICKS),
            -500
        );
        assert_eq!(
            decayed_sentiment(1_000, 100, 100 + 3 * MEMORY_DECAY_HALF_LIFE_TICKS),
            250
        );
        assert_eq!(decayed_sentiment(1_000, 0, u64::MAX), 0);
        assert_eq!(decayed_sentiment(-1_000, 0, u64::MAX), 0);
    }

    #[test]
    fn crowded_gossip_keeps_strongest_distinct_reports_across_restore() {
        const REPORTS: usize = MAX_MEMORIES_PER_RESIDENT + 4;
        const LISTENER: usize = REPORTS + 1;
        let positions = [pos(0, 0); LISTENER + 1];
        for reverse in [false, true] {
            let mut bank = ResidentMemoryBank::new();
            bank.preallocate_for_residents(positions.len());
            for slot in 0..=REPORTS {
                // Two speakers repeat the strongest key before the cutoff.
                let rank = if reverse { REPORTS - slot } else { slot };
                let id = rank.min(REPORTS - 1);
                bank.record_firsthand(
                    slot,
                    300,
                    MemorySubject::Actor(id),
                    MemoryEvent::HelpedTask,
                    (id as i32 + 1) * 100,
                )
                .unwrap();
            }
            let mut restored = ResidentMemoryBank::restore(&bank.save().unwrap()).unwrap();
            for state in [&mut bank, &mut restored] {
                let delivered = state.propagate_gossip(&positions, 300, GOSSIP_HEARING_RADIUS_MM);
                // Each speaker already knows one key. The listener knows none.
                assert_eq!(delivered, LISTENER * (REPORTS - 1) + REPORTS);
                let ring = state.ring(LISTENER).unwrap();
                assert_eq!(ring.len(), MAX_MEMORIES_PER_RESIDENT);
                for (index, memory) in ring.iter().enumerate() {
                    assert_eq!(
                        memory.subject_actor,
                        MemorySubject::Actor(REPORTS - 1 - index)
                    );
                }
                let first_speaker = if reverse { 0 } else { REPORTS - 1 };
                assert_eq!(ring.oldest().unwrap().source_resident, Some(first_speaker));
            }
            assert_eq!(bank.save().unwrap(), restored.save().unwrap());
            assert_eq!(
                ResidentMemoryBank::restore(&bank.save().unwrap()).unwrap(),
                bank
            );
        }
    }

    #[test]
    fn gossip_respects_hearing_radius_hop_bound_attenuation_and_deduplication() {
        let mut bank = ResidentMemoryBank::new();
        let event = MemoryEvent::GiftedCraft {
            item_kind: ItemKind::Blade,
            quality: 86,
            maker: Maker::Actor(1),
        };
        assert_eq!(
            bank.record_firsthand(0, 60, MemorySubject::Actor(1), event, 1_000),
            Ok(true)
        );
        // Duplicate at the same (origin_tick, subject_actor, event_kind) is rejected cleanly.
        assert_eq!(
            bank.record_firsthand(0, 60, MemorySubject::Actor(1), event, 900),
            Ok(false)
        );

        // Chain of 4 residents spaced 5 m apart (inside 6 m hearing radius between neighbours,
        // outside between non-neighbours).
        let positions = [pos(0, 0), pos(5_000, 0), pos(10_000, 0), pos(15_000, 0)];

        // Tick 300: hop 0 -> hop 1 (resident 0 tells resident 1 only).
        assert_eq!(
            bank.propagate_gossip(&positions, 300, GOSSIP_HEARING_RADIUS_MM),
            1
        );
        let r1 = bank.ring(1).unwrap().newest().unwrap();
        assert_eq!(r1.hops, 1);
        assert_eq!(r1.source_resident, Some(0));
        assert_eq!(r1.initial_sentiment, 500);
        assert!(bank.ring(2).is_none());

        // Tick 600: hop 1 -> hop 2 (resident 1 tells resident 2; resident 0 does not re-tell 1).
        assert_eq!(
            bank.propagate_gossip(&positions, 600, GOSSIP_HEARING_RADIUS_MM),
            1
        );
        let r2 = bank.ring(2).unwrap().newest().unwrap();
        assert_eq!(r2.hops, MAX_GOSSIP_HOPS);
        assert_eq!(r2.source_resident, Some(1));
        assert_eq!(r2.initial_sentiment, 250);
        assert!(bank.ring(3).is_none());

        // Tick 900: hop 2 is at MAX_GOSSIP_HOPS, so resident 3 NEVER hears it.
        assert_eq!(
            bank.propagate_gossip(&positions, 900, GOSSIP_HEARING_RADIUS_MM),
            0
        );
        assert!(bank.ring(3).is_none());
    }

    #[test]
    fn snapshot_restore_preserves_state_and_canonical_digest() {
        let mut bank = ResidentMemoryBank::new();
        bank.record_firsthand(
            0,
            120,
            MemorySubject::Actor(0),
            MemoryEvent::BridgeRepair {
                carrier: Actor::A,
                maker: Some(Actor::B),
            },
            1_000,
        )
        .unwrap();
        bank.record_firsthand(
            1,
            180,
            MemorySubject::Actor(1),
            MemoryEvent::MarketTrade {
                item_kind: ItemKind::Pot,
                price_coins: 25,
                quantity: 2,
            },
            300,
        )
        .unwrap();
        let positions = [pos(0, 0), pos(2_000, 0)];
        bank.propagate_gossip(&positions, 300, GOSSIP_HEARING_RADIUS_MM);

        let before_digest = bank.digest().unwrap();
        let saved = bank.save().unwrap();
        let restored = ResidentMemoryBank::restore(&saved).unwrap();
        assert_eq!(restored, bank);
        assert_eq!(restored.digest().unwrap(), before_digest);
        assert_eq!(restored.save().unwrap(), saved);
    }
}
