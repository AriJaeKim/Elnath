//! AI inhabitation foundation: symmetric agency (`SeatKind`), bounded LOS+AOI
//! semantic perception (`AgentObservation`), and Bonabeau integer division of
//! labor (`TaskThresholds` / `DivisionOfLabor`).
//!
//! All types and step functions here are strictly deterministic, pure-integer
//! (zero floats), and heap-free on hot paths.

use crate::{
    BuildingKind, Goal, ItemKind, LocalEvent, PositionMm, RegionId, RegionIntent, Simulation,
    TimeOfDay, Weather, digest,
};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, SeqAccess, Visitor},
    ser::{
        SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
        SerializeTupleStruct, SerializeTupleVariant,
    },
};
use std::fmt;

/// Schema version for [`AgentObservation`] packets.
pub const AGENT_OBSERVATION_SCHEMA: u8 = 1;
/// Hard serialized size cap in Postcard v1.x wire bytes for [`AgentObservation`].
pub const MAX_OBSERVATION_POSTCARD_BYTES: usize = 2_048;
/// Default AOI perception radius in millimetres (48 m, matching `MECHANICS_LOCK.md` §2).
pub const DEFAULT_AOI_RADIUS_MM: i32 = 48_000;
/// Direct interaction reach in millimetres (2 m, matching `MECHANICS_LOCK.md` §1).
pub const OBSERVATION_INTERACTION_REACH_MM: i64 = 2_000;
/// Exact squared direct interaction reach in `mm^2` (`2_000^2`).
const OBSERVATION_INTERACTION_REACH_SQ_MM: u128 =
    (OBSERVATION_INTERACTION_REACH_MM as u128) * (OBSERVATION_INTERACTION_REACH_MM as u128);
/// Workshop station interaction reach in millimetres (1.5 m).
pub const OBSERVATION_STATION_REACH_MM: i64 = 1_500;
/// Exact squared workshop station reach in `mm^2` (`1_500^2`).
const OBSERVATION_STATION_REACH_SQ_MM: u128 =
    (OBSERVATION_STATION_REACH_MM as u128) * (OBSERVATION_STATION_REACH_MM as u128);
/// Maximum LOS-visible entities included in one [`AgentObservation`].
pub const MAX_OBSERVED_ENTITIES: usize = 16;
/// Maximum nearby landmarks included in one [`AgentObservation`].
pub const MAX_OBSERVED_LANDMARKS: usize = 8;
/// Maximum legal intent tags advertised in one [`AgentObservation`].
pub const MAX_OBSERVED_LEGAL_INTENTS: usize = 8;
/// Maximum permitted episodic memory facts attached to one [`AgentObservation`].
pub const MAX_OBSERVED_MEMORIES: usize = 8;
/// Maximum active obligations attached to one [`AgentObservation`].
pub const MAX_OBSERVED_OBLIGATIONS: usize = 4;

/// Maximum residents tracked in one [`DivisionOfLabor`] settlement table.
pub const BONABEAU_MAX_RESIDENTS: usize = 16;
/// Number of distinct settlement labor roles in [`DivisionOfLabor`].
pub const BONABEAU_ROLES: usize = 6;
/// Sentinel indicating a resident is idle (no role claimed on the last step).
pub const BONABEAU_ROLE_IDLE: u8 = 0xFF;
/// Hard byte-size ceiling for [`DivisionOfLabor`] (Polymath 76).
pub const MAX_DIVISION_OF_LABOR_BYTES: usize = 208;
/// Initial uniform response threshold (permille scale, `100..=1_000`).
pub const BONABEAU_INITIAL_THRESHOLD: u16 = 500;
/// Minimum response threshold floor (prevents zero-division / total lock-in).
pub const BONABEAU_MIN_THRESHOLD: u16 = 50;
/// Maximum response threshold ceiling.
pub const BONABEAU_MAX_THRESHOLD: u16 = 1_000;
/// Threshold reinforcement decrement when a resident performs a role.
pub const BONABEAU_LEARN_DELTA: u16 = 35;
/// Threshold forgetting increment for unperformed roles on each step.
pub const BONABEAU_FORGET_DELTA: u16 = 8;
/// Basis-point scale (`10_000` = 100.00%) for integer Hill-function evaluation.
pub const BONABEAU_BPS_SCALE: u64 = 10_000;

/// Seat identity class for any actor occupying a region seat.
///
/// Strict symmetric-agency invariant (Polymath 71): `SeatKind` is strictly
/// provenance/disclosure metadata and MUST NEVER grant capability bypasses,
/// extra stamina, extended reach, or alternate validation rules.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SeatKind {
    #[default]
    Human,
    AiResident,
    AiVisitor,
}

impl SeatKind {
    /// Every defined [`SeatKind`] variant in canonical order.
    pub const ALL: [Self; 3] = [Self::Human, Self::AiResident, Self::AiVisitor];

    /// Whether this seat is driven by an AI controller rather than a human.
    pub const fn is_ai(self) -> bool {
        !matches!(self, Self::Human)
    }

    /// Canonical snake_case wire label matching JSON/Python tooling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::AiResident => "ai_resident",
            Self::AiVisitor => "ai_visitor",
        }
    }

    /// Strict zero-privilege invariant: no [`SeatKind`] ever bypasses checks.
    pub const fn has_capability_bypass(self) -> bool {
        false
    }
}

/// Validates a [`RegionIntent`] for `slot` under strict zero-privilege parity.
///
/// Regardless of [`SeatKind`], every seat passes through the exact same
/// authoritative [`Simulation::check`] stamina, inventory, cooldown, distance,
/// and LOS preconditions with zero capability bypasses.
pub fn validate_intent_for_seat(
    sim: &Simulation,
    slot: usize,
    seat_kind: SeatKind,
    intent: RegionIntent,
) -> Result<(), &'static str> {
    let _ = seat_kind.has_capability_bypass();
    sim.check(slot, intent)
}

/// Pure-integer snapshot of shared action preconditions checked symmetrically
/// across all [`SeatKind`]s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SymmetricActionCheck {
    pub stamina: u16,
    pub required_stamina: u16,
    pub inventory_used: u8,
    pub inventory_cap: u8,
    pub requires_free_slot: bool,
    pub cooldown_remaining_ticks: u16,
    pub distance_mm: u32,
    pub max_reach_mm: u32,
    pub has_los: bool,
    pub requires_los: bool,
}

/// Structured rejection for [`SymmetricActionCheck::evaluate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgencyCheckError {
    OnCooldown,
    InsufficientStamina,
    InventoryFull,
    OutOfRange,
    NoLineOfSight,
}

impl SymmetricActionCheck {
    /// Evaluates identical stamina, inventory, cooldown, distance, and LOS
    /// preconditions for any [`SeatKind`] with zero privilege bypasses.
    pub const fn evaluate(self, _seat_kind: SeatKind) -> Result<(), AgencyCheckError> {
        if self.cooldown_remaining_ticks > 0 {
            return Err(AgencyCheckError::OnCooldown);
        }
        if self.stamina < self.required_stamina {
            return Err(AgencyCheckError::InsufficientStamina);
        }
        if self.requires_free_slot && self.inventory_used >= self.inventory_cap {
            return Err(AgencyCheckError::InventoryFull);
        }
        if self.distance_mm > self.max_reach_mm {
            return Err(AgencyCheckError::OutOfRange);
        }
        if self.requires_los && !self.has_los {
            return Err(AgencyCheckError::NoLineOfSight);
        }
        Ok(())
    }
}

