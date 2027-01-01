//! Tick-zero recordings. A change applies to the whole frame until the next
//! change, just as the solo journal holds an intent. Actor IDs are frame indices.
//!
//! Compatibility: replay applies today's rules to every tick, so a recording
//! that holds an input they refuse fails to load with `Tick {tick}: {reason}`.
//! It is never replayed to another result. Recordings at `living_rev = 0` are
//! unaffected by living rules, which refuse every living intent there. At
//! `living_rev = 1`, recordings made before hardening H1 can fail in four cases,
//! recordings made before `ItemKind::TeaLeaf` in a fifth and recordings made
//! before craft options were checked in a sixth:
//! - `PRIMITIVE_FORAGE_HARVEST` during the actor's own craft session;
//! - `AdvanceClass` or `SetFocus` while their Training Spirit is awake and their
//!   own action is neutral;
//! - living rules enabled after tick zero, whose tick was not recorded
//!   (`living_since`), if starting at tick zero changes the result;
//! - an `i16::MIN` aim that wakes a spirit, whose negation used to overflow;
//! - a tea harvest, which used to leave the pack and foraging skill alone;
//! - a craft option that does not fit its phase, such as a quench below 650 °C.
//!   `StepOption::None` always fits.
//! - an unblocked non-staggering melee hit on a fighter, which now applies
//!   flinch (`Flinching` refusals or changed replay digests; JSON saves remain
//!   backward-compatible via serde defaults).
//!
//! BL-0539 doubled the combat windows to 60 Hz counts at every revision. A
//! recording from before it that holds a dodge, a strike or a ledge jump can
//! fail to load, on a refused input or as `Session digest mismatch`.
//!
//! Flinch, stagger, guard break and the hitstun bonuses and decay were later
//! doubled to 60 Hz counts too, without a new living revision. A revision 1
//! recording from before it that holds a connecting strike, a stagger or a guard
//! break can fail to load in the same two ways. Revision 0 has no region melee
//! and is unaffected. Saves load: a reaction under way runs out the ticks it was
//! saved with, and an ordinary strike saved mid-swing gets today's hitstun.
//!
//! No shipped caller records at revision 1 and no such recording is committed,
//! so these rules have no version of their own.
use crate::{
    Atlas, Crossing, RegionCoord, RegionId, RegionIntent, RulesDigest, Simulation, WorldBundle,
};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{MapAccess, SeqAccess, Visitor, value::MapAccessDeserializer},
};
use std::{
    fmt,
    fs::{self, File},
    io::{self, Read, Write},
    marker::PhantomData,
    path::Path,
};

const SCHEMA: u32 = 1;
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 16_384;
// Bound expanded work even for a tiny file containing one long hold.
const MAX_ACTORS: usize = 16;
const MAX_TICKS: u64 = 36_000;
const MAX_ACTOR_TICKS: u64 = 144_000;

/// Schema 1 shape. Serialization borrows the frame, decoding owns one at a time.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry<T> {
    tick: u64,
    inputs: T,
}

#[derive(PartialEq)]
struct Frame {
    tick: u64,
    offset: usize,
}

/// A frame ends at the next offset or the end of the shared buffer. Equal
/// offsets preserve empty frames, which release every previously held input.
#[derive(Default, PartialEq)]
struct Entries {
    frames: Vec<Frame>,
    values: Vec<RegionIntent>,
}

impl Entries {
    fn push(&mut self, tick: u64, inputs: &[RegionIntent]) {
        self.frames.push(Frame {
            tick,
            offset: self.values.len(),
        });
        self.values.extend_from_slice(inputs);
    }

    fn iter(&self) -> impl DoubleEndedIterator<Item = Entry<&[RegionIntent]>> {
        self.frames.iter().enumerate().map(|(i, frame)| {
            let end = self
                .frames
                .get(i + 1)
                .map_or(self.values.len(), |next| next.offset);
            Entry {
                tick: frame.tick,
                inputs: &self.values[frame.offset..end],
            }
        })
    }
}

impl Serialize for Entries {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for Entries {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EntriesVisitor;
        impl<'de> Visitor<'de> for EntriesVisitor {
            type Value = Entries;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a sequence")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Entries, A::Error> {
                let mut entries = Entries::default();
                while let Some(Object(entry)) =
                    seq.next_element::<Object<Entry<Vec<RegionIntent>>>>()?
                {
                    entries.push(entry.tick, &entry.inputs);
                }
                Ok(entries)
            }
        }
        deserializer.deserialize_seq(EntriesVisitor)
    }
}

#[derive(PartialEq, Serialize, Deserialize)]
enum Mode {
    Region,
    Atlas,
}

