//! Offline inputs for active-region goal selection and auditable v1/v2
//! decision tape provenance. Nothing here is saved in authoritative `State`.
use crate::{
    Goal, NpcId, RegionId, Simulation, TICKS_PER_SECOND,
    inhabitation::{SeatKind, decode_hex_32, encode_hex_32},
};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const NPC_DECISION_LOG_VERSION: u32 = 1;
pub use NPC_DECISION_LOG_VERSION as NPC_DECISION_VERSION;

/// Schema version 1 for [`DecisionTapeRecord`] (legacy records without provenance).
pub const DECISION_TAPE_V1: u32 = 1;
/// Schema version 2 for [`DecisionTapeRecord`] (explicit provenance metadata).
pub const DECISION_TAPE_V2: u32 = 2;

/// Deterministic ordering key for [`NpcId`] so lookup tables never rely on `HashMap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum NpcKey {
    Potter,
    Resident(RegionId, u8),
}

impl From<NpcId> for NpcKey {
    fn from(id: NpcId) -> Self {
        match id {
            NpcId::Potter => Self::Potter,
            NpcId::Resident(lot) => Self::Resident(lot.region, lot.slot),
        }
    }
}

/// Auditable verdict recorded alongside every AI inhabitant decision in v2 tapes.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PolicyVerdict {
    #[default]
    Accepted,
    FallbackAuthored,
    RejectedWhitelist,
    RejectedInjection,
    RejectedStale,
    RejectedPolicy,
}

