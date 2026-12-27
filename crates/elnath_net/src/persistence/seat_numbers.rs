//! World identity and seat submission numbers beside an atlas save, in `<save>.seats`. The atlas
//! format does not change, and solo play neither reads nor writes this file.
//!
//! Two files cannot be renamed as one. This one is replaced first and holds the
//! numbers for the atlas about to be written and for the one it replaces, each
//! under the BLAKE3 of that atlas file. The atlas rename stays the only commit
//! point: whichever atlas a crash leaves behind finds its own numbers.
//!
//! The file also names the world and counts its commits. A copy restored from a
//! backup therefore shows an older generation than its clients and operator
//! have seen, and [`WorldFence`] refuses it. `--restore-backup` accepts the
//! loss by giving that copy a new name.
use super::{ReplaceError, replace, save_temp_name};
use crate::{WorldFence, WorldInstanceId, WorldRevision};
use elnath_core::seal;
use serde::{
    Deserialize, Serialize,
    de::{DeserializeOwned, IgnoredAny},
};
use std::{
    ffi::OsString,
    fmt, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

/// Schema 2 added `world_id` and `generation`. Schema 1 is still read, and the
/// next commit writes schema 2.
const SCHEMA: u32 = 2;
/// Neither read nor written past this. Slots are `u16`, and two checkpoints of
/// that many seats fit.
const MAX_BYTES: u64 = 8 << 20;

/// What a seat still knows after its link and hold are gone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SeatNumbers {
    pub seq: u32,
    pub started: u32,
}

/// One number pair per seat, for the atlas file with this BLAKE3.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Checkpoint {
    atlas: String,
    /// Which commit of this world wrote it, from 1.
    generation: u64,
    seats: Vec<SeatNumbers>,
}

#[derive(Serialize, Deserialize)]
struct Body {
    schema: u32,
    /// The world's seed. An atlas never changes it.
    seed: u64,
    world_id: WorldInstanceId,
    /// Newest first. The second is the atlas the newest one replaces.
    checkpoints: Vec<Checkpoint>,
}

#[derive(Serialize, Deserialize)]
struct CheckpointV1 {
    atlas: String,
    seats: Vec<SeatNumbers>,
}

#[derive(Serialize, Deserialize)]
struct BodyV1 {
    schema: u32,
    seed: u64,
    checkpoints: Vec<CheckpointV1>,
}

impl BodyV1 {
    /// Name the world and number its commits from the file alone, so that every
    /// start before the first schema 2 commit reads the same values.
    fn upgrade(self, file: &[u8]) -> Body {
        let count = self.checkpoints.len() as u64;
        Body {
            schema: SCHEMA,
            seed: self.seed,
            world_id: WorldInstanceId::derived(file),
            checkpoints: self
                .checkpoints
                .into_iter()
                .zip((1..=count).rev())
                .map(|(old, generation)| Checkpoint {
                    atlas: old.atlas,
                    generation,
                    seats: old.seats,
                })
                .collect(),
        }
    }
}

/// Why a server refused a seat number file. It never repeats the contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SeatFileError {
    Unreadable(io::ErrorKind),
    Damaged,
    Unsupported,
    OtherWorld,
    Missing,
    GenerationMismatch,
    /// A new world could not be named.
    NoWorldId(io::ErrorKind),
}

impl fmt::Display for SeatFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Self::NoWorldId(kind) = self {
            return write!(f, "No random world ID for a new world: {kind}");
        }
        f.write_str("The seat number file beside the save ")?;
        match self {
            Self::Unreadable(kind) => write!(f, "cannot be read: {kind}"),
            Self::Damaged => f.write_str("is damaged"),
            Self::Unsupported => f.write_str("has an unsupported schema"),
            Self::OtherWorld => f.write_str("belongs to another world"),
            Self::NoWorldId(_) => Ok(()),
            Self::Missing | Self::GenerationMismatch => {
                f.write_str(if matches!(self, Self::Missing) {
                    "is missing"
                } else {
                    "has no checkpoint matching this atlas generation"
                })?;
                f.write_str(". Restore the matching file or, for a solo save, run elnath_server --import-solo --save <path> offline")
            }
        }
    }
}