fn is_zero<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Recording {
    schema: u32,
    mode: Mode,
    seed: u64,
    initial_region: RegionCoord,
    actors: usize,
    final_tick: u64,
    entries: Entries,
    #[serde(
        default = "elnath_core::builtin_rules_digest",
        skip_serializing_if = "elnath_core::is_builtin_rules_digest",
        with = "elnath_core::rules_digest_serde"
    )]
    rules_digest: RulesDigest,
    #[serde(default, skip_serializing_if = "is_zero")]
    living_rev: u8,
    /// Tick at which `living_rev` took effect. Omitted when it was tick zero,
    /// so recordings that never changed revision keep their bytes.
    #[serde(default, skip_serializing_if = "is_zero")]
    living_since: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document<T> {
    session: T,
    expected_digest: String,
}

/// Derived structs also accept positional arrays. The schema allows only objects.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }
        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn check_limits(actors: usize, ticks: u64) -> io::Result<()> {
    if !(1..=MAX_ACTORS).contains(&actors)
        || ticks > MAX_TICKS
        || ticks * actors as u64 > MAX_ACTOR_TICKS
    {
        return Err(invalid("Session actor or tick limit exceeded"));
    }
    Ok(())
}

impl Recording {
    fn validate(&self) -> io::Result<()> {
        if self.schema != SCHEMA {
            return Err(invalid("Unsupported session schema"));
        }
        if self.rules_digest != elnath_core::builtin_rules_digest() {
            return Err(invalid("Rules digest mismatch"));
        }
        if self.living_rev > crate::LIVING_REV {
            return Err(invalid("Unsupported living revision"));
        }
        if self.living_since > self.final_tick || (self.living_rev == 0 && self.living_since != 0) {
            return Err(invalid("Invalid living activation tick"));
        }
        check_limits(self.actors, self.final_tick)?;
        if matches!(self.mode, Mode::Atlas) && self.initial_region != [0, 0] {
            return Err(invalid("Atlas must start at the origin"));
        }
        if self.entries.frames.len() > MAX_ENTRIES {
            return Err(invalid("Too many session entries"));
        }
        if self.entries.frames.first().map(|e| e.tick) != (self.final_tick > 0).then_some(0) {
            return Err(invalid("Session must cover tick zero"));
        }
        let mut end = self.final_tick;
        for entry in self.entries.iter().rev() {
            if entry.tick >= end {
                return Err(invalid("Out-of-order session tick"));
            }
            if entry.inputs.len() > self.actors {
                return Err(invalid("Unknown actor"));
            }
            end = entry.tick;
        }
        // Replay merges equal neighbors, which would hide the edit from the digest.
        if self
            .entries
            .iter()
            .zip(self.entries.iter().skip(1))
            .any(|(left, right)| left.inputs == right.inputs)
        {
            return Err(invalid("Redundant session entry"));
        }
        Ok(())
    }
}

enum World {
    Region(Box<Simulation>),
    Atlas(Box<Atlas>),
}

/// The recording owns its authority. Only successful steps enter history.
/// Loading always regenerates, validates every intent at its original tick,
/// and verifies the inputs and final state before returning a usable session.
pub struct SessionJournal {
    recording: Recording,
    world: World,
}

impl SessionJournal {
    pub fn new_region(bundle: &WorldBundle, actors: usize) -> io::Result<Self> {
        check_limits(actors, 0)?;
        let sim = Simulation::new(bundle, actors).map_err(invalid)?;
        let RegionId { seed, x, z } = bundle.region.id;
        Ok(Self::start(
            Mode::Region,
            seed,
            [x, z],
            actors,
            World::Region(Box::new(sim)),
        ))
    }

    pub fn new_atlas<E>(
        seed: u64,
        actors: usize,
        source: impl Fn(RegionId) -> Result<WorldBundle, E> + Send + Sync + 'static,
    ) -> io::Result<Self> {
        check_limits(actors, 0)?;
        let atlas = Atlas::new(seed, actors, source).map_err(invalid)?;
        Ok(Self::start(
            Mode::Atlas,
            seed,
            [0, 0],
            actors,
            World::Atlas(Box::new(atlas)),
        ))
    }

    fn start(
        mode: Mode,
        seed: u64,
        initial_region: RegionCoord,
        actors: usize,
        world: World,
    ) -> Self {
        Self {
            world,
            recording: Recording {
                schema: SCHEMA,
                mode,
                seed,
                initial_region,
                actors,
                final_tick: 0,
                entries: Entries::default(),
                rules_digest: elnath_core::builtin_rules_digest(),
                living_rev: 0,
                living_since: 0,
            },
        }
    }

    pub fn rules_digest(&self) -> RulesDigest {
        self.recording.rules_digest
    }

    pub fn living_rev(&self) -> u8 {
        self.recording.living_rev
    }

    /// Opt this session and its underlying world into the living-world revision.
    /// Not called by [`Self::new_region`] or [`Self::new_atlas`]. The recording
    /// keeps the tick this happened at, so earlier ticks replay at revision 0.
    pub fn enable_living(&mut self) {
        if self.recording.living_rev == crate::LIVING_REV {
            return;
        }
        self.recording.living_rev = crate::LIVING_REV;
        self.recording.living_since = self.recording.final_tick;
        match &mut self.world {
            World::Region(sim) => sim.enable_living(),
            World::Atlas(atlas) => atlas.enable_living(),
        }
    }