impl PolicyVerdict {
    pub const ALL: [Self; 6] = [
        Self::Accepted,
        Self::FallbackAuthored,
        Self::RejectedWhitelist,
        Self::RejectedInjection,
        Self::RejectedStale,
        Self::RejectedPolicy,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::FallbackAuthored => "fallback_authored",
            Self::RejectedWhitelist => "rejected_whitelist",
            Self::RejectedInjection => "rejected_injection",
            Self::RejectedStale => "rejected_stale",
            Self::RejectedPolicy => "rejected_policy",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NpcDecisionRecord {
    pub tick: u64,
    pub resident: NpcId,
    pub goal: Goal,
}

const fn default_tape_schema_v1() -> u32 {
    DECISION_TAPE_V1
}

mod observation_digest_serde {
    use super::*;

    pub fn serialize<S: Serializer>(bytes: &[u8; 32], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&encode_hex_32(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<[u8; 32], D::Error> {
        struct DigestVisitor;

        impl<'de> Visitor<'de> for DigestVisitor {
            type Value = [u8; 32];

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a 64-character lowercase hex digest or 32-byte array")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<[u8; 32], E> {
                decode_hex_32(v).map_err(E::custom)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<[u8; 32], A::Error> {
                let mut out = [0_u8; 32];
                for (idx, slot) in out.iter_mut().enumerate() {
                    *slot = seq
                        .next_element()?
                        .ok_or_else(|| de::Error::invalid_length(idx, &self))?;
                }
                if seq.next_element::<u8>()?.is_some() {
                    return Err(de::Error::invalid_length(33, &self));
                }
                Ok(out)
            }
        }

        deserializer.deserialize_any(DigestVisitor)
    }
}

mod optional_observation_digest_serde {
    use super::*;

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<[u8; 32]>, D::Error> {
        struct OptDigestVisitor;

        impl<'de> Visitor<'de> for OptDigestVisitor {
            type Value = Option<[u8; 32]>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a 64-character lowercase hex digest, 32-byte array, or null")
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_some<D2: Deserializer<'de>>(
                self,
                deserializer: D2,
            ) -> Result<Self::Value, D2::Error> {
                observation_digest_serde::deserialize(deserializer).map(Some)
            }
        }

        deserializer.deserialize_option(OptDigestVisitor)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDecisionTapeRecord {
    #[serde(default = "default_tape_schema_v1")]
    schema_version: u32,
    tick: u64,
    resident: NpcId,
    goal: Goal,
    #[serde(default)]
    seat_kind: Option<SeatKind>,
    #[serde(
        default,
        deserialize_with = "optional_observation_digest_serde::deserialize"
    )]
    observation_digest: Option<[u8; 32]>,
    #[serde(default)]
    policy_verdict: Option<PolicyVerdict>,
}

/// Auditable decision tape record supporting both legacy v1 and provenance-tagged
/// v2 entries (Polymath 86).
///
/// Legacy v1 payloads (`schema_version == 1` or omitted) default provenance
/// fields to preserve compatibility with existing save/replay fixtures.
/// Schema v2 payloads require explicit `seat_kind`, `observation_digest`, and
/// `policy_verdict` during deserialization, and unsupported schema versions
/// are rejected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawDecisionTapeRecord")]
pub struct DecisionTapeRecord {
    pub schema_version: u32,
    pub tick: u64,
    pub resident: NpcId,
    pub goal: Goal,
    pub seat_kind: SeatKind,
    #[serde(serialize_with = "observation_digest_serde::serialize")]
    pub observation_digest: [u8; 32],
    pub policy_verdict: PolicyVerdict,
}

impl TryFrom<RawDecisionTapeRecord> for DecisionTapeRecord {
    type Error = &'static str;

    fn try_from(raw: RawDecisionTapeRecord) -> Result<Self, Self::Error> {
        let record = match raw.schema_version {
            DECISION_TAPE_V1 => Self {
                schema_version: DECISION_TAPE_V1,
                tick: raw.tick,
                resident: raw.resident,
                goal: raw.goal,
                seat_kind: raw.seat_kind.unwrap_or(SeatKind::AiResident),
                observation_digest: raw.observation_digest.unwrap_or([0_u8; 32]),
                policy_verdict: raw.policy_verdict.unwrap_or(PolicyVerdict::Accepted),
            },
            DECISION_TAPE_V2 => {
                let seat_kind = raw
                    .seat_kind
                    .ok_or("DecisionTapeRecord v2 requires explicit seat_kind")?;
                let observation_digest = raw
                    .observation_digest
                    .ok_or("DecisionTapeRecord v2 requires explicit observation_digest")?;
                let policy_verdict = raw
                    .policy_verdict
                    .ok_or("DecisionTapeRecord v2 requires explicit policy_verdict")?;
                Self {
                    schema_version: DECISION_TAPE_V2,
                    tick: raw.tick,
                    resident: raw.resident,
                    goal: raw.goal,
                    seat_kind,
                    observation_digest,
                    policy_verdict,
                }
            }
            _ => return Err("Unsupported DecisionTapeRecord schema_version"),
        };
        record.validate()?;
        Ok(record)
    }
}

impl DecisionTapeRecord {
    /// Upgrades a legacy v1 [`NpcDecisionRecord`] with default v1 provenance.
    pub const fn from_v1(record: NpcDecisionRecord) -> Self {
        Self {
            schema_version: DECISION_TAPE_V1,
            tick: record.tick,
            resident: record.resident,
            goal: record.goal,
            seat_kind: SeatKind::AiResident,
            observation_digest: [0_u8; 32],
            policy_verdict: PolicyVerdict::Accepted,
        }
    }

    /// Constructs an explicit v2 provenance-bearing decision tape record.
    pub const fn new_v2(
        tick: u64,
        resident: NpcId,
        goal: Goal,
        seat_kind: SeatKind,
        observation_digest: [u8; 32],
        policy_verdict: PolicyVerdict,
    ) -> Self {
        Self {
            schema_version: DECISION_TAPE_V2,
            tick,
            resident,
            goal,
            seat_kind,
            observation_digest,
            policy_verdict,
        }
    }

    /// Projects back to the v1 replay key/goal record.
    pub const fn as_v1(&self) -> NpcDecisionRecord {
        NpcDecisionRecord {
            tick: self.tick,
            resident: self.resident,
            goal: self.goal,
        }
    }

    /// Returns the observation digest as a 64-character lowercase hex string.
    pub fn observation_digest_hex(&self) -> String {
        encode_hex_32(&self.observation_digest)
    }

    /// Validates schema version and provenance consistency.
    pub fn validate(&self) -> Result<(), &'static str> {
        match self.schema_version {
            DECISION_TAPE_V1 => Ok(()),
            DECISION_TAPE_V2 => {
                if self.tick == 0 {
                    return Err("DecisionTapeRecord v2 requires non-zero tick");
                }
                Ok(())
            }
            _ => Err("Unsupported DecisionTapeRecord schema_version"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NpcDecisionLog {
    pub version: u32,
    pub records: Vec<NpcDecisionRecord>,
}

impl Default for NpcDecisionLog {
    fn default() -> Self {
        Self {
            version: NPC_DECISION_LOG_VERSION,
            records: Vec::new(),
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct NpcDecisionReport {
    pub applied: u64,
    /// Expected decisions with no usable key, including absent rows.
    pub missing: u64,
    /// Duplicate keys, malformed goals, or goals forbidden by the current routine.
    pub rejected: u64,
    /// Expected decisions with an unsupported or unreadable envelope.
    pub incompatible: u64,
    /// Rows with duplicate JSON keys or no valid tick and resident. Counted
    /// at load time, separately from expected choices.
    pub invalid_rows: u64,
}

impl NpcDecisionReport {
    pub fn fallbacks(&self) -> u64 {
        self.missing + self.rejected + self.incompatible
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: u32,
    records: Vec<RowValue>,
}

// Serde rejects repeated envelope fields directly. Within a row, consume
// every token and propagate duplicates up to that row only. A plain Value
// would discard the earlier field before we could check the key or goal.
struct RowValue(Option<Value>);

impl<'de> Deserialize<'de> for RowValue {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(RowVisitor)
    }
}

struct RowVisitor;

impl<'de> Visitor<'de> for RowVisitor {
    type Value = RowValue;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON value with unique object keys")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<RowValue, A::Error> {
        let mut object = serde_json::Map::new();
        let mut valid = true;
        while let Some((key, RowValue(child))) = map.next_entry::<String, RowValue>()? {
            if let Some(value) = child {
                valid &= object.insert(key, value).is_none();
            } else {
                valid = false;
            }
        }
        Ok(RowValue(valid.then_some(Value::Object(object))))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<RowValue, A::Error> {
        let mut array = Vec::new();
        let mut valid = true;
        while let Some(RowValue(child)) = seq.next_element()? {
            if let Some(value) = child {
                array.push(value);
            } else {
                valid = false;
            }
        }
        Ok(RowValue(valid.then_some(Value::Array(array))))
    }

    fn visit_str<E>(self, v: &str) -> Result<RowValue, E> {
        Ok(RowValue(Some(v.into())))
    }
    fn visit_u64<E>(self, v: u64) -> Result<RowValue, E> {
        Ok(RowValue(Some(v.into())))
    }
    fn visit_i64<E>(self, v: i64) -> Result<RowValue, E> {
        Ok(RowValue(Some(v.into())))
    }
    fn visit_f64<E>(self, v: f64) -> Result<RowValue, E> {
        Ok(RowValue(Some(v.into())))
    }
    fn visit_bool<E>(self, v: bool) -> Result<RowValue, E> {
        Ok(RowValue(Some(v.into())))
    }
    fn visit_unit<E>(self) -> Result<RowValue, E> {
        Ok(RowValue(Some(Value::Null)))
    }
}

#[derive(Deserialize)]
struct Key {
    tick: u64,
    resident: NpcId,
}

#[derive(Default)]
pub struct NpcReplay {
    compatible: bool,
    // Lookup only. Simulation order drives both application and counters.
    choices: BTreeMap<(u64, NpcKey), Option<Goal>>,
    report: NpcDecisionReport,
}

impl NpcReplay {
    /// Parse once outside the tick. Salvage independent rows, never choose
    /// between conflicting entries by file order.
    pub fn from_json(sim: &Simulation, bytes: &[u8]) -> Self {
        let mut replay = Self::default();
        let Ok(log) = crate::decode_save::<Envelope>(bytes, "Invalid decision log") else {
            return replay;
        };
        if log.version != NPC_DECISION_LOG_VERSION {
            return replay;
        }
        replay.compatible = true;
        let ids: BTreeSet<NpcKey> = sim
            .residents()
            .iter()
            .map(|r| NpcKey::from(r.profile.id))
            .collect();
        for RowValue(value) in log.records {
            let Some(row) = value else {
                replay.report.invalid_rows += 1;
                continue;
            };
            let Ok(Key { tick, resident }) = Key::deserialize(&row) else {
                replay.report.invalid_rows += 1;
                continue;
            };
            let key = NpcKey::from(resident);
            if tick == 0
                || !tick.is_multiple_of(u64::from(TICKS_PER_SECOND))
                || !ids.contains(&key)
                // LotId and RegionId permit extra fields in old saves. Require
                // the exact v1 identity shape for an external decision.
                || serde_json::to_value(resident).as_ref().ok() != row.get("resident")
            {
                replay.report.invalid_rows += 1;
                continue;
            }
            let goal = NpcDecisionRecord::deserialize(&row).ok().map(|r| r.goal);
            replay
                .choices
                .entry((tick, key))
                .and_modify(|g| *g = None)
                .or_insert(goal);
        }
        replay
    }

    /// Only decisions requested by active-region steps contribute to
    /// applied and fallback counts. Valid rows past the end of the run or
    /// skipped during dormant catch-up are never counted.
    pub fn report(&self) -> &NpcDecisionReport {
        &self.report
    }
}

pub enum NpcDecisionSource<'a> {
    Authored,
    Record(&'a mut NpcDecisionLog),
    Recorded(&'a mut NpcReplay),
}

impl NpcDecisionSource<'_> {
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        if let Self::Record(log) = self
            && log.version != NPC_DECISION_LOG_VERSION
        {
            return Err("Unsupported NPC recording version");
        }
        Ok(())
    }

    /// Retain the authored choice unless the simulation permits a replacement.
    pub(crate) fn choose(
        &mut self,
        authored: NpcDecisionRecord,
        allowed: impl FnOnce(Goal) -> bool,
    ) -> Goal {
        match self {
            Self::Authored => {}
            Self::Record(log) => log.records.push(authored),
            Self::Recorded(replay) => {
                let report = &mut replay.report;
                if !replay.compatible {
                    report.incompatible += 1;
                } else {
                    match replay
                        .choices
                        .get(&(authored.tick, NpcKey::from(authored.resident)))
                    {
                        None => report.missing += 1,
                        Some(Some(goal)) if allowed(*goal) => {
                            report.applied += 1;
                            return *goal;
                        }
                        Some(_) => report.rejected += 1,
                    }
                }
            }
        }
        authored.goal
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LotId;

    #[test]
    fn decision_tape_record_v1_backward_compat_and_v2_provenance_roundtrip() {
        let resident = NpcId::Resident(LotId {
            region: RegionId {
                seed: 42,
                x: 0,
                z: 0,
            },
            slot: 1,
        });

        // 1. Legacy v1 JSON (lacking schema_version, seat_kind, observation_digest,
        //    and policy_verdict) deserializes cleanly via #[serde(default)].
        let v1_source = NpcDecisionRecord {
            tick: 60,
            resident,
            goal: Goal::Work,
        };
        let v1_json = serde_json::to_string(&v1_source).unwrap();
        let decoded_v1: DecisionTapeRecord = serde_json::from_str(&v1_json).unwrap();
        assert_eq!(decoded_v1.schema_version, DECISION_TAPE_V1);
        assert_eq!(decoded_v1.tick, 60);
        assert_eq!(decoded_v1.resident, resident);
        assert_eq!(decoded_v1.goal, Goal::Work);
        assert_eq!(decoded_v1.seat_kind, SeatKind::AiResident);
        assert_eq!(decoded_v1.observation_digest, [0_u8; 32]);
        assert_eq!(decoded_v1.policy_verdict, PolicyVerdict::Accepted);
        assert_eq!(decoded_v1.as_v1(), v1_source);
        assert_eq!(decoded_v1, DecisionTapeRecord::from_v1(v1_source));
        decoded_v1.validate().unwrap();

        // 2. Full v2 provenance record round-trips with hex observation_digest.
        let digest = [0xAB_u8; 32];
        let v2 = DecisionTapeRecord::new_v2(
            120,
            resident,
            Goal::Socialize,
            SeatKind::AiVisitor,
            digest,
            PolicyVerdict::RejectedInjection,
        );
        v2.validate().unwrap();
        assert_eq!(v2.observation_digest_hex(), "ab".repeat(32));

        let v2_json = serde_json::to_string(&v2).unwrap();
        assert!(v2_json.contains("\"schema_version\":2"));
        assert!(v2_json.contains("\"seat_kind\":\"ai_visitor\""));
        assert!(v2_json.contains("\"policy_verdict\":\"rejected_injection\""));
        assert!(v2_json.contains(&"ab".repeat(32)));

        let decoded_v2: DecisionTapeRecord = serde_json::from_str(&v2_json).unwrap();
        assert_eq!(decoded_v2, v2);
        assert_eq!(decoded_v2.as_v1().goal, Goal::Socialize);

        // 3. Array form of [u8; 32] also deserializes cleanly.
        let array_json = format!(
            r#"{{"schema_version":2,"tick":180,"resident":"Potter","goal":"Rest","seat_kind":"human","observation_digest":[{}],"policy_verdict":"fallback_authored"}}"#,
            vec!["1"; 32].join(",")
        );
        let decoded_array: DecisionTapeRecord = serde_json::from_str(&array_json).unwrap();
        assert_eq!(decoded_array.observation_digest, [1_u8; 32]);
        assert_eq!(decoded_array.seat_kind, SeatKind::Human);
        assert_eq!(
            decoded_array.policy_verdict,
            PolicyVerdict::FallbackAuthored
        );

        // 4. Unknown fields and bad hex digests are rejected.
        let unknown = v2_json.replacen('{', "{\"extra\":true,", 1);
        assert!(serde_json::from_str::<DecisionTapeRecord>(&unknown).is_err());

        let bad_hex = v2_json.replace(&"ab".repeat(32), "not_a_valid_hex_digest");
        assert!(serde_json::from_str::<DecisionTapeRecord>(&bad_hex).is_err());

        let mut bad_ver = v2;
        bad_ver.schema_version = 99;
        assert!(bad_ver.validate().is_err());
    }

    #[test]
    fn decision_tape_record_v2_rejects_missing_provenance_and_bad_schema_versions() {
        let digest = "ab".repeat(32);

        // 1. Legacy v1 with omitted schema_version or explicit schema_version=1
        //    and omitted provenance still decodes cleanly.
        let v1_omitted = r#"{"tick":60,"resident":"Potter","goal":"Work"}"#;
        let decoded_omitted: DecisionTapeRecord = serde_json::from_str(v1_omitted).unwrap();
        assert_eq!(decoded_omitted.schema_version, DECISION_TAPE_V1);
        assert_eq!(decoded_omitted.seat_kind, SeatKind::AiResident);
        assert_eq!(decoded_omitted.observation_digest, [0_u8; 32]);
        assert_eq!(decoded_omitted.policy_verdict, PolicyVerdict::Accepted);

        let v1_explicit = r#"{"schema_version":1,"tick":60,"resident":"Potter","goal":"Work"}"#;
        let decoded_explicit: DecisionTapeRecord = serde_json::from_str(v1_explicit).unwrap();
        assert_eq!(decoded_explicit, decoded_omitted);

        // Round-trip of DecisionTapeRecord::from_v1 also decodes cleanly.
        let v1_roundtrip_json = serde_json::to_string(&decoded_explicit).unwrap();
        let v1_roundtrip: DecisionTapeRecord = serde_json::from_str(&v1_roundtrip_json).unwrap();
        assert_eq!(v1_roundtrip, decoded_explicit);

        // 2. Schema v2 missing any or all provenance fields must fail decode.
        let v2_missing_all = r#"{"schema_version":2,"tick":60,"resident":"Potter","goal":"Work"}"#;
        assert!(serde_json::from_str::<DecisionTapeRecord>(v2_missing_all).is_err());

        let v2_missing_seat = format!(
            r#"{{"schema_version":2,"tick":60,"resident":"Potter","goal":"Work","observation_digest":"{digest}","policy_verdict":"accepted"}}"#
        );
        assert!(serde_json::from_str::<DecisionTapeRecord>(&v2_missing_seat).is_err());

        let v2_missing_digest = r#"{"schema_version":2,"tick":60,"resident":"Potter","goal":"Work","seat_kind":"ai_resident","policy_verdict":"accepted"}"#;
        assert!(serde_json::from_str::<DecisionTapeRecord>(v2_missing_digest).is_err());

        let v2_missing_verdict = format!(
            r#"{{"schema_version":2,"tick":60,"resident":"Potter","goal":"Work","seat_kind":"ai_resident","observation_digest":"{digest}"}}"#
        );
        assert!(serde_json::from_str::<DecisionTapeRecord>(&v2_missing_verdict).is_err());

        // 3. Explicit null provenance values on v2 must fail decode.
        let v2_null_digest = r#"{"schema_version":2,"tick":60,"resident":"Potter","goal":"Work","seat_kind":"ai_resident","observation_digest":null,"policy_verdict":"accepted"}"#;
        assert!(serde_json::from_str::<DecisionTapeRecord>(v2_null_digest).is_err());

        // 4. Schema v2 with tick=0 must fail decode via validate().
        let v2_zero_tick = format!(
            r#"{{"schema_version":2,"tick":0,"resident":"Potter","goal":"Work","seat_kind":"ai_resident","observation_digest":"{digest}","policy_verdict":"accepted"}}"#
        );
        assert!(serde_json::from_str::<DecisionTapeRecord>(&v2_zero_tick).is_err());

        // 5. Unsupported schema versions (0, 3, 99) must fail decode.
        for bad_schema in [0_u32, 3, 99] {
            let payload = format!(
                r#"{{"schema_version":{bad_schema},"tick":60,"resident":"Potter","goal":"Work","seat_kind":"ai_resident","observation_digest":"{digest}","policy_verdict":"accepted"}}"#
            );
            assert!(
                serde_json::from_str::<DecisionTapeRecord>(&payload).is_err(),
                "expected schema_version {bad_schema} to be rejected"
            );
        }
    }
}