fn encode(body: &Body) -> serde_json::Result<Vec<u8>> {
    // The widest pair of numbers takes 41 bytes and the rest under 140 each.
    let seats: usize = body.checkpoints.iter().map(|c| c.seats.len()).sum();
    Ok(seal(body, 256 + 140 * body.checkpoints.len() + 42 * seats)?.1)
}

/// Encoding again covers the digest and anything the parser would ignore.
fn unseal<T: Serialize + DeserializeOwned>(bytes: &[u8]) -> Result<T, SeatFileError> {
    let (_, body): (String, T) =
        serde_json::from_slice(bytes).map_err(|_| SeatFileError::Damaged)?;
    match seal(&body, bytes.len()) {
        Ok((_, sealed)) if sealed == bytes => Ok(body),
        _ => Err(SeatFileError::Damaged),
    }
}

fn decode(bytes: &[u8]) -> Result<Body, SeatFileError> {
    #[derive(Deserialize)]
    struct Header {
        schema: u32,
    }
    let (_, header): (IgnoredAny, Header) =
        serde_json::from_slice(bytes).map_err(|_| SeatFileError::Damaged)?;
    match header.schema {
        1 => Ok(unseal::<BodyV1>(bytes)?.upgrade(bytes)),
        SCHEMA => {
            let body: Body = unseal(bytes)?;
            let mut generations = body.checkpoints.iter().map(|c| c.generation);
            let ordered = generations
                .clone()
                .is_sorted_by(|newer, older| newer > older);
            if body.world_id.is_unbound() || !ordered || generations.any(|g| g == 0) {
                return Err(SeatFileError::Damaged);
            }
            Ok(body)
        }
        _ => Err(SeatFileError::Unsupported),
    }
}

/// None if there is no file, as for every save from before this one existed.
fn read(path: &Path) -> Result<Option<Body>, SeatFileError> {
    let unreadable = |e: io::Error| SeatFileError::Unreadable(e.kind());
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(unreadable(e)),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(SeatFileError::Damaged);
    }
    decode(&bytes).map(Some)
}

/// Recovery, import and restore all require an intact history for this world.
/// Returns it with its newest generation, whichever atlas is on disk.
fn validated(body: Body, seed: u64, seats: usize) -> Result<(Body, u64), SeatFileError> {
    // An atlas never changes its seed or its seat count.
    if body.seed != seed || body.checkpoints.iter().any(|c| c.seats.len() != seats) {
        return Err(SeatFileError::OtherWorld);
    }
    let newest = body.checkpoints.first().ok_or(SeatFileError::Damaged)?;
    let newest = newest.generation;
    Ok((body, newest))
}

/// An atlas file prepared offline, and the seat file that goes with it.
struct Offline {
    bytes: Vec<u8>,
    seed: u64,
    seats: usize,
    path: PathBuf,
}

impl Offline {
    fn open(save: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let bytes = fs::read(save)?;
        let atlas = elnath_sim::Atlas::restore(elnath_worldgen::generate, &bytes)?;
        Ok(Self {
            bytes,
            seed: atlas.seed(),
            seats: atlas.actors(),
            path: seat_path(save),
        })
    }

    fn stored(&self) -> Result<Option<(Body, u64)>, String> {
        read(&self.path)
            .and_then(|body| {
                body.map(|body| validated(body, self.seed, self.seats))
                    .transpose()
            })
            .map_err(|error| error.to_string())
    }

    /// Replace the seat file with one checkpoint for the atlas, which stays as it is.
    fn write(
        self,
        world_id: WorldInstanceId,
        newest: u64,
        numbers: Vec<SeatNumbers>,
    ) -> io::Result<WorldRevision> {
        let mut file = SeatFile {
            path: self.path,
            seed: self.seed,
            world_id,
            newest,
            committed: None,
        };
        file.commit(&self.bytes, numbers, || Ok(()))
            .map_err(|error| match error {
                ReplaceError::BeforeCommit(e) | ReplaceError::CommittedButNotSynced(e) => e,
            })?;
        Ok(file.revision())
    }
}

