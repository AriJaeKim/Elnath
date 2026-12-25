//! Deterministic *Kawaraban* broadsheet wire types and *Meibutsu* regional
//! origin stamps.
//!
//! All types are pure-integer and free of unconstrained strings so broadsheets
//! cannot hallucinate or inject arbitrary text: every headline is represented
//! strictly as a typed [`BroadsheetTemplate`] (mapping to a static Fluent key)
//! plus bounded integer/ID arguments.

use crate::{ItemKind, RegionId};
use serde::de::{self, SeqAccess, Visitor};
use serde::ser::{SerializeSeq, SerializeStruct};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// Schema version for standalone [`BroadsheetIssue`] snapshots.
pub const BROADSHEET_SCHEMA: u32 = 1;
/// Maximum headline entries carried in one [`BroadsheetIssue`].
pub const MAX_HEADLINES_PER_ISSUE: usize = 3;
/// Maximum compact JSON size for a single [`HeadlineEntry`] or full [`BroadsheetIssue`].
pub const MAX_HEADLINE_JSON_BYTES: usize = 512;
/// Maximum postcard wire size for a single [`HeadlineEntry`] or full [`BroadsheetIssue`].
pub const MAX_HEADLINE_POSTCARD_BYTES: usize = 96;
/// Maximum salience score assigned to any headline (`0..=1_000`).
pub const MAX_HEADLINE_SALIENCE: u16 = 1_000;
/// Maximum archived issues retained in a dormant-safe [`BroadsheetArchive`] ring.
pub const MAX_ARCHIVED_ISSUES: usize = 20;

/// Publication cadence for a *Kawaraban* broadsheet issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum EditionKind {
    /// Standard once-per-day town gazette.
    Daily,
    /// Urgent *gogai* extra bulletin triggered by high-salience events.
    Gogai,
}

impl EditionKind {
    /// Static Fluent localization key for this edition badge.
    pub const fn fluent_key(self) -> &'static str {
        match self {
            Self::Daily => "kawaraban-edition-daily",
            Self::Gogai => "kawaraban-edition-gogai",
        }
    }
}

/// Closed set of typed Fluent headline templates.
///
/// Every variant resolves to a static localization key; no free-text strings
/// cross the simulation or wire boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum BroadsheetTemplate {
    CraftMasterwork,
    ShortageStarted,
    ShortageCleared,
    DuskGathering,
    BridgeRepaired,
    MarketRecord,
    MeibutsuArrived,
    ArcResolved,
    StormShelter,
    CommissionDone,
    FestivalEve,
    GogaiBulletin,
}

impl BroadsheetTemplate {
    /// All template variants in canonical order.
    pub const ALL: [Self; 12] = [
        Self::CraftMasterwork,
        Self::ShortageStarted,
        Self::ShortageCleared,
        Self::DuskGathering,
        Self::BridgeRepaired,
        Self::MarketRecord,
        Self::MeibutsuArrived,
        Self::ArcResolved,
        Self::StormShelter,
        Self::CommissionDone,
        Self::FestivalEve,
        Self::GogaiBulletin,
    ];

    /// Static Fluent localization key for this headline template.
    pub const fn fluent_key(self) -> &'static str {
        match self {
            Self::CraftMasterwork => "kawaraban-craft-masterwork",
            Self::ShortageStarted => "kawaraban-shortage-started",
            Self::ShortageCleared => "kawaraban-shortage-cleared",
            Self::DuskGathering => "kawaraban-dusk-gathering",
            Self::BridgeRepaired => "kawaraban-bridge-repaired",
            Self::MarketRecord => "kawaraban-market-record",
            Self::MeibutsuArrived => "kawaraban-meibutsu-arrived",
            Self::ArcResolved => "kawaraban-arc-resolved",
            Self::StormShelter => "kawaraban-storm-shelter",
            Self::CommissionDone => "kawaraban-commission-done",
            Self::FestivalEve => "kawaraban-festival-eve",
            Self::GogaiBulletin => "kawaraban-gogai-bulletin",
        }
    }
}

/// Typed validation errors for broadsheet issues and archives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChronicleError {
    ZeroIssueNumber,
    EmptyHeadlines,
    TooManyHeadlines {
        count: usize,
    },
    SalienceOutOfRange {
        salience: u16,
    },
    DuplicateTemplateSubject {
        template: BroadsheetTemplate,
        subject: u32,
    },
    JsonTooLarge {
        bytes: usize,
        max_bytes: usize,
    },
    MalformedJson,
    ArchiveCapacityExceeded {
        count: usize,
    },
    NonMonotonicArchiveOrder {
        previous: u32,
        current: u32,
    },
}

impl ChronicleError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZeroIssueNumber => "Broadsheet issue number must be nonzero",
            Self::EmptyHeadlines => "Broadsheet issue must contain at least one headline",
            Self::TooManyHeadlines { .. } => "Broadsheet issue exceeds maximum headline count",
            Self::SalienceOutOfRange { .. } => "Headline salience exceeds MAX_HEADLINE_SALIENCE",
            Self::DuplicateTemplateSubject { .. } => {
                "Broadsheet issue contains duplicate (template, subject) entries"
            }
            Self::JsonTooLarge { .. } => "Broadsheet JSON exceeds maximum byte budget",
            Self::MalformedJson => "Malformed broadsheet JSON",
            Self::ArchiveCapacityExceeded { .. } => "Broadsheet archive exceeds maximum capacity",
            Self::NonMonotonicArchiveOrder { .. } => {
                "Broadsheet archive issues must have strictly increasing issue numbers"
            }
        }
    }
}

impl fmt::Display for ChronicleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for ChronicleError {}

/// One zero-free-text headline entry composed of a typed Fluent template key
/// and fixed integer/ID arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawHeadlineEntry")]
pub struct HeadlineEntry {
    pub template: BroadsheetTemplate,
    pub subject: u32,
    pub secondary: u32,
    pub value: u32,
    pub salience: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHeadlineEntry {
    template: BroadsheetTemplate,
    subject: u32,
    secondary: u32,
    value: u32,
    salience: u16,
}

impl TryFrom<RawHeadlineEntry> for HeadlineEntry {
    type Error = ChronicleError;