fn deserialize_bounded_vec<'de, D, T, const LIMIT: usize>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct BoundedSeq<T, const LIMIT: usize>(std::marker::PhantomData<T>);

    impl<'de, T: Deserialize<'de>, const LIMIT: usize> Visitor<'de> for BoundedSeq<T, LIMIT> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "a sequence of at most {LIMIT} items")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(LIMIT));
            while let Some(item) = seq.next_element()? {
                if out.len() >= LIMIT {
                    return Err(de::Error::invalid_length(LIMIT + 1, &self));
                }
                out.push(item);
            }
            Ok(out)
        }
    }

    d.deserialize_seq(BoundedSeq::<T, LIMIT>(std::marker::PhantomData))
}

/// Kind of entity visible inside an [`AgentObservation`] AOI+LOS snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ObservedEntityKind {
    Actor { slot: u16, seat: SeatKind },
    Resident { slot: u8, lot_slot: u8 },
}

/// One LOS-visible entity within the observer's AOI radius.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedEntity {
    pub kind: ObservedEntityKind,
    pub pos_mm: [i32; 3],
    pub dist_mm: u32,
    pub goal: Option<Goal>,
    pub has_los: bool,
    pub can_interact: bool,
}

/// Semantic kind of nearby settlement landmark.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservedLandmarkKind {
    Cottage,
    Forge,
    Plaza,
    Stall,
}

/// One bounded nearby landmark in integer millimetres.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedLandmark {
    pub kind: ObservedLandmarkKind,
    pub lot_slot: Option<u8>,
    pub pos_mm: [i32; 3],
    pub dist_mm: u32,
    pub within_reach: bool,
}

/// Compact legal-intent tag advertised to an AI inhabitant for the current tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LegalIntentTag {
    Move,
    Greet,
    Help,
    Gather,
    Craft,
    Gift,
    UseItem,
    Barter,
    Buy,
    Dodge,
    Idle,
}

/// Bounded permitted episodic memory summary (pure integers, zero free text).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedMemoryFact {
    pub fact_id: u64,
    pub tick: u64,
    pub subject_slot: u16,
    pub sentiment: i16,
    pub hops: u8,
}

/// Bounded active settlement obligation / commission reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedObligation {
    pub obligation_id: u64,
    pub due_day: u32,
    pub item_kind: ItemKind,
    pub min_quality: u8,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAgentObservation {
    schema_version: u8,
    tick: u64,
    region: RegionId,
    observer_slot: u16,
    seat_kind: SeatKind,
    self_pos_mm: [i32; 3],
    self_stamina: u16,
    self_max_stamina: u16,
    inventory_used: u8,
    inventory_cap: u8,
    dodging: bool,
    grounded: bool,
    day: u32,
    time_of_day: TimeOfDay,
    weather: Weather,
    local_event: Option<LocalEvent>,
    aoi_radius_mm: i32,
    #[serde(deserialize_with = "deserialize_bounded_vec::<_, _, MAX_OBSERVED_ENTITIES>")]
    entities: Vec<ObservedEntity>,
    #[serde(deserialize_with = "deserialize_bounded_vec::<_, _, MAX_OBSERVED_LANDMARKS>")]
    landmarks: Vec<ObservedLandmark>,
    #[serde(deserialize_with = "deserialize_bounded_vec::<_, _, MAX_OBSERVED_LEGAL_INTENTS>")]
    legal_intents: Vec<LegalIntentTag>,
    #[serde(deserialize_with = "deserialize_bounded_vec::<_, _, MAX_OBSERVED_MEMORIES>")]
    memory_facts: Vec<ObservedMemoryFact>,
    #[serde(deserialize_with = "deserialize_bounded_vec::<_, _, MAX_OBSERVED_OBLIGATIONS>")]
    obligations: Vec<ObservedObligation>,
}

/// Bounded LOS+AOI semantic perception packet for one seat (Polymath 71).
///
/// Pure integer coordinates (`mm`), strictly capped collections, unknown fields
/// denied, validated during deserialization via [`RawAgentObservation`], and
/// guaranteed to encode in `<= 2_048` Postcard v1.x wire bytes even at
/// worst-case maximum cardinality and maximum varint widths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawAgentObservation")]
pub struct AgentObservation {
    pub schema_version: u8,
    pub tick: u64,
    pub region: RegionId,
    pub observer_slot: u16,
    pub seat_kind: SeatKind,
    pub self_pos_mm: [i32; 3],
    pub self_stamina: u16,
    pub self_max_stamina: u16,
    pub inventory_used: u8,
    pub inventory_cap: u8,
    pub dodging: bool,
    pub grounded: bool,
    pub day: u32,
    pub time_of_day: TimeOfDay,
    pub weather: Weather,
    pub local_event: Option<LocalEvent>,
    pub aoi_radius_mm: i32,
    pub entities: Vec<ObservedEntity>,
    pub landmarks: Vec<ObservedLandmark>,
    pub legal_intents: Vec<LegalIntentTag>,
    pub memory_facts: Vec<ObservedMemoryFact>,
    pub obligations: Vec<ObservedObligation>,
}

impl TryFrom<RawAgentObservation> for AgentObservation {
    type Error = &'static str;

    fn try_from(raw: RawAgentObservation) -> Result<Self, Self::Error> {
        let obs = Self {
            schema_version: raw.schema_version,
            tick: raw.tick,
            region: raw.region,
            observer_slot: raw.observer_slot,
            seat_kind: raw.seat_kind,
            self_pos_mm: raw.self_pos_mm,
            self_stamina: raw.self_stamina,
            self_max_stamina: raw.self_max_stamina,
            inventory_used: raw.inventory_used,
            inventory_cap: raw.inventory_cap,
            dodging: raw.dodging,
            grounded: raw.grounded,
            day: raw.day,
            time_of_day: raw.time_of_day,
            weather: raw.weather,
            local_event: raw.local_event,
            aoi_radius_mm: raw.aoi_radius_mm,
            entities: raw.entities,
            landmarks: raw.landmarks,
            legal_intents: raw.legal_intents,
            memory_facts: raw.memory_facts,
            obligations: raw.obligations,
        };
        obs.validate()?;
        Ok(obs)
    }
}

impl AgentObservation {
    /// Builds a deterministic, LOS-filtered, AOI-bounded perception packet from
    /// authoritative [`Simulation`] state using pure integer geometry.
    pub fn from_simulation(
        sim: &Simulation,
        region: RegionId,
        observer_slot: usize,
        seat_kind: SeatKind,
        aoi_radius_mm: i32,
        seat_kinds: &[SeatKind],
    ) -> Result<Self, &'static str> {
        let self_body = sim.actor_body(observer_slot).ok_or("Unknown actor")?;
        let self_pos = self_body.position;
        let observer_slot_u16 =
            u16::try_from(observer_slot).map_err(|_| "Observer slot exceeds u16")?;
        let radius = aoi_radius_mm.max(0);
        let radius_u128 = u128::try_from(radius).unwrap_or(0);
        let radius_sq = radius_u128 * radius_u128;

        let mut ranked_entities = Vec::new();
        for other_slot in 0..sim.actor_count() {
            if other_slot == observer_slot {
                continue;
            }
            let Some(other_pos) = sim.actor(other_slot) else {
                continue;
            };
            let dist_sq = distance_sq_mm(self_pos, other_pos);
            if dist_sq > radius_sq || !sim.has_line_of_sight(self_pos, other_pos) {
                continue;
            }
            let dist_mm = isqrt_u128(dist_sq).min(u128::from(u32::MAX)) as u32;
            let other_seat = seat_kinds
                .get(other_slot)
                .copied()
                .unwrap_or(SeatKind::Human);
            let slot_u16 = u16::try_from(other_slot).unwrap_or(u16::MAX);
            ranked_entities.push((
                dist_sq,
                ObservedEntity {
                    kind: ObservedEntityKind::Actor {
                        slot: slot_u16,
                        seat: other_seat,
                    },
                    pos_mm: other_pos.0,
                    dist_mm,
                    goal: None,
                    has_los: true,
                    can_interact: dist_sq <= OBSERVATION_INTERACTION_REACH_SQ_MM,
                },
            ));
        }