impl super::ZoneSave {
    /// The world in this save and its last committed generation.
    pub fn revision(&self) -> WorldRevision {
        self.file.revision()
    }

    /// Refuse a save of another world, or one older than the operator expects.
    /// Call it before serving. Nothing has been written yet.
    pub fn check_fence(&self, fence: WorldFence) -> Result<(), String> {
        let held = self.revision();
        fence.check(held).map_err(|_| {
            let world = if fence.world_id.is_unbound() {
                String::new()
            } else {
                format!("world {} ", fence.world_id)
            };
            format!(
                "The save {} holds {held}, but {world}generation {} or later is required",
                self.path.display(),
                fence.min_generation
            )
        })
    }

    /// Accept a save restored from a backup, offline. Its later history is lost,
    /// so it becomes a new world at generation 1: clients and operators that
    /// name the old world are refused. The atlas must match a checkpoint in the
    /// seat file restored with it, whose numbers are kept. The atlas bytes stay
    /// untouched, and so does the seat file on any error.
    pub fn restore_backup(path: &Path) -> Result<WorldRevision, Box<dyn std::error::Error>> {
        let save = Offline::open(path)?;
        let (body, _) = save
            .stored()?
            .ok_or_else(|| SeatFileError::Missing.to_string())?;
        let hash = file_hash(&save.bytes);
        let matched = body.checkpoints.into_iter().find(|c| c.atlas == hash);
        let matched = matched.ok_or_else(|| SeatFileError::GenerationMismatch.to_string())?;
        let mut world_id = WorldInstanceId::fresh()?;
        while world_id == body.world_id {
            world_id = WorldInstanceId::fresh()?;
        }
        Ok(save.write(world_id, 0, matched.seats)?)
    }

    /// Prepare a solo or legacy atlas offline before calling `load_zone`.
    /// Keep a matching history or carry the newest numbers across solo play.
    /// Only a missing file starts at zero, so restore lost server files instead.
    /// The atlas bytes and any damaged or foreign seat file stay untouched.
    ///
    /// The world keeps its ID and moves to the next generation, because solo
    /// play continued it. An older atlas looks the same as solo progress here,
    /// so use [`Self::restore_backup`] for backups.
    pub fn import_solo(path: &Path) -> Result<WorldRevision, Box<dyn std::error::Error>> {
        let save = Offline::open(path)?;
        let (world_id, newest, numbers) = match save.stored()? {
            None => {
                let numbers = vec![SeatNumbers::default(); save.seats];
                (WorldInstanceId::fresh()?, 0, numbers)
            }
            Some((mut body, newest)) => {
                let world_id = body.world_id;
                let hash = file_hash(&save.bytes);
                if let Some(held) = body.checkpoints.iter().find(|c| c.atlas == hash) {
                    let generation = held.generation;
                    return Ok(WorldRevision {
                        world_id,
                        generation,
                    });
                }
                // Solo play cannot consume a submission number. Keep both
                // counters so a retry from before the import is still stale.
                (world_id, newest, body.checkpoints.swap_remove(0).seats)
            }
        };
        Ok(save.write(world_id, newest, numbers)?)
    }
}

fn seat_path(save: &Path) -> PathBuf {
    let mut path = OsString::from(save);
    path.push(".seats");
    PathBuf::from(path)
}

/// Local links have no distinct socket addresses. A saved zone keeps its
/// identity across server restarts at the same path.
pub(crate) fn local_zone_path(world: &bevy_ecs::world::World) -> Option<PathBuf> {
    let saves = world.get_resource::<super::Saves>()?;
    Some(saves.seats.as_ref()?.path.clone())
}

/// What the last durable checkpoint of a saved zone holds. None without a save.
pub(crate) fn saved_revision(world: &bevy_ecs::world::World) -> Option<WorldRevision> {
    let saves = world.get_resource::<super::Saves>()?;
    Some(saves.seats.as_ref()?.revision())
}