    fn try_from(raw: RawHeadlineEntry) -> Result<Self, Self::Error> {
        let entry = Self {
            template: raw.template,
            subject: raw.subject,
            secondary: raw.secondary,
            value: raw.value,
            salience: raw.salience,
        };
        entry.validate()?;
        Ok(entry)
    }
}

impl HeadlineEntry {
    /// Neutral placeholder used only for unused stack slots inside [`HeadlineList`].
    const ZERO: Self = Self {
        template: BroadsheetTemplate::CraftMasterwork,
        subject: 0,
        secondary: 0,
        value: 0,
        salience: 0,
    };

    /// Static Fluent template key for rendering this entry.
    pub const fn fluent_key(&self) -> &'static str {
        self.template.fluent_key()
    }

    /// Validate salience range.
    pub const fn validate(&self) -> Result<(), ChronicleError> {
        if self.salience > MAX_HEADLINE_SALIENCE {
            return Err(ChronicleError::SalienceOutOfRange {
                salience: self.salience,
            });
        }
        Ok(())
    }
}

/// Stack-backed bounded list of up to [`MAX_HEADLINES_PER_ISSUE`] headlines.
///
/// Serializes as a compact sequence (`len` active items, zero unused padding)
/// in both JSON and binary codecs while keeping [`BroadsheetIssue`] `Copy` and
/// allocation-free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeadlineList {
    items: [HeadlineEntry; MAX_HEADLINES_PER_ISSUE],
    len: u8,
}

impl Default for HeadlineList {
    fn default() -> Self {
        Self::new()
    }
}

impl HeadlineList {
    pub const fn new() -> Self {
        Self {
            items: [HeadlineEntry::ZERO; MAX_HEADLINES_PER_ISSUE],
            len: 0,
        }
    }

    pub fn from_slice(entries: &[HeadlineEntry]) -> Result<Self, ChronicleError> {
        if entries.len() > MAX_HEADLINES_PER_ISSUE {
            return Err(ChronicleError::TooManyHeadlines {
                count: entries.len(),
            });
        }
        let mut list = Self::new();
        for &entry in entries {
            list.push(entry)?;
        }
        Ok(list)
    }

    pub fn push(&mut self, entry: HeadlineEntry) -> Result<(), ChronicleError> {
        let idx = usize::from(self.len);
        if idx >= MAX_HEADLINES_PER_ISSUE {
            return Err(ChronicleError::TooManyHeadlines { count: idx + 1 });
        }
        self.items[idx] = entry;
        self.len += 1;
        Ok(())
    }

    pub fn as_slice(&self) -> &[HeadlineEntry] {
        &self.items[..usize::from(self.len).min(MAX_HEADLINES_PER_ISSUE)]
    }