        for (slot, resident) in sim.residents().iter().enumerate() {
            let pos = resident.position();
            let dist_sq = distance_sq_mm(self_pos, pos);
            if dist_sq > radius_sq || !sim.has_line_of_sight(self_pos, pos) {
                continue;
            }
            let dist_mm = isqrt_u128(dist_sq).min(u128::from(u32::MAX)) as u32;
            let slot_u8 = u8::try_from(slot).unwrap_or(u8::MAX);
            ranked_entities.push((
                dist_sq,
                ObservedEntity {
                    kind: ObservedEntityKind::Resident {
                        slot: slot_u8,
                        lot_slot: resident.profile.home.slot,
                    },
                    pos_mm: pos.0,
                    dist_mm,
                    goal: Some(resident.routine.goal),
                    has_los: true,
                    can_interact: dist_sq <= OBSERVATION_INTERACTION_REACH_SQ_MM,
                },
            ));
        }
        ranked_entities.sort_by_key(|(dist_sq, e)| (*dist_sq, e.kind));
        ranked_entities.truncate(MAX_OBSERVED_ENTITIES);
        let entities: Vec<ObservedEntity> = ranked_entities.into_iter().map(|(_, e)| e).collect();

        let mut ranked_landmarks = Vec::new();
        let stall = sim.stall();
        let stall_dist_sq = distance_sq_mm(self_pos, stall);
        if stall_dist_sq <= radius_sq {
            let dist_mm = isqrt_u128(stall_dist_sq).min(u128::from(u32::MAX)) as u32;
            ranked_landmarks.push((
                stall_dist_sq,
                ObservedLandmark {
                    kind: ObservedLandmarkKind::Stall,
                    lot_slot: None,
                    pos_mm: stall.0,
                    dist_mm,
                    within_reach: stall_dist_sq <= OBSERVATION_INTERACTION_REACH_SQ_MM,
                },
            ));
        }
        for resident in sim.residents() {
            let home_pos = resident.home();
            let dist_sq = distance_sq_mm(self_pos, home_pos);
            if dist_sq <= radius_sq {
                let dist_mm = isqrt_u128(dist_sq).min(u128::from(u32::MAX)) as u32;
                let kind = match resident.profile.background {
                    crate::Background::TravellingSmith => ObservedLandmarkKind::Forge,
                    _ => ObservedLandmarkKind::Cottage,
                };
                ranked_landmarks.push((
                    dist_sq,
                    ObservedLandmark {
                        kind,
                        lot_slot: Some(resident.profile.home.slot),
                        pos_mm: home_pos.0,
                        dist_mm,
                        within_reach: dist_sq <= OBSERVATION_STATION_REACH_SQ_MM,
                    },
                ));
            }
        }
        ranked_landmarks.sort_by_key(|(dist_sq, l)| (*dist_sq, l.kind, l.lot_slot));
        ranked_landmarks.truncate(MAX_OBSERVED_LANDMARKS);
        let landmarks: Vec<ObservedLandmark> =
            ranked_landmarks.into_iter().map(|(_, l)| l).collect();

        let stamina = sim.stamina(observer_slot).ok_or("Unknown actor")?;
        let inv = sim.inventory(observer_slot).ok_or("Unknown actor")?;
        let inv_used = u8::try_from(inv.items().len()).unwrap_or(u8::MAX);
        let inv_cap = u8::try_from(crate::INVENTORY_SLOTS).unwrap_or(u8::MAX);
        let dodging = sim.dodge(observer_slot).is_some();

        let mut legal_intents = Vec::with_capacity(MAX_OBSERVED_LEGAL_INTENTS);
        legal_intents.push(LegalIntentTag::Idle);
        if sim
            .check(observer_slot, RegionIntent::Move([0, 0, 0]))
            .is_ok()
        {
            legal_intents.push(LegalIntentTag::Move);
        }
        if !dodging && sim.check(observer_slot, RegionIntent::Gather).is_ok() {
            legal_intents.push(LegalIntentTag::Gather);
        }
        if !dodging
            && entities.iter().any(|e| match e.kind {
                ObservedEntityKind::Resident { slot, .. } if e.can_interact => sim
                    .residents()
                    .get(usize::from(slot))
                    .is_some_and(|resident| {
                        sim.check(observer_slot, RegionIntent::Greet(resident.profile.id))
                            .is_ok()
                    }),
                _ => false,
            })
        {
            legal_intents.push(LegalIntentTag::Greet);
        }
        if !dodging
            && entities.iter().any(|e| match e.kind {
                ObservedEntityKind::Resident { slot, .. } if e.can_interact => sim
                    .residents()
                    .get(usize::from(slot))
                    .is_some_and(|resident| {
                        sim.check(observer_slot, RegionIntent::Help(resident.profile.id))
                            .is_ok()
                    }),
                _ => false,
            })
        {
            legal_intents.push(LegalIntentTag::Help);
        }
        if !dodging
            && sim
                .check(observer_slot, RegionIntent::Dodge([1, 0]))
                .is_ok()
        {
            legal_intents.push(LegalIntentTag::Dodge);
        }
        legal_intents.truncate(MAX_OBSERVED_LEGAL_INTENTS);

        let clock = sim.clock();
        let obs = Self {
            schema_version: AGENT_OBSERVATION_SCHEMA,
            tick: sim.tick(),
            region,
            observer_slot: observer_slot_u16,
            seat_kind,
            self_pos_mm: self_pos.0,
            self_stamina: stamina.current(),
            self_max_stamina: crate::MAX_STAMINA,
            inventory_used: inv_used,
            inventory_cap: inv_cap,
            dodging,
            grounded: self_body.grounded(),
            day: u32::try_from(clock.day).unwrap_or(u32::MAX),
            time_of_day: clock.time,
            weather: clock.weather,
            local_event: sim.local_event(),
            aoi_radius_mm: radius,
            entities,
            landmarks,
            legal_intents,
            memory_facts: Vec::new(),
            obligations: Vec::new(),
        };
        obs.validate()?;
        Ok(obs)
    }

    /// Verifies structural caps and the `<= 2_048 B` Postcard wire ceiling.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.schema_version != AGENT_OBSERVATION_SCHEMA {
            return Err("Unsupported AgentObservation schema_version");
        }
        if self.aoi_radius_mm < 0 {
            return Err("Negative AOI radius");
        }
        if self.entities.len() > MAX_OBSERVED_ENTITIES
            || self.landmarks.len() > MAX_OBSERVED_LANDMARKS
            || self.legal_intents.len() > MAX_OBSERVED_LEGAL_INTENTS
            || self.memory_facts.len() > MAX_OBSERVED_MEMORIES
            || self.obligations.len() > MAX_OBSERVED_OBLIGATIONS
        {
            return Err("AgentObservation collection bound exceeded");
        }
        let wire_len = self
            .postcard_byte_len()
            .map_err(|_| "AgentObservation postcard encode failed")?;
        if wire_len > MAX_OBSERVATION_POSTCARD_BYTES {
            return Err("AgentObservation exceeds 2048 B postcard budget");
        }
        Ok(())
    }

    /// Exact Postcard v1.x wire encoding of this observation.
    pub fn to_postcard_vec(&self) -> Result<Vec<u8>, PostcardEncodeError> {
        postcard_to_vec(self)
    }

    /// Exact Postcard v1.x wire length in bytes.
    pub fn postcard_byte_len(&self) -> Result<usize, PostcardEncodeError> {
        postcard_serialized_len(self)
    }

    /// Deterministic lowercase 64-char BLAKE3 hex digest of this observation.
    pub fn digest_hex(&self) -> Result<String, &'static str> {
        digest(self).map_err(|_| "Failed to digest AgentObservation")
    }

    /// Deterministic 32-byte BLAKE3 digest of this observation.
    pub fn digest_bytes(&self) -> Result<[u8; 32], &'static str> {
        let hex = self.digest_hex()?;
        decode_hex_32(&hex)
    }
}