    pub fn atlas(&self) -> Option<&Atlas> {
        match &self.world {
            World::Atlas(atlas) => Some(atlas),
            World::Region(_) => None,
        }
    }

    /// The single simulation or a currently loaded region of the atlas.
    pub fn region(&self, at: RegionCoord) -> Option<&Simulation> {
        match &self.world {
            World::Atlas(atlas) => atlas.region(at),
            World::Region(sim) => (at == self.recording.initial_region).then_some(sim),
        }
    }

    pub fn tick(&self) -> u64 {
        self.recording.final_tick
    }

    /// Covers the whole recording as well as the final state. Different inputs
    /// can reach the same state, so the state digest alone misses an edited input.
    pub fn digest(&self) -> serde_json::Result<String> {
        let state = match &self.world {
            World::Region(sim) => sim.digest()?,
            World::Atlas(atlas) => atlas.digest()?,
        };
        elnath_core::digest(&(&self.recording, state))
    }

    /// Missing trailing actors idle. A rejected frame advances neither clock.
    pub fn step(&mut self, inputs: &[RegionIntent]) -> io::Result<Vec<Crossing>> {
        let log = &mut self.recording;
        check_limits(log.actors, log.final_tick + 1)?;
        let changed = log
            .entries
            .iter()
            .next_back()
            .is_none_or(|last| last.inputs != inputs);
        if changed && log.entries.frames.len() == MAX_ENTRIES {
            return Err(invalid("Too many session entries"));
        }
        let crossings = match &mut self.world {
            World::Region(sim) => {
                sim.step(inputs).map_err(invalid)?;
                Vec::new()
            }
            World::Atlas(atlas) => atlas.step(inputs).map_err(invalid)?,
        };
        if changed {
            log.entries.push(log.final_tick, inputs);
        }
        log.final_tick += 1;
        Ok(crossings)
    }

    /// Write a complete replacement beside the destination before publishing it.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec(&Document {
            session: &self.recording,
            expected_digest: self.digest()?,
        })?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(invalid("Oversized session journal"));
        }
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(format!(".{}.tmp", std::process::id()));
        let mut file = File::create_new(&tmp)?;
        let result = file.write_all(&bytes).and_then(|()| file.sync_all());
        drop(file);
        let result = result.and_then(|()| fs::rename(&tmp, path));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }

    /// Use the original deterministic region generator for both modes.
    pub fn load_verified<E>(
        path: &Path,
        source: impl Fn(RegionId) -> Result<WorldBundle, E> + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(invalid("Oversized session journal"));
        }
        let Object(Document {
            session: Object(log),
            expected_digest,
        }): Object<Document<Object<Recording>>> = serde_json::from_slice(&bytes)?;
        log.validate()?;
        // Digests are written in lowercase and compared as text.
        if expected_digest.len() != 64
            || !expected_digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(invalid("Invalid session digest"));
        }
        let mut replay = match log.mode {
            Mode::Region => {
                let [x, z] = log.initial_region;
                let id = RegionId {
                    seed: log.seed,
                    x,
                    z,
                };
                let bundle = source(id).map_err(|_| invalid("Region generation failed"))?;
                if bundle.region.id != id {
                    return Err(invalid("Region source returned another region"));
                }
                Self::new_region(&bundle, log.actors)?
            }
            Mode::Atlas => Self::new_atlas(log.seed, log.actors, source)?,
        };
        let mut entries = log.entries.iter().peekable();
        while let Some(entry) = entries.next() {
            let end = entries.peek().map_or(log.final_tick, |next| next.tick);
            for tick in entry.tick..end {
                if log.living_rev > 0 && tick == log.living_since {
                    replay.enable_living();
                }
                replay
                    .step(entry.inputs)
                    .map_err(|error| invalid_step(tick, error))?;
            }
        }
        // Enabled after the last step, or in a session with no steps.
        if log.living_rev > 0 && log.living_since == log.final_tick {
            replay.enable_living();
        }
        // The digest covers the replayed recording, so the file must match it exactly.
        if replay.recording != log {
            return Err(invalid("Session recording mismatch"));
        }
        if replay.digest()? != expected_digest {
            return Err(invalid("Session digest mismatch"));
        }
        Ok(replay)
    }
}

fn invalid_step(tick: u64, error: io::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("Tick {tick}: {error}"))
}

#[test]
fn changed_frames_use_only_reserved_storage() {
    let full = [RegionIntent::Gather; MAX_ACTORS];
    let frames = [&full[..], &[], &full[..1], &full[..4]];
    let mut entries = Entries::default();
    entries.frames.reserve(frames.len());
    entries
        .values
        .reserve(frames.iter().map(|frame| frame.len()).sum());
    let (_, heap) = crate::heap::allocated(|| {
        for (tick, inputs) in frames.iter().enumerate() {
            entries.push(tick as u64, inputs);
        }
    });
    assert_eq!(heap.calls, 0);
    assert!(entries.iter().map(|entry| entry.inputs).eq(frames));
}