    pub const fn len(&self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Serialize for HeadlineList {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let slice = self.as_slice();
        let mut seq = serializer.serialize_seq(Some(slice.len()))?;
        for item in slice {
            seq.serialize_element(item)?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for HeadlineList {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct HeadlineListVisitor;

        impl<'de> Visitor<'de> for HeadlineListVisitor {
            type Value = HeadlineList;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(
                    f,
                    "a sequence of at most {MAX_HEADLINES_PER_ISSUE} headlines"
                )
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut list = HeadlineList::new();
                while let Some(entry) = seq.next_element::<HeadlineEntry>()? {
                    if list.len() >= MAX_HEADLINES_PER_ISSUE {
                        return Err(de::Error::custom(
                            "headline count exceeds MAX_HEADLINES_PER_ISSUE",
                        ));
                    }
                    list.items[list.len()] = entry;
                    list.len += 1;
                }
                Ok(list)
            }
        }

        deserializer.deserialize_seq(HeadlineListVisitor)
    }
}

/// One deterministic *Kawaraban* broadsheet issue for a region and day.
///
/// Guaranteed `Copy`, zero free-text strings, bounded to
/// `<= MAX_HEADLINE_JSON_BYTES` (512 B) in compact JSON and
/// `<= MAX_HEADLINE_POSTCARD_BYTES` (96 B) in postcard wire encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawBroadsheetIssue")]
pub struct BroadsheetIssue {
    pub issue: u32,
    pub day: u64,
    pub region: [i32; 2],
    pub edition: EditionKind,
    pub headlines: HeadlineList,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBroadsheetIssue {
    issue: u32,
    day: u64,
    region: [i32; 2],
    edition: EditionKind,
    headlines: HeadlineList,
}

impl TryFrom<RawBroadsheetIssue> for BroadsheetIssue {
    type Error = ChronicleError;

    fn try_from(raw: RawBroadsheetIssue) -> Result<Self, Self::Error> {
        let issue = Self {
            issue: raw.issue,
            day: raw.day,
            region: raw.region,
            edition: raw.edition,
            headlines: raw.headlines,
        };
        issue.validate()?;
        Ok(issue)
    }
}

impl BroadsheetIssue {
    /// Validate invariants (nonzero issue number, 1..=3 valid headlines, no duplicate
    /// `(template, subject)` pairs).
    pub fn validate(&self) -> Result<(), ChronicleError> {
        if self.issue == 0 {
            return Err(ChronicleError::ZeroIssueNumber);
        }
        let slice = self.headlines.as_slice();
        if slice.is_empty() {
            return Err(ChronicleError::EmptyHeadlines);
        }
        if slice.len() > MAX_HEADLINES_PER_ISSUE {
            return Err(ChronicleError::TooManyHeadlines { count: slice.len() });
        }
        for (idx, entry) in slice.iter().enumerate() {
            entry.validate()?;
            for prior in &slice[..idx] {
                if prior.template == entry.template && prior.subject == entry.subject {
                    return Err(ChronicleError::DuplicateTemplateSubject {
                        template: entry.template,
                        subject: entry.subject,
                    });
                }
            }
        }
        Ok(())
    }

    /// Bounded JSON decode with strict schema and invariant validation.
    pub fn from_json(json: &str) -> Result<Self, ChronicleError> {
        if json.len() > MAX_HEADLINE_JSON_BYTES {
            return Err(ChronicleError::JsonTooLarge {
                bytes: json.len(),
                max_bytes: MAX_HEADLINE_JSON_BYTES,
            });
        }
        let raw: RawBroadsheetIssue =
            serde_json::from_str(json).map_err(|_| ChronicleError::MalformedJson)?;
        Self::try_from(raw)
    }

    /// Encode to compact JSON and assert the wire budget.
    pub fn to_json(&self) -> Result<String, ChronicleError> {
        self.validate()?;
        let encoded = serde_json::to_string(self).map_err(|_| ChronicleError::MalformedJson)?;
        if encoded.len() > MAX_HEADLINE_JSON_BYTES {
            return Err(ChronicleError::JsonTooLarge {
                bytes: encoded.len(),
                max_bytes: MAX_HEADLINE_JSON_BYTES,
            });
        }
        Ok(encoded)
    }
}

/// Bounded dormant-safe ring archive holding up to [`MAX_ARCHIVED_ISSUES`] (20)
/// broadsheet issues.
///
/// Human-readable JSON omits empty archives (`{}` standalone, `0 B` when
/// guarded by `skip_serializing_if = "BroadsheetArchive::is_empty"` in a
/// parent save); positional binary codecs always encode the `issues` field.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RawBroadsheetArchive")]
pub struct BroadsheetArchive {
    issues: Vec<BroadsheetIssue>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBroadsheetArchive {
    #[serde(default)]
    issues: Vec<BroadsheetIssue>,
}

impl TryFrom<RawBroadsheetArchive> for BroadsheetArchive {
    type Error = ChronicleError;

    fn try_from(raw: RawBroadsheetArchive) -> Result<Self, Self::Error> {
        let archive = Self { issues: raw.issues };
        archive.validate()?;
        Ok(archive)
    }
}

impl Serialize for BroadsheetArchive {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let include_issues = !serializer.is_human_readable() || !self.issues.is_empty();
        let mut st =
            serializer.serialize_struct("BroadsheetArchive", usize::from(include_issues))?;
        if include_issues {
            st.serialize_field("issues", &self.issues)?;
        }
        st.end()
    }
}

impl BroadsheetArchive {
    pub const fn new() -> Self {
        Self { issues: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.issues.is_empty()
    }

    pub fn len(&self) -> usize {
        self.issues.len()
    }

    pub fn issues(&self) -> &[BroadsheetIssue] {
        &self.issues
    }

    pub fn latest(&self) -> Option<&BroadsheetIssue> {
        self.issues.last()
    }

    /// Push a validated issue, evicting the oldest entry once at [`MAX_ARCHIVED_ISSUES`].
    pub fn push(&mut self, issue: BroadsheetIssue) -> Result<(), ChronicleError> {
        issue.validate()?;
        if let Some(last) = self.issues.last()
            && issue.issue <= last.issue
        {
            return Err(ChronicleError::NonMonotonicArchiveOrder {
                previous: last.issue,
                current: issue.issue,
            });
        }
        if self.issues.len() >= MAX_ARCHIVED_ISSUES {
            self.issues.remove(0);
        }
        self.issues.push(issue);
        Ok(())
    }

    pub fn validate(&self) -> Result<(), ChronicleError> {
        if self.issues.len() > MAX_ARCHIVED_ISSUES {
            return Err(ChronicleError::ArchiveCapacityExceeded {
                count: self.issues.len(),
            });
        }
        let mut prev_issue: Option<u32> = None;
        for issue in &self.issues {
            issue.validate()?;
            if let Some(prev) = prev_issue
                && issue.issue <= prev
            {
                return Err(ChronicleError::NonMonotonicArchiveOrder {
                    previous: prev,
                    current: issue.issue,
                });
            }
            prev_issue = Some(issue.issue);
        }
        Ok(())
    }
}

/// Canonical regional biome origin stamped onto *meibutsu* regional specialties.
///
/// Mirrors the four deterministic worldgen biome archetypes (`MeadowValley`,
/// `HighlandPine`, `RiversideStone`, `CoastalMist`) without coupling
/// `elnath_core` to `elnath_worldgen`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum OriginBiome {
    MeadowValley,
    HighlandPine,
    RiversideStone,
    CoastalMist,
}

impl OriginBiome {
    /// All canonical regional biomes in stable order.
    pub const ALL: [Self; 4] = [
        Self::MeadowValley,
        Self::HighlandPine,
        Self::RiversideStone,
        Self::CoastalMist,
    ];

    /// Stable lowercase identifier for diagnostics and reports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MeadowValley => "meadow_valley",
            Self::HighlandPine => "highland_pine",
            Self::RiversideStone => "riverside_stone",
            Self::CoastalMist => "coastal_mist",
        }
    }

    /// Static Fluent localization key for this biome's *meibutsu* label.
    pub const fn fluent_key(self) -> &'static str {
        match self {
            Self::MeadowValley => "meibutsu-biome-meadow-valley",
            Self::HighlandPine => "meibutsu-biome-highland-pine",
            Self::RiversideStone => "meibutsu-biome-riverside-stone",
            Self::CoastalMist => "meibutsu-biome-coastal-mist",
        }
    }

    /// Signature *meibutsu* craft traditionally associated with this biome.
    pub const fn specialty_item(self) -> ItemKind {
        match self {
            Self::MeadowValley => ItemKind::WayfarerRation,
            Self::HighlandPine => ItemKind::Blade,
            Self::RiversideStone => ItemKind::Pot,
            Self::CoastalMist => ItemKind::HerbalTonic,
        }
    }

    /// Whether `item` matches this biome's signature *meibutsu* specialty.
    pub const fn is_specialty(self, item: ItemKind) -> bool {
        matches!(
            (self, item),
            (Self::MeadowValley, ItemKind::WayfarerRation)
                | (Self::HighlandPine, ItemKind::Blade)
                | (Self::RiversideStone, ItemKind::Pot)
                | (Self::CoastalMist, ItemKind::HerbalTonic)
        )
    }
}

/// Pure-integer *meibutsu* provenance stamp recording the regional biome,
/// exact [`RegionId`], and season day where a specialty item originated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeibutsuStamp {
    pub origin_biome: OriginBiome,
    pub origin_region_id: RegionId,
    pub season_day: u64,
}