/// The seat number file of one save, and what the atlas file on disk goes with.
#[derive(Debug)]
pub(super) struct SeatFile {
    path: PathBuf,
    seed: u64,
    world_id: WorldInstanceId,
    /// Newest generation ever tried, so that a failed commit's is not reused.
    newest: u64,
    /// None while there is no atlas file.
    committed: Option<Checkpoint>,
}

impl SeatFile {
    /// Read the numbers for the atlas file `atlas`, or for a new world. Damage
    /// is an error in both cases, and the file is left as it is. So is a file
    /// from another world beside an atlas. Without an atlas the world is new and
    /// gets its own ID, whatever a lost one left in the file.
    pub fn open(
        save: &Path,
        atlas: Option<&[u8]>,
        seed: u64,
        seats: usize,
    ) -> Result<(Self, Vec<SeatNumbers>), SeatFileError> {
        let path = seat_path(save);
        let stored = read(&path)?;
        let Some(bytes) = atlas else {
            let world_id =
                WorldInstanceId::fresh().map_err(|error| SeatFileError::NoWorldId(error.kind()))?;
            let file = Self {
                path,
                seed,
                world_id,
                newest: 0,
                committed: None,
            };
            return Ok((file, vec![SeatNumbers::default(); seats]));
        };
        let (body, newest) = validated(stored.ok_or(SeatFileError::Missing)?, seed, seats)?;
        let hash = file_hash(bytes);
        let mut checkpoints = body.checkpoints.into_iter();
        let committed = checkpoints
            .find(|c| c.atlas == hash)
            .ok_or(SeatFileError::GenerationMismatch)?;
        let numbers = committed.seats.clone();
        let file = Self {
            path,
            seed,
            world_id: body.world_id,
            newest,
            committed: Some(committed),
        };
        Ok((file, numbers))
    }

    /// The world and the generation of the atlas on disk.
    pub fn revision(&self) -> WorldRevision {
        WorldRevision {
            world_id: self.world_id,
            generation: self.committed.as_ref().map_or(0, |c| c.generation),
        }
    }

    /// Store `seats` for `atlas`, then let `write_atlas` replace the atlas file.
    pub fn commit(
        &mut self,
        atlas: &[u8],
        seats: Vec<SeatNumbers>,
        write_atlas: impl FnOnce() -> Result<(), ReplaceError>,
    ) -> Result<(), ReplaceError> {
        let generation = self.newest.checked_add(1);
        let generation =
            generation.ok_or_else(|| io::Error::other("no world generation is left"))?;
        let next = Checkpoint {
            atlas: file_hash(atlas),
            generation,
            seats,
        };
        let checkpoints = std::iter::once(next.clone())
            .chain(self.committed.clone())
            .collect();
        let bytes = encode(&Body {
            schema: SCHEMA,
            seed: self.seed,
            world_id: self.world_id,
            checkpoints,
        })
        .map_err(io::Error::from)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(io::Error::other("too many seats for the seat number file").into());
        }
        self.newest = generation;
        // Until the atlas follows, even a replaced seat file has saved nothing.
        replace(&self.path, save_temp_name, |file| file.write_all(&bytes)).map_err(|error| {
            match error {
                ReplaceError::BeforeCommit(e) | ReplaceError::CommittedButNotSynced(e) => {
                    ReplaceError::BeforeCommit(e)
                }
            }
        })?;
        let result = write_atlas();
        if !matches!(result, Err(ReplaceError::BeforeCommit(_))) {
            self.committed = Some(next);
        }
        result
    }
}