/// Converts a [`BuildingKind`] to its [`ObservedLandmarkKind`].
pub const fn landmark_kind_for_building(kind: BuildingKind) -> ObservedLandmarkKind {
    match kind {
        BuildingKind::Cottage => ObservedLandmarkKind::Cottage,
        BuildingKind::Forge => ObservedLandmarkKind::Forge,
    }
}

/// Decodes a 64-character lowercase hex digest into `[u8; 32]`.
pub fn decode_hex_32(hex: &str) -> Result<[u8; 32], &'static str> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return Err("Expected 64-character lowercase hex digest");
    }
    let mut out = [0_u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = decode_lower_hex_nibble(bytes[i * 2])?;
        let lo = decode_lower_hex_nibble(bytes[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

/// Encodes `[u8; 32]` into a 64-character lowercase hex string.
pub fn encode_hex_32(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0F)]));
    }
    out
}

const fn decode_lower_hex_nibble(b: u8) -> Result<u8, &'static str> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        _ => Err("Digest must contain only lowercase hex digits"),
    }
}

/// Exact unsigned squared Euclidean distance in `mm^2` using widening `u128`
/// `abs_diff` so extreme `i32` coordinates can never overflow.
fn distance_sq_mm(a: PositionMm, b: PositionMm) -> u128 {
    let dx = u128::from(a.0[0].abs_diff(b.0[0]));
    let dy = u128::from(a.0[1].abs_diff(b.0[1]));
    let dz = u128::from(a.0[2].abs_diff(b.0[2]));
    dx * dx + dy * dy + dz * dz
}

/// Exact integer squared-distance reach comparison (zero floor-truncation bias,
/// zero overflow across full `i32` coordinate range).
pub fn within_reach_mm(a: PositionMm, b: PositionMm, reach_mm: u32) -> bool {
    let reach = u128::from(reach_mm);
    distance_sq_mm(a, b) <= reach * reach
}

const fn isqrt_u128(n: u128) -> u128 {
    if n < 2 {
        return n;
    }
    let shift = (128 - n.leading_zeros()).div_ceil(2);
    let mut x = 1_u128 << shift;
    loop {
        let next = (x + n / x) >> 1;
        if next >= x {
            return x;
        }
        x = next;
    }
}

// ---------------------------------------------------------------------------
// Bonabeau Integer Division of Labor (Polymath 76)
// ---------------------------------------------------------------------------

/// Six settlement labor roles for Bonabeau adaptive response-threshold division.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaborRole {
    Gather = 0,
    Craft = 1,
    Repair = 2,
    Market = 3,
    Hospitality = 4,
    Patrol = 5,
}

impl LaborRole {
    pub const ALL: [Self; BONABEAU_ROLES] = [
        Self::Gather,
        Self::Craft,
        Self::Repair,
        Self::Market,
        Self::Hospitality,
        Self::Patrol,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: u8) -> Option<Self> {
        match idx {
            0 => Some(Self::Gather),
            1 => Some(Self::Craft),
            2 => Some(Self::Repair),
            3 => Some(Self::Market),
            4 => Some(Self::Hospitality),
            5 => Some(Self::Patrol),
            _ => None,
        }
    }
}

/// Per-resident response thresholds across the 6 [`LaborRole`]s (`12 B`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskThresholds {
    pub values: [u16; BONABEAU_ROLES],
}

impl Default for TaskThresholds {
    fn default() -> Self {
        Self::uniform(BONABEAU_INITIAL_THRESHOLD)
    }
}

impl TaskThresholds {
    /// Initializes every role threshold to the same clamped baseline.
    pub const fn uniform(value: u16) -> Self {
        let clamped = clamp_u16(value, BONABEAU_MIN_THRESHOLD, BONABEAU_MAX_THRESHOLD);
        Self {
            values: [clamped; BONABEAU_ROLES],
        }
    }

    /// Reads the threshold for `role`.
    pub const fn get(&self, role: LaborRole) -> u16 {
        self.values[role.index()]
    }

    /// Reinforces `performed` (lowering its threshold) and gradually raises all
    /// other role thresholds, staying within `[MIN, MAX]`.
    pub fn adapt(&mut self, performed: LaborRole) {
        let chosen = performed.index();
        for (idx, theta) in self.values.iter_mut().enumerate() {
            if idx == chosen {
                *theta = theta
                    .saturating_sub(BONABEAU_LEARN_DELTA)
                    .max(BONABEAU_MIN_THRESHOLD);
            } else {
                *theta = theta
                    .saturating_add(BONABEAU_FORGET_DELTA)
                    .min(BONABEAU_MAX_THRESHOLD);
            }
        }
    }
}

/// Pure-integer Bonabeau adaptive response-threshold specialization table across
/// up to 16 residents in exact `208 B` (`16 * 12 B` thresholds + `16 B` roles).
///
/// Zero floats, zero heap allocations in [`Self::step`].
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DivisionOfLabor {
    pub thresholds: [TaskThresholds; BONABEAU_MAX_RESIDENTS],
    pub assigned_role: [u8; BONABEAU_MAX_RESIDENTS],
}

impl Default for DivisionOfLabor {
    fn default() -> Self {
        Self::new()
    }
}

impl DivisionOfLabor {
    /// Creates a fresh table with uniform thresholds and all residents idle.
    pub const fn new() -> Self {
        Self {
            thresholds: [TaskThresholds::uniform(BONABEAU_INITIAL_THRESHOLD);
                BONABEAU_MAX_RESIDENTS],
            assigned_role: [BONABEAU_ROLE_IDLE; BONABEAU_MAX_RESIDENTS],
        }
    }

    /// Pure-integer Hill response probability in basis points (`0..=10_000`):
    /// `floor(s^2 * 10_000 / (s^2 + theta^2))`.
    pub const fn hill_probability_bps(stimulus: u16, threshold: u16) -> u16 {
        if stimulus == 0 {
            return 0;
        }
        let s = stimulus as u64;
        let t = threshold as u64;
        let s2 = s * s;
        let denom = s2 + t * t;
        if denom == 0 {
            return BONABEAU_BPS_SCALE as u16;
        }
        ((s2 * BONABEAU_BPS_SCALE) / denom) as u16
    }

    /// Returns the resident's currently assigned [`LaborRole`], if any.
    pub const fn assigned(&self, resident_slot: usize) -> Option<LaborRole> {
        if resident_slot >= BONABEAU_MAX_RESIDENTS {
            return None;
        }
        LaborRole::from_index(self.assigned_role[resident_slot])
    }