impl MeibutsuStamp {
    pub const fn new(
        origin_biome: OriginBiome,
        origin_region_id: RegionId,
        season_day: u64,
    ) -> Self {
        Self {
            origin_biome,
            origin_region_id,
            season_day,
        }
    }

    /// Region coordinates `[x, z]` for distance-weighted *omiyage* calculations.
    pub const fn origin_coords(self) -> [i32; 2] {
        [self.origin_region_id.x, self.origin_region_id.z]
    }

    /// Whether this stamp originated in the exact same region.
    pub const fn is_same_region(self, region_id: RegionId) -> bool {
        self.origin_region_id.seed == region_id.seed
            && self.origin_region_id.x == region_id.x
            && self.origin_region_id.z == region_id.z
    }

    /// Whether this stamp shares the recipient's biome archetype.
    pub const fn is_same_biome(self, recipient_biome: OriginBiome) -> bool {
        matches!(
            (self.origin_biome, recipient_biome),
            (OriginBiome::MeadowValley, OriginBiome::MeadowValley)
                | (OriginBiome::HighlandPine, OriginBiome::HighlandPine)
                | (OriginBiome::RiversideStone, OriginBiome::RiversideStone)
                | (OriginBiome::CoastalMist, OriginBiome::CoastalMist)
        )
    }

    /// Static Fluent localization key for this stamp's origin biome.
    pub const fn fluent_key(self) -> &'static str {
        self.origin_biome.fluent_key()
    }
}

#[cfg(test)]
pub(crate) mod postcard_wire {
    //! Exact postcard v1 wire-format `serde` serializer and deserializer
    //! (unsigned LEB128 varints, ZigZag signed varints, positional struct
    //! fields, 1-byte `bool`/`Option` tags, varint enum variant discriminants
    //! and length-prefixed sequences/strings) for verifying wire budgets and
    //! positional binary round-trips without adding crate dependencies.

    use serde::de::{self, DeserializeSeed, EnumAccess, SeqAccess, VariantAccess, Visitor};
    use serde::ser::{
        self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
        SerializeTupleStruct, SerializeTupleVariant,
    };
    use serde::{Deserialize, Serialize};
    use std::fmt;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct WireError(pub String);