fn file_hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: u64 = 8;

    fn numbers(seq: u32) -> Vec<SeatNumbers> {
        vec![SeatNumbers { seq, started: seq }, SeatNumbers::default()]
    }

    /// An empty directory, and a save path in it that no test has written.
    fn scratch(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("elnath-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let save = dir.join("zone.save");
        (dir, save)
    }

    fn restored(save: &Path, atlas: Option<&[u8]>, seats: usize) -> Vec<SeatNumbers> {
        SeatFile::open(save, atlas, SEED, seats).unwrap().1
    }

    #[test]
    fn numbers_follow_the_atlas_that_a_crash_leaves_behind() {
        let (dir, save) = scratch("seat-commit");
        let write = |bytes: &'static [u8]| {
            let save = &save;
            move || replace(save, save_temp_name, |file| file.write_all(bytes))
        };
        let crash = || Err(io::Error::other("crash").into());

        // A crash before the first atlas leaves a new world.
        let (mut file, fresh) = SeatFile::open(&save, None, SEED, 2).unwrap();
        assert_eq!(fresh, numbers(0));
        file.commit(b"one", numbers(1), crash).unwrap_err();
        assert_eq!(restored(&save, None, 2), numbers(0));

        file.commit(b"one", numbers(1), write(b"one")).unwrap();
        // Repeated failures must not push out the numbers of the saved atlas.
        for (bytes, seq) in [(b"two", 2), (b"six", 6)] {
            file.commit(bytes, numbers(seq), crash).unwrap_err();
            assert_eq!(restored(&save, Some(b"one"), 2), numbers(1));
            // The same file also serves the atlas, had its rename landed.
            assert_eq!(restored(&save, Some(bytes), 2), numbers(seq));
        }
        // A rename whose directory sync failed has still replaced the atlas.
        file.commit(b"two", numbers(7), || {
            Err(ReplaceError::CommittedButNotSynced(io::Error::other(
                "sync",
            )))
        })
        .unwrap_err();
        file.commit(b"ten", numbers(9), crash).unwrap_err();
        assert_eq!(restored(&save, Some(b"two"), 2), numbers(7));

        // Neither an older backup nor a newer atlas may borrow these numbers.
        let good = fs::read(&file.path).unwrap();
        for bytes in [b"one".as_slice(), b"eleven"] {
            let error = SeatFile::open(&save, Some(bytes), SEED, 2).unwrap_err();
            assert_eq!(error, SeatFileError::GenerationMismatch);
            assert_eq!(fs::read(&file.path).unwrap(), good);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn solo_import_keeps_the_newest_counters_for_all_seats_and_refuses_invalid_history() {
        let (dir, save) = scratch("seat-import");
        let atlas = crate::load_atlas(None, SEED, 2).unwrap().save().unwrap();
        fs::write(&save, &atlas).unwrap();
        let (mut file, _) = SeatFile::open(&save, None, SEED, 2).unwrap();
        let latest = vec![
            SeatNumbers { seq: 5, started: 5 },
            SeatNumbers { seq: 9, started: 8 },
        ];
        file.commit(b"old", numbers(4), || Ok(())).unwrap();
        file.commit(b"latest", latest.clone(), || Ok(())).unwrap();
        crate::ZoneSave::import_solo(&save).unwrap();
        assert_eq!(restored(&save, Some(&atlas), 2), latest);

        file.seed = SEED + 1;
        file.commit(b"foreign", numbers(6), || Ok(())).unwrap();
        for bad in [fs::read(&file.path).unwrap(), b"damaged".to_vec()] {
            fs::write(&file.path, &bad).unwrap();
            assert!(crate::ZoneSave::import_solo(&save).is_err());
            assert_eq!(fs::read(&file.path).unwrap(), bad);
            assert_eq!(fs::read(&save).unwrap(), atlas);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn generations_count_commits_and_are_never_reused() {
        let (dir, save) = scratch("seat-generation");
        let crash = || Err(io::Error::other("crash").into());
        let open = |atlas| SeatFile::open(&save, atlas, SEED, 2).unwrap().0;
        let mut file = open(None);
        let world = file.world_id;
        assert!(!world.is_unbound());
        assert_eq!(file.revision().generation, 0);
        for (atlas, generation) in [(b"one", 1), (b"two", 2)] {
            file.commit(atlas, numbers(1), || Ok(())).unwrap();
            assert_eq!(file.revision().generation, generation);
        }
        // The crash wrote generation 3 for an atlas that never landed.
        file.commit(b"six", numbers(6), crash).unwrap_err();
        assert_eq!(file.revision().generation, 2);
        let mut file = open(Some(b"two"));
        let held = WorldRevision {
            world_id: world,
            generation: 2,
        };
        assert_eq!(file.revision(), held);
        file.commit(b"ten", numbers(9), || Ok(())).unwrap();
        assert_eq!(file.revision().generation, 4);
        assert_eq!(open(Some(b"ten")).revision(), file.revision());

        // The last number is refused before either file is touched.
        let good = fs::read(&file.path).unwrap();
        file.newest = u64::MAX;
        file.commit(b"end", numbers(9), || panic!("must not write"))
            .unwrap_err();
        assert_eq!(fs::read(&file.path).unwrap(), good);
        // A lost atlas starts another world, not a new life of this one.
        let fresh = open(None).revision();
        assert_eq!(fresh.generation, 0);
        assert_ne!(fresh.world_id, world);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_schema_1_file_is_read_unchanged_and_upgraded_by_the_first_commit() {
        let (dir, save) = scratch("seat-upgrade");
        let old = |atlas: &[u8], seq| CheckpointV1 {
            atlas: file_hash(atlas),
            seats: numbers(seq),
        };
        let body = BodyV1 {
            schema: 1,
            seed: SEED,
            checkpoints: vec![old(b"two", 2), old(b"one", 1)],
        };
        let shipped = seal(&body, 0).unwrap().1;
        let path = seat_path(&save);
        fs::write(&path, &shipped).unwrap();
        let open = |atlas| SeatFile::open(&save, Some(atlas), SEED, 2).unwrap();
        let world = open(b"two").0.world_id;
        assert!(!world.is_unbound());
        for (atlas, seq) in [(b"two", 2), (b"one", 1), (b"two", 2)] {
            let (file, seats) = open(atlas);
            assert_eq!(seats, numbers(seq));
            // The older checkpoint is the older generation.
            assert_eq!(file.revision().generation, u64::from(seq));
            assert_eq!(file.world_id, world);
            assert_eq!(fs::read(&path).unwrap(), shipped);
        }
        let (mut file, _) = open(b"one");
        file.commit(b"ten", numbers(9), || Ok(())).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(&format!(
            "{{\"schema\":2,\"seed\":{SEED},\"world_id\":\"{world}\","
        )));
        let (file, seats) = open(b"ten");
        assert_eq!((file.world_id, file.revision().generation), (world, 3));
        assert_eq!(seats, numbers(9));
        assert_eq!(open(b"one").0.revision().generation, 1);

        // The old schema keeps its tamper check, and another file another name.
        let tampered = String::from_utf8(shipped).unwrap().replace(":2,", ":3,");
        fs::write(&path, tampered).unwrap();
        let error = SeatFile::open(&save, Some(b"two"), SEED, 2).unwrap_err();
        assert_eq!(error, SeatFileError::Damaged);
        let other = seal(
            &BodyV1 {
                checkpoints: vec![old(b"two", 3)],
                ..body
            },
            0,
        );
        fs::write(&path, other.unwrap().1).unwrap();
        assert_ne!(open(b"two").0.world_id, world);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_backup_is_fenced_until_it_is_restored_as_a_new_world() {
        let (dir, save) = scratch("seat-backup");
        let mut atlas = crate::load_atlas(None, SEED, 2).unwrap();
        let old = atlas.save().unwrap();
        atlas.step(&[elnath_sim::RegionIntent::Gather; 2]).unwrap();
        let new = atlas.save().unwrap();
        let path = seat_path(&save);
        let write = |bytes: &[u8]| {
            let (save, bytes) = (save.clone(), bytes.to_vec());
            move || Ok(fs::write(save, bytes)?)
        };
        let (mut file, _) = SeatFile::open(&save, None, SEED, 2).unwrap();
        file.commit(&old, numbers(4), write(&old)).unwrap();
        let backup = fs::read(&path).unwrap();
        file.commit(&new, numbers(6), write(&new)).unwrap();
        file.commit(&new, numbers(7), write(&new)).unwrap();
        let latest = file.revision();
        let load = || crate::load_zone(&save, SEED, 2).unwrap().1;
        assert_eq!(load().revision(), latest);
        load().check_fence(WorldFence::at_least(latest)).unwrap();

        // The atlas alone matches no checkpoint. Neither command changes that file.
        fs::write(&save, &old).unwrap();
        let good = fs::read(&path).unwrap();
        let error = crate::ZoneSave::restore_backup(&save).unwrap_err();
        assert!(error.to_string().contains("no checkpoint matching"));
        assert_eq!(fs::read(&path).unwrap(), good);
        // The pair loads, but it is older than its operator and clients know.
        fs::write(&path, &backup).unwrap();
        let stale = load();
        assert_eq!(stale.revision().world_id, latest.world_id);
        let error = stale.check_fence(WorldFence::at_least(latest)).unwrap_err();
        assert!(error.contains("generation 1, but") && error.contains("generation 3 or later"));
        stale.check_fence(WorldFence::default()).unwrap();

        let restored = crate::ZoneSave::restore_backup(&save).unwrap();
        assert_ne!(restored.world_id, latest.world_id);
        assert!(!restored.world_id.is_unbound());
        assert_eq!(restored.generation, 1);
        assert_eq!(fs::read(&save).unwrap(), old);
        let zone = load();
        assert_eq!(zone.revision(), restored);
        assert_eq!(zone.numbers, numbers(4));
        zone.check_fence(WorldFence::at_least(restored)).unwrap();
        for min_generation in [0, 1] {
            let error = zone.check_fence(WorldFence {
                world_id: latest.world_id,
                min_generation,
            });
            assert!(error.unwrap_err().contains(&latest.world_id.to_string()));
        }
        // Solo play and an import keep the new name.
        fs::write(&save, &new).unwrap();
        let imported = crate::ZoneSave::import_solo(&save).unwrap();
        assert_eq!(imported.world_id, restored.world_id);
        assert_eq!(imported.generation, 2);
        assert_eq!(load().numbers, numbers(4));
        // Importing a matching pair writes nothing and reports the same world.
        assert_eq!(crate::ZoneSave::import_solo(&save).unwrap(), imported);

        // Without an intact seat file there is no history to restore.
        fs::write(&path, b"damaged").unwrap();
        assert!(crate::ZoneSave::restore_backup(&save).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"damaged");
        fs::remove_file(&path).unwrap();
        assert!(crate::ZoneSave::restore_backup(&save).is_err());
        assert!(!path.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_from_another_world_is_refused_and_kept() {
        let (dir, save) = scratch("seat-world");
        let (mut file, _) = SeatFile::open(&save, None, SEED, 2).unwrap();
        file.commit(b"one", numbers(5), || Ok(())).unwrap();
        let good = fs::read(&file.path).unwrap();
        // With an atlas the file has never seen, and with its own.
        for atlas in [b"new", b"one"] {
            for (seed, seats) in [(SEED + 1, 2), (SEED, 1), (SEED, 3), (SEED + 1, 1)] {
                let error = SeatFile::open(&save, Some(atlas), seed, seats).unwrap_err();
                assert_eq!(error, SeatFileError::OtherWorld);
                assert!(error.to_string().ends_with("belongs to another world"));
                assert_eq!(fs::read(&file.path).unwrap(), good);
            }
        }
        assert_eq!(restored(&save, Some(b"one"), 2), numbers(5));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn every_file_that_is_written_can_be_read() {
        let (dir, save) = scratch("seat-size");
        let full = |seats| {
            let most = SeatNumbers {
                seq: u32::MAX,
                started: u32::MAX,
            };
            vec![most; seats]
        };
        // The largest file that `u16` slots allow: two checkpoints of them.
        let seats = usize::from(u16::MAX) + 1;
        let (mut file, _) = SeatFile::open(&save, None, u64::MAX, seats).unwrap();
        for atlas in [b"one", b"two"] {
            file.commit(atlas, full(seats), || Ok(())).unwrap();
        }
        let (_, read) = SeatFile::open(&save, Some(b"one"), u64::MAX, seats).unwrap();
        assert!(read == full(seats));

        // A larger one is refused before either file is touched.
        let good = fs::read(&file.path).unwrap();
        let error = file
            .commit(b"big", full(4 * seats), || panic!("must not write"))
            .unwrap_err();
        assert!(matches!(error, ReplaceError::BeforeCommit(_)));
        assert!(fs::read(&file.path).unwrap() == good);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_and_damaged_files_are_refused_on_recovery() {
        let (dir, save) = scratch("seat-damage");
        assert_eq!(
            SeatFile::open(&save, Some(b"legacy"), SEED, 2).unwrap_err(),
            SeatFileError::Missing
        );
        let (mut file, _) = SeatFile::open(&save, None, SEED, 2).unwrap();
        file.commit(b"legacy", numbers(0), || Ok(())).unwrap();
        file.commit(b"now", numbers(41), || Ok(())).unwrap();
        // The save from before the file existed is still covered.
        assert_eq!(restored(&save, Some(b"legacy"), 2), numbers(0));

        let good = fs::read(&file.path).unwrap();
        let text = String::from_utf8(good.clone()).unwrap();
        let body = |schema, checkpoints| {
            encode(&Body {
                schema,
                seed: SEED,
                world_id: WorldInstanceId::from_bytes([1; 16]),
                checkpoints,
            })
            .unwrap()
        };
        let at = |generation, seats| Checkpoint {
            atlas: file_hash(b"now"),
            generation,
            seats,
        };
        let own = |seats| vec![at(1, seats)];
        let unnamed = encode(&Body {
            schema: SCHEMA,
            seed: SEED,
            world_id: WorldInstanceId::UNBOUND,
            checkpoints: own(numbers(3)),
        });
        for (bad, reason) in [
            (Vec::new(), "is damaged"),
            (b"leak".to_vec(), "is damaged"),
            (good[..good.len() / 2].to_vec(), "is damaged"),
            (text.replace("41", "40").into_bytes(), "is damaged"),
            (
                text.replace("\"schema\"", "\"leak\":1,\"schema\"")
                    .into_bytes(),
                "is damaged",
            ),
            (format!("{text}\n").into_bytes(), "is damaged"),
            (body(SCHEMA, Vec::new()), "is damaged"),
            (unnamed.unwrap(), "is damaged"),
            (body(SCHEMA, vec![at(0, numbers(3))]), "is damaged"),
            (
                body(SCHEMA, vec![at(4, numbers(3)), at(4, numbers(3))]),
                "is damaged",
            ),
            (
                body(SCHEMA, vec![at(4, numbers(3)), at(5, numbers(3))]),
                "is damaged",
            ),
            (vec![b' '; MAX_BYTES as usize + 1], "is damaged"),
            (body(SCHEMA + 1, own(numbers(3))), "unsupported schema"),
            (body(0, own(numbers(3))), "unsupported schema"),
        ] {
            fs::write(&file.path, &bad).unwrap();
            let error = SeatFile::open(&save, Some(b"now"), SEED, 2).unwrap_err();
            assert!(error.to_string().ends_with(reason), "{error}");
            assert!(!error.to_string().contains("leak"));
            assert_eq!(fs::read(&file.path).unwrap(), bad);
        }
        // Damage is not mistaken for a new world either.
        fs::write(&file.path, b"leak").unwrap();
        assert!(SeatFile::open(&save, None, SEED, 2).is_err());
        // Something unreadable at that path is refused, not replaced.
        fs::remove_file(&file.path).unwrap();
        fs::create_dir(&file.path).unwrap();
        assert!(SeatFile::open(&save, Some(b"now"), SEED, 2).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
