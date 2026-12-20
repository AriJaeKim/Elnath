//! Offline inputs for active-region goal selection. Nothing here is saved in State.
use crate::{Goal, NpcId, Simulation, TICKS_PER_SECOND};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{MapAccess, SeqAccess, Visitor},
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub const NPC_DECISION_LOG_VERSION: u32 = 1;
pub use NPC_DECISION_LOG_VERSION as NPC_DECISION_VERSION;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NpcDecisionRecord {
    pub tick: u64,
    pub resident: NpcId,
    pub goal: Goal,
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
    choices: HashMap<(u64, NpcId), Option<Goal>>,
    report: NpcDecisionReport,
}

impl NpcReplay {
    /// Parse once outside the tick. Salvage independent rows, never choose
    /// between conflicting entries by file order.
    pub fn from_json(sim: &Simulation, bytes: &[u8]) -> Self {
        let mut replay = Self::default();
        let Ok(log) = serde_json::from_slice::<Envelope>(bytes) else {
            return replay;
        };
        if log.version != NPC_DECISION_LOG_VERSION {
            return replay;
        }
        replay.compatible = true;
        let ids: HashSet<_> = sim.residents().iter().map(|r| r.profile.id).collect();
        for RowValue(value) in log.records {
            let Some(row) = value else {
                replay.report.invalid_rows += 1;
                continue;
            };
            let Ok(Key { tick, resident }) = Key::deserialize(&row) else {
                replay.report.invalid_rows += 1;
                continue;
            };
            if tick == 0
                || !tick.is_multiple_of(u64::from(TICKS_PER_SECOND))
                || !ids.contains(&resident)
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
                .entry((tick, resident))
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
                    match replay.choices.get(&(authored.tick, authored.resident)) {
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