    impl fmt::Display for WireError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.0)
        }
    }

    impl std::error::Error for WireError {}

    impl ser::Error for WireError {
        fn custom<T: fmt::Display>(msg: T) -> Self {
            Self(msg.to_string())
        }
    }

    impl de::Error for WireError {
        fn custom<T: fmt::Display>(msg: T) -> Self {
            Self(msg.to_string())
        }
    }

    fn write_varint_u128(out: &mut Vec<u8>, mut val: u128) {
        loop {
            let byte = (val & 0x7F) as u8;
            val >>= 7;
            if val == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
    }

    fn zigzag_i16(v: i16) -> u16 {
        ((v << 1) ^ (v >> 15)) as u16
    }

    fn zigzag_i32(v: i32) -> u32 {
        ((v << 1) ^ (v >> 31)) as u32
    }

    fn zigzag_i64(v: i64) -> u64 {
        ((v << 1) ^ (v >> 63)) as u64
    }

    fn unzigzag_i16(v: u16) -> i16 {
        ((v >> 1) as i16) ^ -((v & 1) as i16)
    }

    fn unzigzag_i32(v: u32) -> i32 {
        ((v >> 1) as i32) ^ -((v & 1) as i32)
    }

    fn unzigzag_i64(v: u64) -> i64 {
        ((v >> 1) as i64) ^ -((v & 1) as i64)
    }

    pub fn to_allocvec<T: Serialize>(value: &T) -> Result<Vec<u8>, WireError> {
        let mut ser = PostcardSerializer { out: Vec::new() };
        value.serialize(&mut ser)?;
        Ok(ser.out)
    }

    pub fn from_bytes<'de, T: Deserialize<'de>>(bytes: &'de [u8]) -> Result<T, WireError> {
        let mut de = PostcardDeserializer { input: bytes };
        let value = T::deserialize(&mut de)?;
        if !de.input.is_empty() {
            return Err(WireError(format!(
                "trailing bytes after postcard decode: {}",
                de.input.len()
            )));
        }
        Ok(value)
    }

    struct PostcardSerializer {
        out: Vec<u8>,
    }

    impl ser::Serializer for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
        type SerializeSeq = Self;
        type SerializeTuple = Self;
        type SerializeTupleStruct = Self;
        type SerializeTupleVariant = Self;
        type SerializeMap = Self;
        type SerializeStruct = Self;
        type SerializeStructVariant = Self;

        fn is_human_readable(&self) -> bool {
            false
        }

        fn serialize_bool(self, v: bool) -> Result<(), WireError> {
            self.out.push(u8::from(v));
            Ok(())
        }
        fn serialize_i8(self, v: i8) -> Result<(), WireError> {
            self.out.push(v as u8);
            Ok(())
        }
        fn serialize_i16(self, v: i16) -> Result<(), WireError> {
            write_varint_u128(&mut self.out, u128::from(zigzag_i16(v)));
            Ok(())
        }
        fn serialize_i32(self, v: i32) -> Result<(), WireError> {
            write_varint_u128(&mut self.out, u128::from(zigzag_i32(v)));
            Ok(())
        }
        fn serialize_i64(self, v: i64) -> Result<(), WireError> {
            write_varint_u128(&mut self.out, u128::from(zigzag_i64(v)));
            Ok(())
        }
        fn serialize_u8(self, v: u8) -> Result<(), WireError> {
            self.out.push(v);
            Ok(())
        }
        fn serialize_u16(self, v: u16) -> Result<(), WireError> {
            write_varint_u128(&mut self.out, u128::from(v));
            Ok(())
        }
        fn serialize_u32(self, v: u32) -> Result<(), WireError> {
            write_varint_u128(&mut self.out, u128::from(v));
            Ok(())
        }
        fn serialize_u64(self, v: u64) -> Result<(), WireError> {
            write_varint_u128(&mut self.out, u128::from(v));
            Ok(())
        }
        fn serialize_f32(self, _v: f32) -> Result<(), WireError> {
            Err(WireError("floats forbidden in deterministic types".into()))
        }
        fn serialize_f64(self, _v: f64) -> Result<(), WireError> {
            Err(WireError("floats forbidden in deterministic types".into()))
        }
        fn serialize_char(self, v: char) -> Result<(), WireError> {
            let mut buf = [0u8; 4];
            self.serialize_str(v.encode_utf8(&mut buf))
        }
        fn serialize_str(self, v: &str) -> Result<(), WireError> {
            self.serialize_bytes(v.as_bytes())
        }
        fn serialize_bytes(self, v: &[u8]) -> Result<(), WireError> {
            write_varint_u128(&mut self.out, v.len() as u128);
            self.out.extend_from_slice(v);
            Ok(())
        }
        fn serialize_none(self) -> Result<(), WireError> {
            self.out.push(0);
            Ok(())
        }
        fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<(), WireError> {
            self.out.push(1);
            value.serialize(self)
        }
        fn serialize_unit(self) -> Result<(), WireError> {
            Ok(())
        }
        fn serialize_unit_struct(self, _name: &'static str) -> Result<(), WireError> {
            Ok(())
        }
        fn serialize_unit_variant(
            self,
            _name: &'static str,
            variant_index: u32,
            _variant: &'static str,
        ) -> Result<(), WireError> {
            self.serialize_u32(variant_index)
        }
        fn serialize_newtype_struct<T: ?Sized + Serialize>(
            self,
            _name: &'static str,
            value: &T,
        ) -> Result<(), WireError> {
            value.serialize(self)
        }
        fn serialize_newtype_variant<T: ?Sized + Serialize>(
            self,
            _name: &'static str,
            variant_index: u32,
            _variant: &'static str,
            value: &T,
        ) -> Result<(), WireError> {
            self.serialize_u32(variant_index)?;
            value.serialize(self)
        }
        fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, WireError> {
            let len = len.ok_or_else(|| WireError("seq requires known length".into()))?;
            write_varint_u128(&mut self.out, len as u128);
            Ok(self)
        }
        fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, WireError> {
            Ok(self)
        }
        fn serialize_tuple_struct(
            self,
            _name: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeTupleStruct, WireError> {
            Ok(self)
        }
        fn serialize_tuple_variant(
            self,
            _name: &'static str,
            variant_index: u32,
            _variant: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeTupleVariant, WireError> {
            self.serialize_u32(variant_index)?;
            Ok(self)
        }
        fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap, WireError> {
            let len = len.ok_or_else(|| WireError("map requires known length".into()))?;
            write_varint_u128(&mut self.out, len as u128);
            Ok(self)
        }
        fn serialize_struct(
            self,
            _name: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeStruct, WireError> {
            Ok(self)
        }
        fn serialize_struct_variant(
            self,
            _name: &'static str,
            variant_index: u32,
            _variant: &'static str,
            _len: usize,
        ) -> Result<Self::SerializeStructVariant, WireError> {
            self.serialize_u32(variant_index)?;
            Ok(self)
        }
    }

    impl SerializeSeq for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
        fn serialize_element<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), WireError> {
            v.serialize(&mut **self)
        }
        fn end(self) -> Result<(), WireError> {
            Ok(())
        }
    }

    impl SerializeTuple for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
        fn serialize_element<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), WireError> {
            v.serialize(&mut **self)
        }
        fn end(self) -> Result<(), WireError> {
            Ok(())
        }
    }

    impl SerializeTupleStruct for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
        fn serialize_field<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), WireError> {
            v.serialize(&mut **self)
        }
        fn end(self) -> Result<(), WireError> {
            Ok(())
        }
    }

    impl SerializeTupleVariant for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
        fn serialize_field<T: ?Sized + Serialize>(&mut self, v: &T) -> Result<(), WireError> {
            v.serialize(&mut **self)
        }
        fn end(self) -> Result<(), WireError> {
            Ok(())
        }
    }

    impl SerializeMap for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
        fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), WireError> {
            key.serialize(&mut **self)
        }
        fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), WireError> {
            value.serialize(&mut **self)
        }
        fn end(self) -> Result<(), WireError> {
            Ok(())
        }
    }

    impl SerializeStruct for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            _key: &'static str,
            value: &T,
        ) -> Result<(), WireError> {
            value.serialize(&mut **self)
        }
        fn end(self) -> Result<(), WireError> {
            Ok(())
        }
    }

    impl SerializeStructVariant for &mut PostcardSerializer {
        type Ok = ();
        type Error = WireError;
        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            _key: &'static str,
            value: &T,
        ) -> Result<(), WireError> {
            value.serialize(&mut **self)
        }
        fn end(self) -> Result<(), WireError> {
            Ok(())
        }
    }

    struct PostcardDeserializer<'de> {
        input: &'de [u8],
    }

    impl<'de> PostcardDeserializer<'de> {
        fn read_u8(&mut self) -> Result<u8, WireError> {
            let (&first, rest) = self
                .input
                .split_first()
                .ok_or_else(|| WireError("unexpected EOF".into()))?;
            self.input = rest;
            Ok(first)
        }

        fn read_varint(&mut self, max_bits: u32) -> Result<u128, WireError> {
            let mut out: u128 = 0;
            let mut shift: u32 = 0;
            loop {
                let byte = self.read_u8()?;
                if shift >= max_bits {
                    return Err(WireError("varint overflow".into()));
                }
                let payload = u128::from(byte & 0x7F);
                let remaining = max_bits - shift;
                if remaining < 7 && (payload >> remaining) != 0 {
                    return Err(WireError("varint bit overflow".into()));
                }
                out |= payload << shift;
                if (byte & 0x80) == 0 {
                    return Ok(out);
                }
                shift += 7;
            }
        }
    }

    impl<'de> de::Deserializer<'de> for &mut PostcardDeserializer<'de> {
        type Error = WireError;

        fn is_human_readable(&self) -> bool {
            false
        }

        fn deserialize_any<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, WireError> {
            Err(WireError("deserialize_any unsupported in postcard".into()))
        }
        fn deserialize_bool<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            match self.read_u8()? {
                0 => v.visit_bool(false),
                1 => v.visit_bool(true),
                b => Err(WireError(format!("invalid bool byte {b}"))),
            }
        }
        fn deserialize_i8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_i8(self.read_u8()? as i8)
        }
        fn deserialize_i16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_i16(unzigzag_i16(self.read_varint(16)? as u16))
        }
        fn deserialize_i32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_i32(unzigzag_i32(self.read_varint(32)? as u32))
        }
        fn deserialize_i64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_i64(unzigzag_i64(self.read_varint(64)? as u64))
        }
        fn deserialize_u8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_u8(self.read_u8()?)
        }
        fn deserialize_u16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_u16(self.read_varint(16)? as u16)
        }
        fn deserialize_u32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_u32(self.read_varint(32)? as u32)
        }
        fn deserialize_u64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_u64(self.read_varint(64)? as u64)
        }
        fn deserialize_f32<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, WireError> {
            Err(WireError("floats forbidden".into()))
        }
        fn deserialize_f64<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, WireError> {
            Err(WireError("floats forbidden".into()))
        }
        fn deserialize_char<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, WireError> {
            Err(WireError("char unsupported".into()))
        }
        fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            let len = self.read_varint(64)? as usize;
            if self.input.len() < len {
                return Err(WireError("unexpected EOF in str".into()));
            }
            let (slice, rest) = self.input.split_at(len);
            self.input = rest;
            let s = std::str::from_utf8(slice).map_err(|_| WireError("invalid utf8".into()))?;
            v.visit_borrowed_str(s)
        }
        fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            self.deserialize_str(v)
        }
        fn deserialize_bytes<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            let len = self.read_varint(64)? as usize;
            if self.input.len() < len {
                return Err(WireError("unexpected EOF in bytes".into()));
            }
            let (slice, rest) = self.input.split_at(len);
            self.input = rest;
            v.visit_borrowed_bytes(slice)
        }
        fn deserialize_byte_buf<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            self.deserialize_bytes(v)
        }
        fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            match self.read_u8()? {
                0 => v.visit_none(),
                1 => v.visit_some(self),
                b => Err(WireError(format!("invalid option tag {b}"))),
            }
        }
        fn deserialize_unit<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            v.visit_unit()
        }
        fn deserialize_unit_struct<V: Visitor<'de>>(
            self,
            _name: &'static str,
            v: V,
        ) -> Result<V::Value, WireError> {
            v.visit_unit()
        }
        fn deserialize_newtype_struct<V: Visitor<'de>>(
            self,
            _name: &'static str,
            v: V,
        ) -> Result<V::Value, WireError> {
            v.visit_newtype_struct(self)
        }
        fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            let len = self.read_varint(64)? as usize;
            v.visit_seq(FixedSeq { de: self, rem: len })
        }
        fn deserialize_tuple<V: Visitor<'de>>(
            self,
            len: usize,
            v: V,
        ) -> Result<V::Value, WireError> {
            v.visit_seq(FixedSeq { de: self, rem: len })
        }
        fn deserialize_tuple_struct<V: Visitor<'de>>(
            self,
            _name: &'static str,
            len: usize,
            v: V,
        ) -> Result<V::Value, WireError> {
            v.visit_seq(FixedSeq { de: self, rem: len })
        }
        fn deserialize_map<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, WireError> {
            Err(WireError("map unsupported in postcard test codec".into()))
        }
        fn deserialize_struct<V: Visitor<'de>>(
            self,
            _name: &'static str,
            fields: &'static [&'static str],
            v: V,
        ) -> Result<V::Value, WireError> {
            v.visit_seq(FixedSeq {
                de: self,
                rem: fields.len(),
            })
        }
        fn deserialize_enum<V: Visitor<'de>>(
            self,
            _name: &'static str,
            _variants: &'static [&'static str],
            v: V,
        ) -> Result<V::Value, WireError> {
            v.visit_enum(EnumReader { de: self })
        }
        fn deserialize_identifier<V: Visitor<'de>>(self, v: V) -> Result<V::Value, WireError> {
            self.deserialize_u32(v)
        }
        fn deserialize_ignored_any<V: Visitor<'de>>(self, _v: V) -> Result<V::Value, WireError> {
            Err(WireError("ignored_any unsupported in postcard".into()))
        }
    }

    struct FixedSeq<'a, 'de> {
        de: &'a mut PostcardDeserializer<'de>,
        rem: usize,
    }

    impl<'de> SeqAccess<'de> for FixedSeq<'_, 'de> {
        type Error = WireError;
        fn next_element_seed<T: DeserializeSeed<'de>>(
            &mut self,
            seed: T,
        ) -> Result<Option<T::Value>, WireError> {
            if self.rem == 0 {
                return Ok(None);
            }
            self.rem -= 1;
            seed.deserialize(&mut *self.de).map(Some)
        }
    }

    struct EnumReader<'a, 'de> {
        de: &'a mut PostcardDeserializer<'de>,
    }

    impl<'de> EnumAccess<'de> for EnumReader<'_, 'de> {
        type Error = WireError;
        type Variant = Self;
        fn variant_seed<V: DeserializeSeed<'de>>(
            self,
            seed: V,
        ) -> Result<(V::Value, Self::Variant), WireError> {
            let val = seed.deserialize(&mut *self.de)?;
            Ok((val, self))
        }
    }

    impl<'de> VariantAccess<'de> for EnumReader<'_, 'de> {
        type Error = WireError;
        fn unit_variant(self) -> Result<(), WireError> {
            Ok(())
        }
        fn newtype_variant_seed<T: DeserializeSeed<'de>>(
            self,
            seed: T,
        ) -> Result<T::Value, WireError> {
            seed.deserialize(&mut *self.de)
        }
        fn tuple_variant<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, WireError> {
            v.visit_seq(FixedSeq {
                de: self.de,
                rem: len,
            })
        }
        fn struct_variant<V: Visitor<'de>>(
            self,
            fields: &'static [&'static str],
            v: V,
        ) -> Result<V::Value, WireError> {
            v.visit_seq(FixedSeq {
                de: self.de,
                rem: fields.len(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn sample_entry(template: BroadsheetTemplate, subject: u32, salience: u16) -> HeadlineEntry {
        HeadlineEntry {
            template,
            subject,
            secondary: 7,
            value: 92,
            salience,
        }
    }

    fn sample_issue() -> BroadsheetIssue {
        let headlines = HeadlineList::from_slice(&[
            sample_entry(BroadsheetTemplate::BridgeRepaired, 1, 920),
            sample_entry(BroadsheetTemplate::CraftMasterwork, 42, 810),
            sample_entry(BroadsheetTemplate::MeibutsuArrived, 9, 730),
        ])
        .unwrap();
        BroadsheetIssue {
            issue: 12,
            day: 5,
            region: [2, -3],
            edition: EditionKind::Daily,
            headlines,
        }
    }

    #[test]
    fn broadsheet_issue_meets_json_and_postcard_budgets_and_roundtrips() {
        let issue = sample_issue();
        assert!(issue.validate().is_ok());

        for entry in issue.headlines.as_slice() {
            let entry_json = serde_json::to_string(entry).unwrap();
            let entry_bin = postcard_wire::to_allocvec(entry).unwrap();
            assert!(
                entry_json.len() <= MAX_HEADLINE_JSON_BYTES,
                "headline JSON {} > {}",
                entry_json.len(),
                MAX_HEADLINE_JSON_BYTES
            );
            assert!(
                entry_bin.len() <= MAX_HEADLINE_POSTCARD_BYTES,
                "headline postcard {} > {}",
                entry_bin.len(),
                MAX_HEADLINE_POSTCARD_BYTES
            );
            assert_eq!(
                postcard_wire::from_bytes::<HeadlineEntry>(&entry_bin).unwrap(),
                *entry
            );
        }

        let json = issue.to_json().unwrap();
        let bin = postcard_wire::to_allocvec(&issue).unwrap();
        assert!(json.len() <= MAX_HEADLINE_JSON_BYTES);
        assert!(bin.len() <= MAX_HEADLINE_POSTCARD_BYTES);
        assert_eq!(BroadsheetIssue::from_json(&json).unwrap(), issue);
        assert_eq!(
            postcard_wire::from_bytes::<BroadsheetIssue>(&bin).unwrap(),
            issue
        );
    }

    #[test]
    fn broadsheet_rejects_unknown_fields_and_invalid_invariants() {
        let with_unknown = r#"{"issue":1,"day":1,"region":[0,0],"edition":"Daily","headlines":[{"template":"ArcResolved","subject":1,"secondary":0,"value":0,"salience":500}],"extra":"hallucination"}"#;
        assert_eq!(
            BroadsheetIssue::from_json(with_unknown),
            Err(ChronicleError::MalformedJson)
        );

        let mut bad = sample_issue();
        bad.issue = 0;
        assert_eq!(bad.validate(), Err(ChronicleError::ZeroIssueNumber));

        let mut empty = sample_issue();
        empty.headlines = HeadlineList::new();
        assert_eq!(empty.validate(), Err(ChronicleError::EmptyHeadlines));

        let mut dup = sample_issue();
        dup.headlines = HeadlineList::from_slice(&[
            sample_entry(BroadsheetTemplate::CraftMasterwork, 5, 800),
            sample_entry(BroadsheetTemplate::CraftMasterwork, 5, 700),
        ])
        .unwrap();
        assert_eq!(
            dup.validate(),
            Err(ChronicleError::DuplicateTemplateSubject {
                template: BroadsheetTemplate::CraftMasterwork,
                subject: 5,
            })
        );

        let mut high_salience = sample_issue();
        high_salience.headlines = HeadlineList::from_slice(&[sample_entry(
            BroadsheetTemplate::DuskGathering,
            1,
            MAX_HEADLINE_SALIENCE + 1,
        )])
        .unwrap();
        assert_eq!(
            high_salience.validate(),
            Err(ChronicleError::SalienceOutOfRange {
                salience: MAX_HEADLINE_SALIENCE + 1,
            })
        );

        let oversized = " ".repeat(MAX_HEADLINE_JSON_BYTES + 1);
        assert_eq!(
            BroadsheetIssue::from_json(&oversized),
            Err(ChronicleError::JsonTooLarge {
                bytes: MAX_HEADLINE_JSON_BYTES + 1,
                max_bytes: MAX_HEADLINE_JSON_BYTES,
            })
        );

        // Direct serde_json and postcard deserialization reject invalid invariants too.
        let bad_entry = sample_entry(
            BroadsheetTemplate::DuskGathering,
            1,
            MAX_HEADLINE_SALIENCE + 1,
        );
        let bad_entry_json = serde_json::to_string(&bad_entry).unwrap();
        assert!(serde_json::from_str::<HeadlineEntry>(&bad_entry_json).is_err());
        let bad_entry_bin = postcard_wire::to_allocvec(&bad_entry).unwrap();
        assert!(postcard_wire::from_bytes::<HeadlineEntry>(&bad_entry_bin).is_err());

        for bad_issue in [bad, empty, dup, high_salience] {
            let bad_json = serde_json::to_string(&bad_issue).unwrap();
            assert!(serde_json::from_str::<BroadsheetIssue>(&bad_json).is_err());
            let bad_bin = postcard_wire::to_allocvec(&bad_issue).unwrap();
            assert!(postcard_wire::from_bytes::<BroadsheetIssue>(&bad_bin).is_err());
        }

        let valid_issue = sample_issue();
        let valid_issue_json = serde_json::to_string(&valid_issue).unwrap();
        let non_mono_archive = format!(r#"{{"issues":[{valid_issue_json},{valid_issue_json}]}}"#);
        assert!(serde_json::from_str::<BroadsheetArchive>(&non_mono_archive).is_err());
        assert!(serde_json::from_str::<BroadsheetArchive>(r#"{"issues":[],"extra":1}"#).is_err());
    }

    #[test]
    fn archive_bounds_to_twenty_issues_and_omits_empty_in_json() {
        let mut archive = BroadsheetArchive::new();
        assert!(archive.is_empty());
        assert_eq!(serde_json::to_string(&archive).unwrap(), "{}");
        assert_eq!(
            serde_json::from_str::<BroadsheetArchive>("{}").unwrap(),
            archive
        );
        let empty_bin = postcard_wire::to_allocvec(&archive).unwrap();
        assert_eq!(
            postcard_wire::from_bytes::<BroadsheetArchive>(&empty_bin).unwrap(),
            archive
        );

        for n in 1u32..=25 {
            let mut issue = sample_issue();
            issue.issue = n;
            issue.day = u64::from(n);
            archive.push(issue).unwrap();
        }
        assert_eq!(archive.len(), MAX_ARCHIVED_ISSUES);
        assert_eq!(archive.issues().first().unwrap().issue, 6);
        assert_eq!(archive.latest().unwrap().issue, 25);
        assert!(archive.validate().is_ok());

        let mut non_mono = sample_issue();
        non_mono.issue = 25;
        assert_eq!(
            archive.push(non_mono),
            Err(ChronicleError::NonMonotonicArchiveOrder {
                previous: 25,
                current: 25,
            })
        );

        let json = serde_json::to_string(&archive).unwrap();
        assert_eq!(
            serde_json::from_str::<BroadsheetArchive>(&json).unwrap(),
            archive
        );
        let bin = postcard_wire::to_allocvec(&archive).unwrap();
        assert_eq!(
            postcard_wire::from_bytes::<BroadsheetArchive>(&bin).unwrap(),
            archive
        );
    }

    #[test]
    fn meibutsu_stamp_and_origin_biome_mappings_roundtrip() {
        for biome in OriginBiome::ALL {
            assert!(biome.is_specialty(biome.specialty_item()));
            assert!(!biome.as_str().is_empty());
            assert!(biome.fluent_key().starts_with("meibutsu-biome-"));
        }
        let origin = RegionId {
            seed: 42,
            x: -5,
            z: 9,
        };
        let stamp = MeibutsuStamp::new(OriginBiome::CoastalMist, origin, 17);
        assert_eq!(stamp.origin_coords(), [-5, 9]);
        assert!(stamp.is_same_region(origin));
        assert!(stamp.is_same_biome(OriginBiome::CoastalMist));
        assert!(!stamp.is_same_biome(OriginBiome::HighlandPine));

        let json = serde_json::to_string(&stamp).unwrap();
        assert_eq!(serde_json::from_str::<MeibutsuStamp>(&json).unwrap(), stamp);
        let bin = postcard_wire::to_allocvec(&stamp).unwrap();
        assert_eq!(
            postcard_wire::from_bytes::<MeibutsuStamp>(&bin).unwrap(),
            stamp
        );
        let bad = r#"{"origin_biome":"CoastalMist","origin_region_id":{"seed":42,"x":0,"z":0},"season_day":1,"note":"free text"}"#;
        assert!(serde_json::from_str::<MeibutsuStamp>(bad).is_err());
    }

    #[test]
    fn all_templates_have_unique_nonempty_fluent_keys() {
        let mut keys = std::collections::BTreeSet::new();
        for tpl in BroadsheetTemplate::ALL {
            assert!(tpl.fluent_key().starts_with("kawaraban-"));
            assert!(keys.insert(tpl.fluent_key()));
        }
        assert_eq!(keys.len(), BroadsheetTemplate::ALL.len());
    }

    fn arb_template() -> impl Strategy<Value = BroadsheetTemplate> {
        prop::sample::select(&BroadsheetTemplate::ALL)
    }

    fn arb_edition() -> impl Strategy<Value = EditionKind> {
        prop_oneof![Just(EditionKind::Daily), Just(EditionKind::Gogai)]
    }

    proptest! {
        #[test]
        fn worst_case_three_headline_issues_always_fit_json_and_postcard_budgets(
            issue in 1u32..=u32::MAX,
            day in any::<u64>(),
            rx in any::<i32>(),
            rz in any::<i32>(),
            edition in arb_edition(),
            t0 in arb_template(),
            t1 in arb_template(),
            t2 in arb_template(),
            s0 in any::<u32>(),
            s1 in any::<u32>(),
            s2 in any::<u32>(),
            sec0 in any::<u32>(),
            sec1 in any::<u32>(),
            sec2 in any::<u32>(),
            v0 in any::<u32>(),
            v1 in any::<u32>(),
            v2 in any::<u32>(),
            sal0 in 0u16..=MAX_HEADLINE_SALIENCE,
            sal1 in 0u16..=MAX_HEADLINE_SALIENCE,
            sal2 in 0u16..=MAX_HEADLINE_SALIENCE,
        ) {
            // Ensure distinct (template, subject) pairs even when random values collide.
            let mut list = HeadlineList::new();
            let candidates = [
                HeadlineEntry { template: t0, subject: s0, secondary: sec0, value: v0, salience: sal0 },
                HeadlineEntry { template: t1, subject: s1, secondary: sec1, value: v1, salience: sal1 },
                HeadlineEntry { template: t2, subject: s2, secondary: sec2, value: v2, salience: sal2 },
            ];
            for entry in candidates {
                if !list.as_slice().iter().any(|e| e.template == entry.template && e.subject == entry.subject) {
                    list.push(entry).unwrap();
                }
            }
            let broadsheet = BroadsheetIssue {
                issue,
                day,
                region: [rx, rz],
                edition,
                headlines: list,
            };
            prop_assert!(broadsheet.validate().is_ok());

            for entry in broadsheet.headlines.as_slice() {
                let ej = serde_json::to_string(entry).unwrap();
                let eb = postcard_wire::to_allocvec(entry).unwrap();
                prop_assert!(ej.len() <= MAX_HEADLINE_JSON_BYTES);
                prop_assert!(eb.len() <= MAX_HEADLINE_POSTCARD_BYTES);
            }

            let json = broadsheet.to_json().unwrap();
            let bin = postcard_wire::to_allocvec(&broadsheet).unwrap();
            prop_assert!(json.len() <= MAX_HEADLINE_JSON_BYTES);
            prop_assert!(bin.len() <= MAX_HEADLINE_POSTCARD_BYTES);
            prop_assert_eq!(BroadsheetIssue::from_json(&json).unwrap(), broadsheet);
            prop_assert_eq!(postcard_wire::from_bytes::<BroadsheetIssue>(&bin).unwrap(), broadsheet);
        }
    }
}