    /// Advances one deterministic specialization step across `active_residents`
    /// (`0..=16`) with zero heap allocations and zero floating-point math.
    ///
    /// Returns the number of residents assigned to an active role this step.
    pub fn step(
        &mut self,
        stimuli: &[u16; BONABEAU_ROLES],
        active_residents: usize,
        tick: u64,
        seed: u64,
    ) -> u8 {
        let count = active_residents.min(BONABEAU_MAX_RESIDENTS);
        let mut active_assigned = 0_u8;

        // Track remaining unmet demand per role so early claimants reduce
        // stimulus for subsequent residents on the same tick, driving natural
        // multi-role coverage across the settlement without heap allocation.
        let mut remaining_stimuli = *stimuli;

        for slot in 0..count {
            let mut best_role: Option<LaborRole> = None;
            let mut best_margin: u16 = 0;

            for role in LaborRole::ALL {
                let idx = role.index();
                let stim = remaining_stimuli[idx];
                if stim == 0 {
                    continue;
                }
                let theta = self.thresholds[slot].values[idx];
                let prob_bps = Self::hill_probability_bps(stim, theta);
                let roll = deterministic_roll_bps(seed, tick, slot as u64, idx as u64);
                if roll < prob_bps {
                    let margin = prob_bps - roll;
                    if best_role.is_none() || margin > best_margin {
                        best_role = Some(role);
                        best_margin = margin;
                    }
                }
            }

            if let Some(role) = best_role {
                self.assigned_role[slot] = role as u8;
                self.thresholds[slot].adapt(role);
                let idx = role.index();
                // Each assigned resident absorbs one share of role demand.
                let relief = remaining_stimuli[idx].div_ceil(count.max(1) as u16);
                remaining_stimuli[idx] = remaining_stimuli[idx].saturating_sub(relief);
                active_assigned = active_assigned.saturating_add(1);
            } else {
                self.assigned_role[slot] = BONABEAU_ROLE_IDLE;
            }
        }

        for role_slot in self.assigned_role.iter_mut().skip(count) {
            *role_slot = BONABEAU_ROLE_IDLE;
        }

        active_assigned
    }
}

const fn clamp_u16(value: u16, min: u16, max: u16) -> u16 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

const fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

const fn deterministic_roll_bps(seed: u64, tick: u64, slot: u64, role: u64) -> u16 {
    let mixed = splitmix64(
        seed ^ splitmix64(tick.wrapping_add(slot.wrapping_mul(0x517C_C1B7_2722_0A95)))
            ^ splitmix64(role.wrapping_add(1)),
    );
    (mixed % BONABEAU_BPS_SCALE) as u16
}

// ---------------------------------------------------------------------------
// Zero-dependency Postcard v1.x wire serializer (exact wire-format parity)
// ---------------------------------------------------------------------------

/// Error returned by [`postcard_to_vec`] or [`postcard_serialized_len`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PostcardEncodeError {
    MissingLength,
    Message(String),
}

impl fmt::Display for PostcardEncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingLength => f.write_str("postcard requires known sequence/map length"),
            Self::Message(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for PostcardEncodeError {}

impl serde::ser::Error for PostcardEncodeError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self::Message(msg.to_string())
    }
}

/// Encodes `value` into the exact Postcard v1.x wire format without requiring
/// an external crate dependency in `elnath_sim`.
pub fn postcard_to_vec<T: Serialize>(value: &T) -> Result<Vec<u8>, PostcardEncodeError> {
    let mut ser = PostcardSerializer { out: Vec::new() };
    value.serialize(&mut ser)?;
    Ok(ser.out)
}

/// Computes the exact Postcard v1.x serialized byte length of `value`.
pub fn postcard_serialized_len<T: Serialize>(value: &T) -> Result<usize, PostcardEncodeError> {
    Ok(postcard_to_vec(value)?.len())
}

struct PostcardSerializer {
    out: Vec<u8>,
}

impl PostcardSerializer {
    fn push_varint_u64(&mut self, mut value: u64) {
        loop {
            let byte = (value & 0x7F) as u8;
            value >>= 7;
            if value == 0 {
                self.out.push(byte);
                break;
            }
            self.out.push(byte | 0x80);
        }
    }

    fn push_varint_u128(&mut self, mut value: u128) {
        loop {
            let byte = (value & 0x7F) as u8;
            value >>= 7;
            if value == 0 {
                self.out.push(byte);
                break;
            }
            self.out.push(byte | 0x80);
        }
    }

    fn push_varint_usize(&mut self, value: usize) {
        self.push_varint_u64(value as u64);
    }

    fn push_zigzag_i16(&mut self, value: i16) {
        let encoded = ((value << 1) ^ (value >> 15)) as u16;
        self.push_varint_u64(u64::from(encoded));
    }

    fn push_zigzag_i32(&mut self, value: i32) {
        let encoded = ((value << 1) ^ (value >> 31)) as u32;
        self.push_varint_u64(u64::from(encoded));
    }

    fn push_zigzag_i64(&mut self, value: i64) {
        let encoded = ((value << 1) ^ (value >> 63)) as u64;
        self.push_varint_u64(encoded);
    }

    fn push_zigzag_i128(&mut self, value: i128) {
        let encoded = ((value << 1) ^ (value >> 127)) as u128;
        self.push_varint_u128(encoded);
    }
}

impl Serializer for &mut PostcardSerializer {
    type Ok = ();
    type Error = PostcardEncodeError;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    fn serialize_bool(self, v: bool) -> Result<(), Self::Error> {
        self.out.push(u8::from(v));
        Ok(())
    }

    fn serialize_i8(self, v: i8) -> Result<(), Self::Error> {
        self.out.push(v as u8);
        Ok(())
    }

    fn serialize_i16(self, v: i16) -> Result<(), Self::Error> {
        self.push_zigzag_i16(v);
        Ok(())
    }

    fn serialize_i32(self, v: i32) -> Result<(), Self::Error> {
        self.push_zigzag_i32(v);
        Ok(())
    }

    fn serialize_i64(self, v: i64) -> Result<(), Self::Error> {
        self.push_zigzag_i64(v);
        Ok(())
    }

    fn serialize_i128(self, v: i128) -> Result<(), Self::Error> {
        self.push_zigzag_i128(v);
        Ok(())
    }

    fn serialize_u8(self, v: u8) -> Result<(), Self::Error> {
        self.out.push(v);
        Ok(())
    }

    fn serialize_u16(self, v: u16) -> Result<(), Self::Error> {
        self.push_varint_u64(u64::from(v));
        Ok(())
    }

    fn serialize_u32(self, v: u32) -> Result<(), Self::Error> {
        self.push_varint_u64(u64::from(v));
        Ok(())
    }

    fn serialize_u64(self, v: u64) -> Result<(), Self::Error> {
        self.push_varint_u64(v);
        Ok(())
    }

    fn serialize_u128(self, v: u128) -> Result<(), Self::Error> {
        self.push_varint_u128(v);
        Ok(())
    }

    fn serialize_f32(self, v: f32) -> Result<(), Self::Error> {
        self.out.extend_from_slice(&v.to_le_bytes());
        Ok(())
    }

    fn serialize_f64(self, v: f64) -> Result<(), Self::Error> {
        self.out.extend_from_slice(&v.to_le_bytes());
        Ok(())
    }

    fn serialize_char(self, v: char) -> Result<(), Self::Error> {
        let mut buf = [0_u8; 4];
        self.serialize_str(v.encode_utf8(&mut buf))
    }

    fn serialize_str(self, v: &str) -> Result<(), Self::Error> {
        self.serialize_bytes(v.as_bytes())
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<(), Self::Error> {
        self.push_varint_usize(v.len());
        self.out.extend_from_slice(v);
        Ok(())
    }

    fn serialize_none(self) -> Result<(), Self::Error> {
        self.out.push(0);
        Ok(())
    }

    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<(), Self::Error> {
        self.out.push(1);
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), Self::Error> {
        Ok(())
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<(), Self::Error> {
        Ok(())
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        variant_index: u32,
        _variant: &'static str,
    ) -> Result<(), Self::Error> {
        self.push_varint_u64(u64::from(variant_index));
        Ok(())
    }

    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        variant_index: u32,
        _variant: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.push_varint_u64(u64::from(variant_index));
        value.serialize(self)
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        let len = len.ok_or(PostcardEncodeError::MissingLength)?;
        self.push_varint_usize(len);
        Ok(self)
    }

    fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, Self::Error> {
        Ok(self)
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        Ok(self)
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        self.push_varint_u64(u64::from(variant_index));
        Ok(self)
    }

    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        let len = len.ok_or(PostcardEncodeError::MissingLength)?;
        self.push_varint_usize(len);
        Ok(self)
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        Ok(self)
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        self.push_varint_u64(u64::from(variant_index));
        Ok(self)
    }
}

impl SerializeSeq for &mut PostcardSerializer {
    type Ok = ();
    type Error = PostcardEncodeError;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl SerializeTuple for &mut PostcardSerializer {
    type Ok = ();
    type Error = PostcardEncodeError;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl SerializeTupleStruct for &mut PostcardSerializer {
    type Ok = ();
    type Error = PostcardEncodeError;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl SerializeTupleVariant for &mut PostcardSerializer {
    type Ok = ();
    type Error = PostcardEncodeError;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl SerializeMap for &mut PostcardSerializer {
    type Ok = ();
    type Error = PostcardEncodeError;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), Self::Error> {
        key.serialize(&mut **self)
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Self::Error> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl SerializeStruct for &mut PostcardSerializer {
    type Ok = ();
    type Error = PostcardEncodeError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        _key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

impl SerializeStructVariant for &mut PostcardSerializer {
    type Ok = ();
    type Error = PostcardEncodeError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        _key: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CLASS_VANGUARD, CraftStep, DISCIPLINE_FORAGING, Intent, ListingId, NpcId,
        PRIMITIVE_LIGHT_STRIKE, RECIPE_POT, Target, heap,
    };

    fn test_region_id() -> RegionId {
        RegionId {
            seed: 42,
            x: 0,
            z: 0,
        }
    }

    fn test_simulation() -> Simulation {
        let bundle = elnath_worldgen::generate(test_region_id()).unwrap();
        Simulation::new(&bundle, 3).unwrap()
    }

    fn all_region_intent_samples(sim: &Simulation) -> Vec<RegionIntent> {
        let resident_id = sim
            .residents()
            .first()
            .map(|r| r.profile.id)
            .unwrap_or(NpcId::Potter);
        let listing = ListingId {
            maker: sim
                .residents()
                .first()
                .map(|r| r.profile.home)
                .unwrap_or(crate::LotId {
                    region: test_region_id(),
                    slot: 0,
                }),
            tick: 0,
        };

        vec![
            RegionIntent::Move([30, 0, 0]),
            RegionIntent::Move([999, 0, 0]),
            RegionIntent::Greet(resident_id),
            RegionIntent::Help(resident_id),
            RegionIntent::Gather,
            RegionIntent::Craft(ItemKind::Pot),
            RegionIntent::Gift(resident_id, 0),
            RegionIntent::UseItem(0),
            RegionIntent::Expedition {
                id: 1,
                action: Intent::Join,
            },
            RegionIntent::Barter {
                payment: [0, 1],
                wanted: ItemKind::Clay,
            },
            RegionIntent::Buy {
                payment: [0, 1, 2],
                listing,
            },
            RegionIntent::Dodge([1, 0]),
            RegionIntent::UseSkill {
                skill: PRIMITIVE_LIGHT_STRIKE,
                target: Some(Target::Actor(1)),
                aim: [1, 0],
            },
            RegionIntent::CraftAction {
                recipe: RECIPE_POT,
                step: CraftStep::Work,
                option: crate::craft_session::StepOption::None,
                catalyst: crate::craft_session::Catalyst::None,
            },
            RegionIntent::AdvanceClass {
                class: CLASS_VANGUARD,
                confirm: false,
            },
            RegionIntent::SetFocus {
                slot: 0,
                discipline: Some(DISCIPLINE_FORAGING),
            },
            RegionIntent::DuelAccept {
                challenger: 1,
                duel_id: 7,
            },
            RegionIntent::TogglePvp { enabled: true },
            RegionIntent::DuelOffer { opponent: 1 },
            RegionIntent::InscribeScroll {
                belt: 0,
                delivery: crate::skill_forge::Delivery::Thrust,
                footwork: crate::skill_forge::Footwork::Planted,
                trigger: crate::skill_forge::Trigger::Immediate,
                catalyst: crate::skill_forge::Catalyst::None,
                follow_up: crate::skill_forge::FollowUp::None,
            },
            RegionIntent::UseTechnique {
                belt: 0,
                target: Some(Target::Actor(1)),
                aim: [1, 0],
            },
            RegionIntent::TendPlot {
                plot: 0,
                action: crate::PlotAction::Water,
            },
            RegionIntent::InvestigateClue {
                clue: crate::arc::ClueId(1),
            },
            RegionIntent::ResolveArc {
                path: crate::arc::ResolutionPath::Dialogue,
            },
            RegionIntent::PostNotice {
                kind: crate::notice::NoticeKind::Commission,
                wanted: ItemKind::Pot,
                quantity: 1,
                min_quality: 50,
            },
        ]
    }

    #[test]
    fn strict_zero_privilege_parity_across_all_region_intents_and_seats() {
        let sim = test_simulation();
        let intents = all_region_intent_samples(&sim);
        // Ensure every single one of the 24 RegionIntent variants is covered.
        assert!(intents.len() >= 24);

        for seat in SeatKind::ALL {
            assert!(!seat.has_capability_bypass());
        }

        // Verify exact parity across Human, AiResident, and AiVisitor on every
        // variant (both accepted and rejected cases).
        for &intent in &intents {
            let human = validate_intent_for_seat(&sim, 0, SeatKind::Human, intent);
            let resident = validate_intent_for_seat(&sim, 0, SeatKind::AiResident, intent);
            let visitor = validate_intent_for_seat(&sim, 0, SeatKind::AiVisitor, intent);
            assert_eq!(human, resident, "AiResident diverged on {intent:?}");
            assert_eq!(human, visitor, "AiVisitor diverged on {intent:?}");
        }

        // Verify symmetric stamina, inventory, cooldown, distance, and LOS checks.
        let checks = [
            SymmetricActionCheck {
                stamina: 600,
                required_stamina: 180,
                inventory_used: 2,
                inventory_cap: 12,
                requires_free_slot: true,
                cooldown_remaining_ticks: 0,
                distance_mm: 1_500,
                max_reach_mm: 2_000,
                has_los: true,
                requires_los: true,
            },
            SymmetricActionCheck {
                stamina: 100,
                required_stamina: 180,
                inventory_used: 0,
                inventory_cap: 12,
                requires_free_slot: false,
                cooldown_remaining_ticks: 0,
                distance_mm: 500,
                max_reach_mm: 2_000,
                has_los: true,
                requires_los: false,
            },
            SymmetricActionCheck {
                stamina: 600,
                required_stamina: 0,
                inventory_used: 12,
                inventory_cap: 12,
                requires_free_slot: true,
                cooldown_remaining_ticks: 0,
                distance_mm: 500,
                max_reach_mm: 2_000,
                has_los: true,
                requires_los: false,
            },
            SymmetricActionCheck {
                stamina: 600,
                required_stamina: 0,
                inventory_used: 0,
                inventory_cap: 12,
                requires_free_slot: false,
                cooldown_remaining_ticks: 12,
                distance_mm: 500,
                max_reach_mm: 2_000,
                has_los: true,
                requires_los: false,
            },
            SymmetricActionCheck {
                stamina: 600,
                required_stamina: 0,
                inventory_used: 0,
                inventory_cap: 12,
                requires_free_slot: false,
                cooldown_remaining_ticks: 0,
                distance_mm: 2_001,
                max_reach_mm: 2_000,
                has_los: true,
                requires_los: false,
            },
            SymmetricActionCheck {
                stamina: 600,
                required_stamina: 0,
                inventory_used: 0,
                inventory_cap: 12,
                requires_free_slot: false,
                cooldown_remaining_ticks: 0,
                distance_mm: 1_000,
                max_reach_mm: 2_000,
                has_los: false,
                requires_los: true,
            },
        ];

        for check in checks {
            let h = check.evaluate(SeatKind::Human);
            let r = check.evaluate(SeatKind::AiResident);
            let v = check.evaluate(SeatKind::AiVisitor);
            assert_eq!(h, r);
            assert_eq!(h, v);
        }
    }

    #[test]
    fn agent_observation_worst_case_postcard_size_within_2048_bytes() {
        // Fill every bounded Vec to max cardinality and every integer to its
        // worst-case varint encoding (u64::MAX, i32::MIN, etc.).
        let worst_case = AgentObservation {
            schema_version: AGENT_OBSERVATION_SCHEMA,
            tick: u64::MAX,
            region: RegionId {
                seed: u64::MAX,
                x: i32::MIN,
                z: i32::MIN,
            },
            observer_slot: u16::MAX,
            seat_kind: SeatKind::AiVisitor,
            self_pos_mm: [i32::MIN, i32::MIN, i32::MIN],
            self_stamina: u16::MAX,
            self_max_stamina: u16::MAX,
            inventory_used: u8::MAX,
            inventory_cap: u8::MAX,
            dodging: true,
            grounded: true,
            day: u32::MAX,
            time_of_day: TimeOfDay::Night,
            weather: Weather::Storm,
            local_event: Some(LocalEvent::SupplyShortage),
            aoi_radius_mm: i32::MAX,
            entities: (0..MAX_OBSERVED_ENTITIES)
                .map(|i| ObservedEntity {
                    kind: ObservedEntityKind::Actor {
                        slot: u16::MAX - i as u16,
                        seat: SeatKind::AiVisitor,
                    },
                    pos_mm: [i32::MIN, i32::MIN, i32::MIN],
                    dist_mm: u32::MAX,
                    goal: Some(Goal::Socialize),
                    has_los: true,
                    can_interact: true,
                })
                .collect(),
            landmarks: (0..MAX_OBSERVED_LANDMARKS)
                .map(|i| ObservedLandmark {
                    kind: ObservedLandmarkKind::Stall,
                    lot_slot: Some(u8::MAX - i as u8),
                    pos_mm: [i32::MIN, i32::MIN, i32::MIN],
                    dist_mm: u32::MAX,
                    within_reach: true,
                })
                .collect(),
            legal_intents: vec![LegalIntentTag::Dodge; MAX_OBSERVED_LEGAL_INTENTS],
            memory_facts: (0..MAX_OBSERVED_MEMORIES)
                .map(|i| ObservedMemoryFact {
                    fact_id: u64::MAX - i as u64,
                    tick: u64::MAX,
                    subject_slot: u16::MAX,
                    sentiment: i16::MIN,
                    hops: u8::MAX,
                })
                .collect(),
            obligations: (0..MAX_OBSERVED_OBLIGATIONS)
                .map(|i| ObservedObligation {
                    obligation_id: u64::MAX - i as u64,
                    due_day: u32::MAX,
                    item_kind: ItemKind::WayfarerRation,
                    min_quality: u8::MAX,
                })
                .collect(),
        };

        worst_case.validate().unwrap();
        let wire = worst_case.to_postcard_vec().unwrap();
        assert!(
            wire.len() <= MAX_OBSERVATION_POSTCARD_BYTES,
            "worst-case postcard size {} exceeded {}",
            wire.len(),
            MAX_OBSERVATION_POSTCARD_BYTES
        );
        assert_eq!(wire.len(), worst_case.postcard_byte_len().unwrap());

        // Verify JSON round-trip and deny_unknown_fields.
        let json = serde_json::to_string(&worst_case).unwrap();
        let decoded: AgentObservation = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, worst_case);
        let with_extra = json.replacen('{', "{\"rogue_field\":1,", 1);
        assert!(serde_json::from_str::<AgentObservation>(&with_extra).is_err());

        // Digest stability.
        let d1 = worst_case.digest_bytes().unwrap();
        let d2 = decoded.digest_bytes().unwrap();
        assert_eq!(d1, d2);
        assert_eq!(encode_hex_32(&d1), worst_case.digest_hex().unwrap());
    }

    #[test]
    fn agent_observation_from_simulation_is_bounded_and_los_filtered() {
        let sim = test_simulation();
        let seats = [SeatKind::Human, SeatKind::AiResident, SeatKind::AiVisitor];
        let obs = AgentObservation::from_simulation(
            &sim,
            test_region_id(),
            0,
            SeatKind::AiResident,
            DEFAULT_AOI_RADIUS_MM,
            &seats,
        )
        .unwrap();
        assert_eq!(obs.schema_version, AGENT_OBSERVATION_SCHEMA);
        assert!(obs.entities.len() <= MAX_OBSERVED_ENTITIES);
        assert!(obs.landmarks.len() <= MAX_OBSERVED_LANDMARKS);
        assert!(obs.entities.iter().all(|e| e.has_los));
        assert!(obs.postcard_byte_len().unwrap() <= MAX_OBSERVATION_POSTCARD_BYTES);
    }

    #[test]
    fn agent_observation_deserialization_rejects_invalid_schema_negative_aoi_and_oversized_vecs() {
        let sim = test_simulation();
        let seats = [SeatKind::Human, SeatKind::AiResident, SeatKind::AiVisitor];
        let valid = AgentObservation::from_simulation(
            &sim,
            test_region_id(),
            0,
            SeatKind::AiResident,
            DEFAULT_AOI_RADIUS_MM,
            &seats,
        )
        .unwrap();
        let base_val = serde_json::to_value(&valid).unwrap();

        // 1. Unsupported schema_version (0 and 2) must fail decode.
        for bad_schema in [0_u8, 2, 255] {
            let mut mutated = base_val.clone();
            mutated["schema_version"] = serde_json::json!(bad_schema);
            assert!(
                serde_json::from_value::<AgentObservation>(mutated).is_err(),
                "expected schema_version {bad_schema} to fail decode"
            );
        }

        // 2. Negative AOI radii must fail decode.
        for bad_aoi in [-1_i32, -48_000, i32::MIN] {
            let mut mutated = base_val.clone();
            mutated["aoi_radius_mm"] = serde_json::json!(bad_aoi);
            assert!(
                serde_json::from_value::<AgentObservation>(mutated).is_err(),
                "expected aoi_radius_mm {bad_aoi} to fail decode"
            );
        }

        // 3. Collection lengths exceeding bounds must fail decode.
        let mut too_many_intents = base_val.clone();
        too_many_intents["legal_intents"] =
            serde_json::json!(vec!["idle"; MAX_OBSERVED_LEGAL_INTENTS + 1]);
        assert!(serde_json::from_value::<AgentObservation>(too_many_intents).is_err());

        // 4. Unknown fields remain rejected through RawAgentObservation.
        let mut with_extra = base_val;
        with_extra["unexpected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<AgentObservation>(with_extra).is_err());
    }

    #[test]
    fn observation_reach_matches_authoritative_check_at_2000_1_0_boundary() {
        // 1. Pure squared-distance boundary: [2000, 1, 0] floors to 2000 mm via isqrt,
        //    yet 2000^2 + 1^2 = 4_000_001 > 2000^2 so it MUST be outside 2000 mm reach.
        let origin = PositionMm([0, 0, 0]);
        let exact = PositionMm([2_000, 0, 0]);
        let just_outside = PositionMm([2_000, 1, 0]);
        assert_eq!(isqrt_u128(distance_sq_mm(origin, just_outside)), 2_000);
        assert!(within_reach_mm(origin, exact, 2_000));
        assert!(!within_reach_mm(origin, just_outside, 2_000));

        // Widening u128 abs_diff never overflows at i32 extrema.
        let min_pos = PositionMm([i32::MIN, i32::MIN, i32::MIN]);
        let max_pos = PositionMm([i32::MAX, i32::MAX, i32::MAX]);
        assert_eq!(
            distance_sq_mm(min_pos, max_pos),
            3 * u128::from(u32::MAX) * u128::from(u32::MAX)
        );
        assert!(!within_reach_mm(min_pos, max_pos, u32::MAX));

        // 2. End-to-end Simulation::check parity at exact [2000, 1, 0] offset.
        let bundle = elnath_worldgen::generate(test_region_id()).unwrap();
        let sim = Simulation::new(&bundle, 1).unwrap();
        let saved_bytes = sim.save().unwrap();
        let saved_str = String::from_utf8(saved_bytes).unwrap();
        let state_json = &saved_str[68..saved_str.len() - 1];
        let orig_actors = format!(
            r#""actors":[{}]"#,
            serde_json::to_string(&sim.actor_body(0).unwrap()).unwrap()
        );
        assert!(state_json.contains(&orig_actors));
        let seats = [SeatKind::AiResident];

        let restore_actor_at = |pos: [i32; 3]| -> Result<Simulation, &'static str> {
            let new_actors = format!(
                r#""actors":[{{"position":[{},{},{}],"vertical_qmm":0,"grounded":false}}]"#,
                pos[0], pos[1], pos[2]
            );
            let new_state = state_json.replacen(&orig_actors, &new_actors, 1);
            let raw = serde_json::value::RawValue::from_string(new_state).unwrap();
            let (_, bytes) = crate::seal(&raw, 0).unwrap();
            Simulation::restore(&bundle, &bytes)
        };

        let mut tested_outside = false;
        let mut tested_exact = false;

        for (res_slot, resident) in sim.residents().iter().enumerate() {
            let [rx, ry, rz] = resident.position().0;
            for (dx, dz) in [(2_000, 0), (-2_000, 0), (0, 2_000), (0, -2_000)] {
                if !tested_outside
                    && let Ok(sim_out) = restore_actor_at([rx + dx, ry + 1, rz + dz])
                    && sim_out.has_line_of_sight(
                        sim_out.actor(0).unwrap(),
                        sim_out.residents()[res_slot].position(),
                    )
                {
                    assert!(
                        sim_out
                            .check(0, RegionIntent::Greet(resident.profile.id))
                            .is_err()
                    );
                    assert!(
                        sim_out
                            .check(0, RegionIntent::Help(resident.profile.id))
                            .is_err()
                    );
                    let obs = AgentObservation::from_simulation(
                        &sim_out,
                        test_region_id(),
                        0,
                        SeatKind::AiResident,
                        DEFAULT_AOI_RADIUS_MM,
                        &seats,
                    )
                    .unwrap();
                    let res_entity = obs
                        .entities
                        .iter()
                        .find(|e| {
                            matches!(
                                e.kind,
                                ObservedEntityKind::Resident { slot, .. }
                                    if usize::from(slot) == res_slot
                            )
                        })
                        .expect("resident within AOI and LOS must appear in entities");
                    assert_eq!(res_entity.dist_mm, 2_000);
                    assert!(!res_entity.can_interact);

                    let any_reachable = sim_out
                        .residents()
                        .iter()
                        .any(|r| sim_out.check(0, RegionIntent::Greet(r.profile.id)).is_ok());
                    assert_eq!(
                        obs.legal_intents.contains(&LegalIntentTag::Greet),
                        any_reachable
                    );
                    assert_eq!(
                        obs.legal_intents.contains(&LegalIntentTag::Help),
                        any_reachable
                    );
                    tested_outside = true;
                }

                if !tested_exact
                    && let Ok(sim_in) = restore_actor_at([rx + dx, ry, rz + dz])
                    && sim_in
                        .check(0, RegionIntent::Greet(resident.profile.id))
                        .is_ok()
                {
                    let obs = AgentObservation::from_simulation(
                        &sim_in,
                        test_region_id(),
                        0,
                        SeatKind::AiResident,
                        DEFAULT_AOI_RADIUS_MM,
                        &seats,
                    )
                    .unwrap();
                    let res_entity = obs
                        .entities
                        .iter()
                        .find(|e| {
                            matches!(
                                e.kind,
                                ObservedEntityKind::Resident { slot, .. }
                                    if usize::from(slot) == res_slot
                            )
                        })
                        .expect("resident at exact 2000 mm must appear in entities");
                    assert_eq!(res_entity.dist_mm, 2_000);
                    assert!(res_entity.can_interact);
                    assert!(obs.legal_intents.contains(&LegalIntentTag::Greet));
                    assert!(obs.legal_intents.contains(&LegalIntentTag::Help));
                    tested_exact = true;
                }
            }
            if tested_outside && tested_exact {
                break;
            }
        }
        assert!(
            tested_outside,
            "expected to place actor at [2000, 1, 0] offset from a resident with clear LOS"
        );
        assert!(
            tested_exact,
            "expected to place actor at [2000, 0, 0] offset from a resident with clear LOS"
        );
    }

    #[test]
    fn postcard_wire_encoder_matches_known_v1_vectors() {
        assert_eq!(postcard_to_vec(&0_u16).unwrap(), vec![0x00]);
        assert_eq!(postcard_to_vec(&128_u16).unwrap(), vec![0x80, 0x01]);
        assert_eq!(postcard_to_vec(&(-1_i32)).unwrap(), vec![0x01]);
        assert_eq!(postcard_to_vec(&1_i32).unwrap(), vec![0x02]);
        assert_eq!(postcard_to_vec(&None::<u8>).unwrap(), vec![0x00]);
        assert_eq!(postcard_to_vec(&Some(5_u8)).unwrap(), vec![0x01, 0x05]);
        assert_eq!(postcard_to_vec(&"hi").unwrap(), vec![0x02, b'h', b'i']);
    }

    #[test]
    fn bonabeau_division_of_labor_size_le_208_bytes_and_zero_alloc_step() {
        assert!(
            std::mem::size_of::<DivisionOfLabor>() <= MAX_DIVISION_OF_LABOR_BYTES,
            "DivisionOfLabor size {} exceeded {} bytes",
            std::mem::size_of::<DivisionOfLabor>(),
            MAX_DIVISION_OF_LABOR_BYTES
        );
        assert_eq!(std::mem::size_of::<DivisionOfLabor>(), 208);

        let mut dol = DivisionOfLabor::new();
        let stimuli = [800, 650, 400, 500, 350, 300];

        // Measure heap allocations across 64 ticks of 16-resident stepping.
        let (total_assigned, allocs) = heap::allocated(|| {
            let mut sum = 0_u32;
            for tick in 1..=64_u64 {
                sum += u32::from(dol.step(&stimuli, BONABEAU_MAX_RESIDENTS, tick, 42));
            }
            sum
        });
        assert_eq!(
            allocs.calls, 0,
            "Bonabeau step must not allocate on the heap"
        );
        assert_eq!(
            allocs.bytes, 0,
            "Bonabeau step must allocate 0 bytes on the heap"
        );
        assert!(total_assigned > 0);

        // Verify adaptive specialization emerged (thresholds diverged from uniform 500).
        let diverged = dol.thresholds.iter().any(|t| {
            let min = t.values.iter().copied().min().unwrap();
            let max = t.values.iter().copied().max().unwrap();
            max.saturating_sub(min) >= 100
        });
        assert!(
            diverged,
            "expected Bonabeau thresholds to specialize across roles"
        );

        // Determinism check: identical inputs produce identical state.
        let mut dol_b = DivisionOfLabor::new();
        for tick in 1..=64_u64 {
            dol_b.step(&stimuli, BONABEAU_MAX_RESIDENTS, tick, 42);
        }
        assert_eq!(dol, dol_b);
    }
}
