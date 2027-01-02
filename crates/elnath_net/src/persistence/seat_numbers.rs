//! World identity and seat submission numbers beside an atlas save, in `<save>.seats`. The atlas
//! format does not change, and solo play neither reads nor writes this file.
//!
//! Two files cannot be renamed as one. This one is replaced first and holds the
//! numbers for the atlas about to be written and for the one it replaces, each
//! under the BLAKE3 of that atlas file. The atlas rename commits a changed
//! atlas. A pending mark fences the previous pair until explicit recovery.
//!
//! The file also names the world and counts its commits. A copy restored from a
//! backup therefore shows an older generation than its clients and operator
//! have seen, and [`WorldFence`] refuses it. `--restore-backup` accepts the
//! loss by giving that copy a new name.
//!
//! A seat claimed by name also keeps its owner here, so an open token cannot
//! take that player's saved actor after a restart.
use super::{ReplaceError, generation_mark::GenerationMark, replace, save_temp_name};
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
/// that many named seats fit.
const MAX_BYTES: u64 = 12 << 20;
/// Upper bound on one encoded seat with its comma: both counters and an owner
/// at their widest.
const SEAT_BYTES: usize = 77;

/// What a seat still knows after its link and hold are gone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SeatNumbers {
    pub seq: u32,
    pub started: u32,
    /// Netcode client id of the peer that claimed this seat by name. None for a
    /// free seat, an open claim, and every file from before this field. It is
    /// left out when None, because [`unseal`] compares the encoding byte for
    /// byte and those files must still match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub named_owner: Option<u64>,
}

/// One entry per seat, for the atlas file with this BLAKE3.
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
    /// Read from schema 1, from before generations and their mark existed.
    #[serde(skip)]
    legacy: bool,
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
            legacy: true,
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
    MarkUnreadable(io::ErrorKind),
    MarkDamaged,
    PendingWithoutAtlas,
    PendingMismatch,
    /// The pair is older than a commit already made at this path.
    RolledBack {
        held: u64,
        newest: u64,
    },
}

impl fmt::Display for SeatFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoWorldId(kind) => {
                return write!(f, "No random world ID for a new world: {kind}");
            }
            Self::MarkUnreadable(kind) => {
                return write!(
                    f,
                    "The generation mark beside the save cannot be read: {kind}"
                );
            }
            Self::PendingWithoutAtlas => {
                return f.write_str(
                    "A checkpoint is pending, but the atlas is missing. Preserve .mark and .seats. \
                     Either recover the matching atlas or use a fresh save path. Remove unused \
                     companion files only if this world was never saved",
                );
            }
            Self::PendingMismatch => {
                return f.write_str(
                    "The pending generation mark does not match the save. Recover the matching \
                     files or accept a valid backup offline with --restore-backup",
                );
            }
            Self::MarkDamaged => {
                return f.write_str(
                    "The generation mark beside the save is damaged. Remove it and start once \
                     with --min-generation, or accept a backup with --restore-backup",
                );
            }
            Self::RolledBack { held, newest } => {
                return write!(
                    f,
                    "The save is at generation {held}, but generation {newest} of the same world \
                     was committed here. Put the newer files back, or accept the loss offline \
                     with elnath_server --restore-backup --save <path>"
                );
            }
            _ => f.write_str("The seat number file beside the save ")?,
        }
        match self {
            Self::Unreadable(kind) => write!(f, "cannot be read: {kind}"),
            Self::Damaged => f.write_str("is damaged"),
            Self::Unsupported => f.write_str("has an unsupported schema"),
            Self::OtherWorld => f.write_str("belongs to another world"),
            Self::NoWorldId(_)
            | Self::MarkUnreadable(_)
            | Self::PendingWithoutAtlas
            | Self::PendingMismatch
            | Self::MarkDamaged
            | Self::RolledBack { .. } => Ok(()),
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
    // The header takes under 256 bytes and the rest of a checkpoint under 140.
    let seats: usize = body.checkpoints.iter().map(|c| c.seats.len()).sum();
    Ok(seal(
        body,
        256 + 140 * body.checkpoints.len() + SEAT_BYTES * seats,
    )?
    .1)
}

/// Encoding again covers the digest and anything the parser would ignore.
pub(super) fn unseal<T: Serialize + DeserializeOwned>(bytes: &[u8]) -> Result<T, SeatFileError> {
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

/// Replace the seat file at a path with these bytes.
type ReplaceSeats = fn(&Path, &[u8]) -> Result<(), ReplaceError>;

enum CommitKind {
    Server,
    RestoreBackup,
    ImportSolo,
}

fn replace_seats(path: &Path, bytes: &[u8]) -> Result<(), ReplaceError> {
    replace(path, save_temp_name, |file| file.write_all(bytes))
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
        let bytes = super::read_atlas_file(save)?;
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

    /// Replace the seat file with one checkpoint for the atlas, which stays as
    /// it is. That rename is the commit, so a failure after it says so.
    fn write(
        self,
        kind: CommitKind,
        mark: Option<GenerationMark>,
        world_id: WorldInstanceId,
        newest: u64,
        numbers: Vec<SeatNumbers>,
        replace_seats: ReplaceSeats,
    ) -> io::Result<WorldRevision> {
        let mut file = SeatFile {
            path: self.path,
            seed: self.seed,
            world_id,
            newest,
            committed: Some(Checkpoint {
                atlas: file_hash(&self.bytes),
                generation: newest,
                seats: numbers.clone(),
            }),
            synced: false,
            mark,
            unmarked: false,
        };
        let result = file.commit_with(kind, &self.bytes, numbers, replace_seats, || Ok(()));
        let revision = file.revision();
        match result {
            Ok(()) => Ok(revision),
            Err(ReplaceError::BeforeCommit(e)) => Err(e),
            Err(ReplaceError::CommittedButNotSynced(e)) => Err(io::Error::new(
                e.kind(),
                format!("The save is now {revision}, but the commit did not finish: {e}"),
            )),
        }
    }
}

impl super::ZoneSave {
    /// The world in this save and its last committed generation.
    pub fn revision(&self) -> WorldRevision {
        self.file.revision()
    }

    /// Refuse a save of another world, or one older than the operator expects.
    /// `load_zone` has already refused one older than its `<save>.mark`. Without
    /// a mark for this world the copy's age is unknown, so the operator must
    /// name a generation. Both zone loaders enforce this before returning.
    pub fn check_fence(&self, fence: WorldFence) -> Result<(), String> {
        let held = self.revision();
        if self.file.unmarked && fence.min_generation == 0 {
            return Err(format!(
                "The save {} holds {held}, but no generation mark beside it shows whether that is \
                 the newest. Start once with --min-generation, or accept a backup offline with \
                 elnath_server --restore-backup --save <path>",
                self.path.display()
            ));
        }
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

    /// Finish only after the atlas, seat checkpoint and operator fence agree.
    pub(super) fn finish_pending(&mut self) -> io::Result<()> {
        let held = self.revision();
        if let Some(mark) = &mut self.file.mark
            && mark.is_pending()
        {
            mark.raise(held)?;
        }
        Ok(())
    }

    /// Accept a save restored from a backup, offline. Its later history is lost,
    /// so it becomes a new world at generation 1: clients and operators that
    /// name the old world are refused. The atlas must match a checkpoint in the
    /// seat file restored with it, whose numbers are kept. The atlas bytes stay
    /// untouched. An error after replacement reports the resulting revision.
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
        // The old mark is what this accepts losing, so damage to it is no obstacle.
        let mark = GenerationMark::read(path).unwrap_or_else(|_| GenerationMark::absent(path));
        Ok(save.write(
            CommitKind::RestoreBackup,
            Some(mark),
            world_id,
            0,
            matched.seats,
            replace_seats,
        )?)
    }

    /// Prepare a solo or legacy atlas offline before calling `load_zone`.
    /// Keep a matching history or carry the newest numbers across solo play.
    /// Only a missing file starts at zero, so restore lost server files instead.
    /// The atlas bytes and any damaged or foreign seat file stay untouched.
    ///
    /// The world keeps its ID and moves to the next generation, because solo
    /// play continued it. An older atlas looks the same as solo progress here,
    /// so use [`Self::restore_backup`] for backups. A pair older than its mark is
    /// refused. A changed solo atlas needs its previous server mark before
    /// its existing schema 2 history can be advanced.
    pub fn import_solo(path: &Path) -> Result<WorldRevision, Box<dyn std::error::Error>> {
        Self::import_solo_with(path, replace_seats)
    }

    fn import_solo_with(
        path: &Path,
        replace_seats: ReplaceSeats,
    ) -> Result<WorldRevision, Box<dyn std::error::Error>> {
        let mut mark = GenerationMark::read(path).map_err(|error| error.to_string())?;
        let save = Offline::open(path)?;
        let hash = file_hash(&save.bytes);
        let pending = mark
            .pending_import(&hash)
            .map_err(|error| error.to_string())?;
        let (world_id, newest, numbers) = match save.stored()? {
            None => {
                let world_id = match pending {
                    None => WorldInstanceId::fresh()?,
                    Some(revision) if revision.generation == 1 => revision.world_id,
                    Some(_) => return Err(SeatFileError::PendingMismatch.to_string().into()),
                };
                let numbers = vec![SeatNumbers::default(); save.seats];
                (world_id, 0, numbers)
            }
            Some((mut body, newest)) => {
                let world_id = body.world_id;
                if let Some(matched) = body.checkpoints.iter().find(|c| c.atlas == hash) {
                    let held = WorldRevision {
                        world_id,
                        generation: matched.generation,
                    };
                    mark.reconcile(held, &hash)
                        .map_err(|error| error.to_string())?;
                    if mark.is_pending() {
                        mark.raise(held)?;
                    }
                    return Ok(held);
                }
                // Before the rename, only the immediately preceding history can
                // supply the counters for the pending import.
                if let Some(target) = pending {
                    if target.world_id != world_id
                        || Some(target.generation) != newest.checked_add(1)
                    {
                        return Err(SeatFileError::PendingMismatch.to_string().into());
                    }
                } else {
                    mark.check(WorldRevision {
                        world_id,
                        generation: newest,
                    })
                    .map_err(|error| error.to_string())?;
                }
                if unmarked(&mark, &body) {
                    return Err("Restore the matching generation mark before importing solo progress into an existing server history".into());
                }
                // Solo play cannot consume a submission number. Keep both
                // counters so a retry from before the import is still stale.
                (world_id, newest, body.checkpoints.swap_remove(0).seats)
            }
        };
        Ok(save.write(
            CommitKind::ImportSolo,
            Some(mark),
            world_id,
            newest,
            numbers,
            replace_seats,
        )?)
    }
}

/// True if nothing beside the save tells whether this pair is its newest.
/// Schema 1 is older than the mark, so there its absence says nothing.
fn unmarked(mark: &GenerationMark, body: &Body) -> bool {
    mark.newest(body.world_id).is_none() && !(body.legacy && mark.is_absent())
}

/// The file next to `save` with `suffix` added to its whole name.
pub(super) fn beside(save: &Path, suffix: &str) -> PathBuf {
    let mut path = OsString::from(save);
    path.push(suffix);
    PathBuf::from(path)
}

fn seat_path(save: &Path) -> PathBuf {
    beside(save, ".seats")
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
    /// False if the last commit landed but may not survive a power loss.
    synced: bool,
    /// Only the timing profile omits the mark for its unfenced baseline.
    mark: Option<GenerationMark>,
    /// Opened without a mark that names this world.
    unmarked: bool,
}

impl SeatFile {
    /// Read the numbers for the atlas file `atlas`, or for a new world. Damage
    /// is an error in both cases, and the file is left as it is. So is a file
    /// from another world beside an atlas. Without an atlas the world is new and
    /// gets its own ID, whatever a lost one left in the file.
    ///
    /// Read `mark` before `atlas`: then a commit in between cannot make a
    /// current pair look older than its mark.
    pub fn open(
        save: &Path,
        mark: GenerationMark,
        atlas: Option<&[u8]>,
        seed: u64,
        seats: usize,
    ) -> Result<(Self, Vec<SeatNumbers>), SeatFileError> {
        let path = seat_path(save);
        let stored = read(&path)?;
        let Some(bytes) = atlas else {
            if mark.is_pending() {
                return Err(SeatFileError::PendingWithoutAtlas);
            }
            let world_id =
                WorldInstanceId::fresh().map_err(|error| SeatFileError::NoWorldId(error.kind()))?;
            let file = Self {
                path,
                seed,
                world_id,
                newest: 0,
                committed: None,
                synced: true,
                mark: Some(mark),
                unmarked: false,
            };
            return Ok((file, vec![SeatNumbers::default(); seats]));
        };
        let (body, newest) = validated(stored.ok_or(SeatFileError::Missing)?, seed, seats)?;
        let hash = file_hash(bytes);
        let unmarked = unmarked(&mark, &body);
        let mut checkpoints = body.checkpoints.into_iter();
        let committed = checkpoints
            .find(|c| c.atlas == hash)
            .ok_or(SeatFileError::GenerationMismatch)?;
        mark.reconcile(
            WorldRevision {
                world_id: body.world_id,
                generation: committed.generation,
            },
            &hash,
        )?;
        let numbers = committed.seats.clone();
        let file = Self {
            path,
            seed,
            world_id: body.world_id,
            newest,
            committed: Some(committed),
            synced: true,
            mark: Some(mark),
            unmarked,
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
    ///
    /// An atlas that is already on disk is not written again. With the same
    /// numbers there is nothing to commit, so the generation stays. With other
    /// numbers the seat file's own rename is the commit point, and it lists that
    /// atlas once: two entries under one hash could not be told apart.
    pub fn commit(
        &mut self,
        atlas: &[u8],
        seats: Vec<SeatNumbers>,
        write_atlas: impl FnOnce() -> Result<(), ReplaceError>,
    ) -> Result<(), ReplaceError> {
        self.commit_with(CommitKind::Server, atlas, seats, replace_seats, write_atlas)
    }

    fn commit_with(
        &mut self,
        kind: CommitKind,
        atlas: &[u8],
        seats: Vec<SeatNumbers>,
        replace_seats: ReplaceSeats,
        write_atlas: impl FnOnce() -> Result<(), ReplaceError>,
    ) -> Result<(), ReplaceError> {
        let hash = file_hash(atlas);
        let on_disk = self.committed.as_ref().filter(|c| c.atlas == hash);
        if self.synced && on_disk.is_some_and(|c| c.seats == seats) {
            return self.raise_mark();
        }
        let on_disk = on_disk.is_some();
        let generation = self.newest.checked_add(1);
        let generation =
            generation.ok_or_else(|| io::Error::other("no world generation is left"))?;
        let next = Checkpoint {
            atlas: hash,
            generation,
            seats,
        };
        let checkpoints = std::iter::once(next.clone())
            .chain(self.committed.clone().filter(|_| !on_disk))
            .collect();
        let bytes = encode(&Body {
            schema: SCHEMA,
            seed: self.seed,
            world_id: self.world_id,
            checkpoints,
            legacy: false,
        })
        .map_err(io::Error::from)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(io::Error::other("too many seats for the seat number file").into());
        }
        if let Some(mark) = &mut self.mark {
            mark.prepare(
                WorldRevision {
                    world_id: self.world_id,
                    generation,
                },
                &next.atlas,
                matches!(kind, CommitKind::ImportSolo),
            )?;
        }
        self.newest = generation;
        let replaced = replace_seats(&self.path, &bytes);
        let result = if on_disk {
            replaced
        } else {
            // Until the atlas follows, even a replaced seat file has saved nothing.
            replaced.map_err(|error| match error {
                ReplaceError::BeforeCommit(e) | ReplaceError::CommittedButNotSynced(e) => {
                    ReplaceError::BeforeCommit(e)
                }
            })?;
            write_atlas()
        };
        if matches!(result, Err(ReplaceError::BeforeCommit(_))) {
            return result;
        }
        self.committed = Some(next);
        self.synced = result.is_ok();
        // A failed directory sync leaves the intent for recovery.
        result?;
        self.raise_mark()
    }

    fn raise_mark(&mut self) -> Result<(), ReplaceError> {
        let held = self.revision();
        let Some(mark) = &mut self.mark else {
            return Ok(());
        };
        mark.raise(held).map_err(|e| {
            let text = format!("the generation mark was not written: {e}");
            ReplaceError::CommittedButNotSynced(io::Error::new(e.kind(), text))
        })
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
        let first = SeatNumbers {
            seq,
            started: seq,
            named_owner: None,
        };
        vec![first, SeatNumbers::default()]
    }

    /// An empty directory, and a save path in it that no test has written.
    fn scratch(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("elnath-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let save = dir.join("zone.save");
        (dir, save)
    }

    fn open_at(
        save: &Path,
        atlas: Option<&[u8]>,
        seed: u64,
        seats: usize,
    ) -> Result<(SeatFile, Vec<SeatNumbers>), SeatFileError> {
        SeatFile::open(save, GenerationMark::read(save)?, atlas, seed, seats)
    }

    fn restored(save: &Path, atlas: Option<&[u8]>, seats: usize) -> Vec<SeatNumbers> {
        open_at(save, atlas, SEED, seats).unwrap().1
    }

    #[test]
    fn numbers_follow_the_atlas_that_a_crash_leaves_behind() {
        let (dir, save) = scratch("seat-commit");
        let write = |bytes: &'static [u8]| {
            let save = &save;
            move || replace(save, save_temp_name, |file| file.write_all(bytes))
        };
        let crash = || Err(io::Error::other("crash").into());

        // Even an interrupted first commit must not silently start over.
        let (mut file, fresh) = open_at(&save, None, SEED, 2).unwrap();
        assert_eq!(fresh, numbers(0));
        file.commit(b"one", numbers(1), crash).unwrap_err();
        let error = open_at(&save, None, SEED, 2).unwrap_err().to_string();
        assert!(error.contains("fresh save path") && !error.contains("--restore-backup"));

        file.commit(b"one", numbers(1), write(b"one")).unwrap();
        // Repeated failures must not push out the numbers of the saved atlas.
        for (bytes, seq) in [(b"two", 2), (b"six", 6)] {
            file.commit(bytes, numbers(seq), crash).unwrap_err();
            assert_eq!(
                open_at(&save, Some(b"one"), SEED, 2).unwrap_err(),
                SeatFileError::PendingMismatch
            );
            let stored = read(&file.path).unwrap().unwrap();
            assert_eq!(stored.checkpoints[1].seats, numbers(1));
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
        let stored = read(&file.path).unwrap().unwrap();
        assert_eq!(stored.checkpoints[1].atlas, file_hash(b"two"));
        assert_eq!(stored.checkpoints[1].seats, numbers(7));

        // Neither an older backup nor a newer atlas may borrow these numbers.
        let good = fs::read(&file.path).unwrap();
        for bytes in [b"one".as_slice(), b"eleven"] {
            let error = open_at(&save, Some(bytes), SEED, 2).unwrap_err();
            assert_eq!(error, SeatFileError::GenerationMismatch);
            assert_eq!(fs::read(&file.path).unwrap(), good);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_atlas_during_a_later_checkpoint_preserves_recovery_history() {
        let (dir, save) = scratch("missing-pending-atlas");
        let (mut file, _) = open_at(&save, None, SEED, 2).unwrap();
        let mut atlas = crate::load_atlas(None, SEED, 2).unwrap();
        let first = atlas.save().unwrap();
        file.commit(&first, numbers(1), || Ok(fs::write(&save, &first)?))
            .unwrap();

        atlas.step(&[elnath_sim::RegionIntent::Gather; 2]).unwrap();
        let next = atlas.save().unwrap();
        file.commit(&next, numbers(2), || {
            Err(io::Error::other("before atlas rename").into())
        })
        .unwrap_err();
        assert_eq!(file.newest, 2);
        assert!(GenerationMark::read(&save).unwrap().is_pending());
        fs::remove_file(&save).unwrap();
        let mark = beside(&save, ".mark");
        let pending = fs::read(&mark).unwrap();
        let seats = fs::read(&file.path).unwrap();

        let error = crate::load_zone(&save, SEED, 2).err().unwrap().to_string();
        assert!(error.contains("Preserve .mark and .seats"), "{error}");
        assert!(error.contains("recover the matching atlas"), "{error}");
        assert!(error.contains("fresh save path"), "{error}");
        assert!(
            error.contains("only if this world was never saved"),
            "{error}"
        );
        assert!(!save.exists());
        assert_eq!(fs::read(&mark).unwrap(), pending);
        assert_eq!(fs::read(&file.path).unwrap(), seats);

        fs::write(&save, next).unwrap();
        let recovered = crate::load_zone(&save, SEED, 2).unwrap().1;
        assert_eq!(recovered.revision().generation, 2);
        assert_eq!(recovered.numbers, numbers(2));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn solo_import_keeps_the_newest_counters_for_all_seats_and_refuses_invalid_history() {
        let (dir, save) = scratch("seat-import");
        let atlas = crate::load_atlas(None, SEED, 2).unwrap().save().unwrap();
        fs::write(&save, &atlas).unwrap();
        let (mut file, _) = open_at(&save, None, SEED, 2).unwrap();
        let latest = vec![
            SeatNumbers {
                seq: 5,
                started: 5,
                named_owner: Some(41),
            },
            SeatNumbers {
                seq: 9,
                started: 8,
                named_owner: None,
            },
        ];
        file.commit(b"old", numbers(4), || Ok(())).unwrap();
        file.commit(b"latest", latest.clone(), || Ok(())).unwrap();
        let mark = beside(&save, ".mark");
        let marked = fs::read(&mark).unwrap();
        let seats = fs::read(&file.path).unwrap();
        fs::remove_file(&mark).unwrap();
        assert!(crate::ZoneSave::import_solo(&save).is_err());
        assert_eq!(fs::read(&file.path).unwrap(), seats);
        fs::write(mark, marked).unwrap();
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

    fn fail_before_seats(_: &Path, _: &[u8]) -> Result<(), ReplaceError> {
        Err(io::Error::other("before seat rename").into())
    }

    fn interrupt_import(save: &Path, atlas: &[u8]) -> WorldRevision {
        fs::write(save, atlas).unwrap();
        let error = crate::ZoneSave::import_solo_with(save, fail_before_seats).unwrap_err();
        assert_eq!(error.to_string(), "before seat rename");
        assert!(crate::load_zone(save, SEED, 2).is_err());
        GenerationMark::read(save)
            .unwrap()
            .pending_import(&file_hash(atlas))
            .unwrap()
            .unwrap()
    }

    #[test]
    fn solo_import_retries_with_the_same_world_and_newest_counters() {
        let (dir, save) = scratch("retry-import");
        let (mut file, _) = open_at(&save, None, SEED, 2).unwrap();
        file.commit(b"old", numbers(3), || Ok(())).unwrap();
        let older = fs::read(&file.path).unwrap();
        file.commit(b"new", numbers(7), || Ok(())).unwrap();
        let latest = fs::read(&file.path).unwrap();
        let atlas = crate::load_atlas(None, SEED, 2).unwrap().save().unwrap();
        let target = interrupt_import(&save, &atlas);
        assert_eq!(target.world_id, file.world_id);
        assert_eq!(target.generation, file.newest + 1);
        assert_eq!(fs::read(&file.path).unwrap(), latest);

        // A gap, a missing history or a different world must not reset counters.
        fs::write(&file.path, older).unwrap();
        assert!(crate::ZoneSave::import_solo(&save).is_err());
        fs::remove_file(&file.path).unwrap();
        assert!(crate::ZoneSave::import_solo(&save).is_err());
        let mut foreign = decode(&latest).unwrap();
        foreign.world_id = WorldInstanceId::fresh().unwrap();
        fs::write(&file.path, encode(&foreign).unwrap()).unwrap();
        assert!(crate::ZoneSave::import_solo(&save).is_err());
        fs::write(&file.path, latest).unwrap();
        assert_eq!(crate::ZoneSave::import_solo(&save).unwrap(), target);
        assert!(!GenerationMark::read(&save).unwrap().is_pending());
        let (_, zone) = crate::load_zone(&save, SEED, 2).unwrap();
        assert_eq!((zone.revision(), zone.numbers), (target, numbers(7)));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn first_solo_import_retries_only_the_intended_atlas_without_seats() {
        let (dir, save) = scratch("retry-first-import");
        let atlas = crate::load_atlas(None, SEED, 2).unwrap().save().unwrap();
        let target = interrupt_import(&save, &atlas);
        assert_eq!(target.generation, 1);
        let other = crate::load_atlas(None, SEED + 1, 2)
            .unwrap()
            .save()
            .unwrap();
        fs::write(&save, other).unwrap();
        assert!(crate::ZoneSave::import_solo(&save).is_err());
        assert!(!seat_path(&save).exists());
        fs::write(&save, atlas).unwrap();
        assert_eq!(crate::ZoneSave::import_solo(&save).unwrap(), target);
        assert!(!GenerationMark::read(&save).unwrap().is_pending());
        let (_, zone) = crate::load_zone(&save, SEED, 2).unwrap();
        assert_eq!((zone.revision(), zone.numbers), (target, numbers(0)));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn solo_import_cannot_resume_a_pending_server_checkpoint() {
        let (dir, save) = scratch("refuse-server-import");
        let atlas = crate::load_atlas(None, SEED, 2).unwrap().save().unwrap();
        fs::write(&save, &atlas).unwrap();
        let (mut file, _) = open_at(&save, None, SEED, 2).unwrap();
        file.commit(b"old", numbers(3), || Ok(())).unwrap();
        let seats = fs::read(&file.path).unwrap();
        file.commit_with(
            CommitKind::Server,
            &atlas,
            numbers(4),
            fail_before_seats,
            || unreachable!(),
        )
        .unwrap_err();
        let mark = fs::read(beside(&save, ".mark")).unwrap();
        assert!(
            !std::str::from_utf8(&mark)
                .unwrap()
                .contains("offline_import")
        );
        assert!(GenerationMark::read(&save).unwrap().is_pending());
        assert!(crate::ZoneSave::import_solo(&save).is_err());
        assert_eq!(fs::read(&file.path).unwrap(), seats);
        assert_eq!(fs::read(beside(&save, ".mark")).unwrap(), mark);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn generations_count_commits_and_are_never_reused() {
        let (dir, save) = scratch("seat-generation");
        let crash = || Err(io::Error::other("crash").into());
        let open = |atlas| open_at(&save, atlas, SEED, 2).unwrap().0;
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
        assert_eq!(
            open_at(&save, Some(b"two"), SEED, 2).unwrap_err(),
            SeatFileError::PendingMismatch
        );
        // The writer still knows which attempt failed and skips its number.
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
        let open = |atlas| open_at(&save, Some(atlas), SEED, 2).unwrap();
        let world = open(b"two").0.world_id;
        assert!(!world.is_unbound());
        for (atlas, seq) in [(b"two", 2), (b"one", 1), (b"two", 2)] {
            let (file, seats) = open(atlas);
            assert_eq!(seats, numbers(seq));
            // The older checkpoint is the older generation.
            assert_eq!(file.revision().generation, u64::from(seq));
            assert_eq!(file.world_id, world);
            assert_eq!(fs::read(&path).unwrap(), shipped);
            // Its age is unknown, but no mark existed when it was written.
            assert!(!file.unmarked);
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
        let error = open_at(&save, Some(b"one"), SEED, 2).unwrap_err();
        assert_eq!(error, SeatFileError::RolledBack { held: 1, newest: 3 });
        fs::remove_file(beside(&save, ".mark")).unwrap();

        // The old schema keeps its tamper check, and another file another name.
        let tampered = String::from_utf8(shipped).unwrap().replace(":2,", ":3,");
        fs::write(&path, tampered).unwrap();
        let error = open_at(&save, Some(b"two"), SEED, 2).unwrap_err();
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
        let (mut file, _) = open_at(&save, None, SEED, 2).unwrap();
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
        // The mark shows that the pair is old, with no fence given.
        fs::write(&path, &backup).unwrap();
        let mark = beside(&save, ".mark");
        let error = crate::load_zone(&save, SEED, 2).err().unwrap().to_string();
        assert!(
            error.contains("at generation 1, but generation 3"),
            "{error}"
        );
        assert!(error.contains("--restore-backup"), "{error}");
        let error = crate::ZoneSave::import_solo(&save).unwrap_err().to_string();
        assert!(
            error.contains("at generation 1, but generation 3"),
            "{error}"
        );
        // On a machine without the mark, only the operator can know.
        let marked = fs::read(&mark).unwrap();
        fs::remove_file(&mark).unwrap();
        let held = crate::ZoneSave::import_solo(&save).unwrap();
        assert!(held.generation == 1 && !mark.exists());
        let fenced = |fence| crate::load_zone_with_fence(&save, SEED, 2, fence);
        let refused = |fence| fenced(fence).err().unwrap().to_string();
        for world_id in [WorldInstanceId::UNBOUND, latest.world_id] {
            let fence = WorldFence {
                world_id,
                min_generation: 0,
            };
            let error = refused(fence);
            assert!(error.contains("no generation mark"), "{error}");
        }
        let error = refused(WorldFence::at_least(latest));
        assert!(error.contains("generation 1, but") && error.contains("generation 3 or later"));
        assert_eq!(
            fenced(WorldFence::at_least(held)).unwrap().1.revision(),
            held
        );
        fs::write(&mark, marked).unwrap();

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
        load().check_fence(WorldFence::default()).unwrap();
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
    fn an_atlas_already_on_disk_is_committed_once_with_its_newest_numbers() {
        let (dir, save) = scratch("seat-same-atlas");
        let crash = |_: &Path, _: &[u8]| Err(io::Error::other("crash").into());
        let untouched = || panic!("the atlas is on disk already");
        let (mut file, _) = open_at(&save, None, SEED, 2).unwrap();
        file.commit(b"one", numbers(1), || Ok(())).unwrap();
        let first = file.revision();

        // Nothing new: a restart that saves at once must not count a commit.
        let good = fs::read(&file.path).unwrap();
        let (mut file, _) = open_at(&save, Some(b"one"), SEED, 2).unwrap();
        file.commit(b"one", numbers(1), untouched).unwrap();
        assert_eq!(file.revision(), first);
        assert_eq!(fs::read(&file.path).unwrap(), good);

        // Other counters that fail to land must leave the old ones in force.
        file.commit_with(CommitKind::Server, b"one", numbers(5), crash, untouched)
            .unwrap_err();
        assert_eq!(file.revision(), first);
        assert_eq!(
            open_at(&save, Some(b"one"), SEED, 2).unwrap_err(),
            SeatFileError::PendingMismatch
        );
        assert_eq!(fs::read(&file.path).unwrap(), good);
        // Once they land they are the only ones for this atlas.
        file.commit(b"one", numbers(6), untouched).unwrap();
        assert_eq!(file.revision().generation, 3);
        let (reopened, seats) = open_at(&save, Some(b"one"), SEED, 2).unwrap();
        assert_eq!((reopened.revision(), seats), (file.revision(), numbers(6)));
        let stored = read(&file.path).unwrap().unwrap().checkpoints;
        assert_eq!(stored.len(), 1);

        // A commit that may not survive remains pending.
        let unsynced = || {
            let error = io::Error::other("sync");
            Err(ReplaceError::CommittedButNotSynced(error))
        };
        file.commit(b"two", numbers(7), unsynced).unwrap_err();
        let marked = |file: &SeatFile| {
            let mark = GenerationMark::read(&save).unwrap();
            mark.newest(file.world_id).unwrap()
        };
        assert!(GenerationMark::read(&save).unwrap().is_pending());
        assert_eq!((file.revision().generation, marked(&file)), (4, 4));
        file.commit(b"two", numbers(7), untouched).unwrap();
        assert_eq!((file.revision().generation, marked(&file)), (5, 5));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn interrupted_atomic_atlas_write_keeps_the_old_bytes_but_fences_their_restore() {
        assert_eq!(crate::PROTOCOL_ID, 0x454C_4E41_5448_000F);
        assert_eq!(elnath_sim::ATLAS_SCHEMA, 1);
        let (dir, save) = scratch("interrupted-atlas");
        let mut atlas = crate::load_atlas(None, SEED, 2).unwrap();
        let old = atlas.save().unwrap();
        let (mut file, _) = open_at(&save, None, SEED, 2).unwrap();
        let write = |bytes: &[u8]| replace(&save, save_temp_name, |out| out.write_all(bytes));
        file.commit(&old, numbers(1), || write(&old)).unwrap();
        atlas.step(&[elnath_sim::RegionIntent::Gather; 2]).unwrap();
        let changed = atlas.save().unwrap();
        let failed = file.commit(&changed, numbers(2), || {
            replace(&save, save_temp_name, |out| {
                out.write_all(&changed[..changed.len() / 2])?;
                Err(io::Error::other("interrupted before rename"))
            })
        });
        assert!(matches!(failed, Err(ReplaceError::BeforeCommit(_))));
        assert_eq!(fs::read(&save).unwrap(), old);
        assert!(GenerationMark::read(&save).unwrap().is_pending());
        assert_eq!(
            open_at(&save, Some(&old), SEED, 2).unwrap_err(),
            SeatFileError::PendingMismatch
        );
        assert!(crate::load_zone(&save, SEED, 2).is_err());

        // Simulate the matching rename landing just before a restart.
        write(&changed).unwrap();
        let (restored, zone) = crate::load_zone(&save, SEED, 2).unwrap();
        assert_eq!(restored.save().unwrap(), changed);
        assert_eq!(zone.numbers, numbers(2));
        assert_eq!(zone.revision().generation, 2);
        assert!(!GenerationMark::read(&save).unwrap().is_pending());
        write(&old).unwrap();
        assert!(matches!(
            open_at(&save, Some(&old), SEED, 2),
            Err(SeatFileError::RolledBack { held: 1, newest: 2 })
        ));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pending_commits_fence_both_replacement_orders_across_restarts() {
        let mut atlas = crate::load_atlas(None, SEED, 2).unwrap();
        let old = atlas.save().unwrap();
        atlas.step(&[elnath_sim::RegionIntent::Gather; 2]).unwrap();
        let changed = atlas.save().unwrap();
        for bytes in [&old, &changed] {
            let (dir, save) = scratch("pending");
            let (mut file, _) = open_at(&save, None, SEED, 2).unwrap();
            file.commit(&old, numbers(1), || Ok(fs::write(&save, &old)?))
                .unwrap();
            let backup = fs::read(&file.path).unwrap();
            let first = file.revision();
            let load = || crate::load_zone(&save, SEED, 2);
            let refused = || {
                let err = crate::load_zone_with_fence(&save, SEED, 2, WorldFence::at_least(first))
                    .err()
                    .unwrap()
                    .to_string();
                assert!(err.contains("--restore-backup"), "{err}");
                assert!(crate::ZoneSave::import_solo(&save).is_err());
            };

            // Reset the fixture to the same known commit for each crash point.
            let committed = fs::read(beside(&save, ".mark")).unwrap();
            let file_path = file.path.clone();
            let reset = || {
                fs::write(&file_path, &backup).unwrap();
                fs::write(beside(&save, ".mark"), &committed).unwrap();
                open_at(&save, Some(&old), SEED, 2).unwrap().0
            };

            // Stop after the intent, before the seat rename.
            let error = file.commit_with(
                CommitKind::Server,
                bytes,
                numbers(2),
                |_, _| Err(io::Error::other("before seats").into()),
                || unreachable!(),
            );
            assert!(matches!(error, Err(ReplaceError::BeforeCommit(_))));
            assert_eq!(fs::read(&file.path).unwrap(), backup);
            refused();

            if bytes != &old {
                file = reset();
                // New seats contain the old atlas too. It still cannot be served.
                file.commit(bytes, numbers(2), || {
                    Err(io::Error::other("before atlas").into())
                })
                .unwrap_err();
                refused();
            }

            // The commit rename landed, but finalizing the mark never ran.
            file = reset();
            let error = if bytes == &old {
                file.commit_with(
                    CommitKind::Server,
                    bytes,
                    numbers(2),
                    |path, data| {
                        replace_seats(path, data)?;
                        Err(ReplaceError::CommittedButNotSynced(io::Error::other(
                            "sync",
                        )))
                    },
                    || unreachable!(),
                )
            } else {
                file.commit(bytes, numbers(2), || {
                    fs::write(&save, bytes)?;
                    Err(ReplaceError::CommittedButNotSynced(io::Error::other(
                        "sync",
                    )))
                })
            };
            assert!(matches!(error, Err(ReplaceError::CommittedButNotSynced(_))));
            assert_eq!(file.revision().generation, first.generation + 1);
            let pending = fs::read(beside(&save, ".mark")).unwrap();
            assert!(GenerationMark::read(&save).unwrap().is_pending());
            let seats = fs::read(&file.path).unwrap();
            fs::write(&save, &old).unwrap();
            fs::write(&file.path, &backup).unwrap();
            refused();
            assert_eq!(pending, fs::read(beside(&save, ".mark")).unwrap());

            // The intended pair completes recovery without consuming a generation.
            fs::write(&save, bytes).unwrap();
            fs::write(&file.path, seats).unwrap();
            let recovered = load().unwrap().1;
            assert_eq!(recovered.revision(), file.revision());
            assert_eq!(recovered.numbers, numbers(2));
            assert!(!GenerationMark::read(&save).unwrap().is_pending());
            assert_eq!(load().unwrap().1.revision(), file.revision());

            // A stop after the final mark fences that backup too.
            fs::write(&save, &old).unwrap();
            fs::write(&file.path, &backup).unwrap();
            refused();
            fs::write(beside(&save, ".mark"), pending).unwrap();
            let restored = crate::ZoneSave::restore_backup(&save).unwrap();
            assert_ne!(restored.world_id, first.world_id);
            assert_eq!(load().unwrap().1.revision(), restored);
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_failed_mark_reports_a_commit_that_happened() {
        let (dir, save) = scratch("seat-mark");
        let (mut file, _) = open_at(&save, None, SEED, 2).unwrap();
        file.commit(b"one", numbers(1), || Ok(())).unwrap();
        // A directory cannot be replaced by the mark.
        let mark = beside(&save, ".mark");
        let error = file
            .commit(b"two", numbers(2), || {
                fs::remove_file(&mark)?;
                fs::create_dir(&mark)?;
                Ok(())
            })
            .unwrap_err();
        let ReplaceError::CommittedButNotSynced(error) = error else {
            panic!("{error:?}");
        };
        assert!(
            error
                .to_string()
                .contains("generation mark was not written")
        );
        assert_eq!(file.revision().generation, 2);
        let error = open_at(&save, Some(b"two"), SEED, 2).unwrap_err();
        assert!(matches!(error, SeatFileError::MarkUnreadable(_)), "{error}");
        let before = fs::read(&file.path).unwrap();
        let result = file.commit(b"three", numbers(3), || unreachable!());
        assert!(matches!(result, Err(ReplaceError::BeforeCommit(_))));
        assert_eq!(fs::read(&file.path).unwrap(), before);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_offline_commit_whose_directory_sync_fails_says_that_it_happened() {
        let (dir, save) = scratch("seat-offline-sync");
        let atlas = crate::load_atlas(None, SEED, 2).unwrap().save().unwrap();
        fs::write(&save, atlas).unwrap();
        let old = crate::ZoneSave::import_solo(&save).unwrap();
        let before = fs::read(seat_path(&save)).unwrap();
        let new = WorldRevision {
            world_id: WorldInstanceId::from_bytes([9; 16]),
            generation: 1,
        };
        let write = |replace_seats: ReplaceSeats| {
            let mark = GenerationMark::read(&save).unwrap();
            let offline = Offline::open(&save).unwrap();
            let result = offline.write(
                CommitKind::RestoreBackup,
                Some(mark),
                new.world_id,
                0,
                numbers(4),
                replace_seats,
            );
            result.unwrap_err().to_string()
        };
        let error = write(|_, _| Err(io::Error::other("full").into()));
        assert_eq!(error, "full");
        assert_eq!(fs::read(seat_path(&save)).unwrap(), before);
        let error = write(|path, bytes| {
            replace_seats(path, bytes)?;
            let error = io::Error::other("no sync");
            Err(ReplaceError::CommittedButNotSynced(error))
        });
        assert!(error.contains(&format!("The save is now {new}")), "{error}");
        assert!(error.ends_with("no sync"), "{error}");
        let (_, zone) = crate::load_zone(&save, SEED, 2).unwrap();
        assert_eq!((zone.revision(), zone.numbers), (new, numbers(4)));
        assert_ne!(new.world_id, old.world_id);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_from_another_world_is_refused_and_kept() {
        let (dir, save) = scratch("seat-world");
        let (mut file, _) = open_at(&save, None, SEED, 2).unwrap();
        file.commit(b"one", numbers(5), || Ok(())).unwrap();
        let good = fs::read(&file.path).unwrap();
        // With an atlas the file has never seen, and with its own.
        for atlas in [b"new", b"one"] {
            for (seed, seats) in [(SEED + 1, 2), (SEED, 1), (SEED, 3), (SEED + 1, 1)] {
                let error = open_at(&save, Some(atlas), seed, seats).unwrap_err();
                assert_eq!(error, SeatFileError::OtherWorld);
                assert!(error.to_string().ends_with("belongs to another world"));
                assert_eq!(fs::read(&file.path).unwrap(), good);
            }
        }
        assert_eq!(restored(&save, Some(b"one"), 2), numbers(5));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_schema_2_file_without_owners_is_read_and_gains_them_on_the_next_commit() {
        let (dir, save) = scratch("seat-owner");
        let path = seat_path(&save);
        let old = format!(
            "{{\"schema\":2,\"seed\":{SEED},\"world_id\":\"{}\",\"checkpoints\":[{{\"atlas\":\"{}\",\
             \"generation\":1,\"seats\":[{{\"seq\":5,\"started\":5}},{{\"seq\":0,\"started\":0}}]}}]}}",
            "07".repeat(16),
            file_hash(b"one"),
        );
        // Sealed by hand, as the last release wrote it.
        let shipped = format!("[\"{}\",{old}]", file_hash(old.as_bytes()));
        fs::write(&path, &shipped).unwrap();
        let (mut file, seats) = open_at(&save, Some(b"one"), SEED, 2).unwrap();
        assert_eq!(seats, numbers(5));
        assert_eq!(fs::read_to_string(&path).unwrap(), shipped);

        // A new owner alone is a change worth committing.
        let mut owned = numbers(5);
        owned[0].named_owner = Some(41);
        file.commit(b"one", owned.clone(), || panic!("the atlas is on disk"))
            .unwrap();
        assert_eq!(file.revision().generation, 2);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(
            "\"seats\":[{\"seq\":5,\"started\":5,\"named_owner\":41},{\"seq\":0,\"started\":0}]"
        ));
        assert_eq!(restored(&save, Some(b"one"), 2), owned);
        // The digest covers the owner.
        fs::write(&path, text.replace(":41}", ":42}")).unwrap();
        let error = open_at(&save, Some(b"one"), SEED, 2).unwrap_err();
        assert_eq!(error, SeatFileError::Damaged);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn every_file_that_is_written_can_be_read() {
        let (dir, save) = scratch("seat-size");
        let full = |seats| {
            let most = SeatNumbers {
                seq: u32::MAX,
                started: u32::MAX,
                named_owner: Some(u64::MAX),
            };
            vec![most; seats]
        };
        // The largest file that `u16` slots allow: two checkpoints of them.
        let seats = usize::from(u16::MAX) + 1;
        let (mut file, _) = open_at(&save, None, u64::MAX, seats).unwrap();
        for atlas in [b"one", b"two"] {
            file.commit(atlas, full(seats), || Ok(())).unwrap();
        }
        let (_, numbers) = open_at(&save, Some(b"two"), u64::MAX, seats).unwrap();
        assert!(numbers == full(seats));
        assert_eq!(read(&file.path).unwrap().unwrap().checkpoints.len(), 2);

        // A larger one is refused before either file is touched.
        let good = fs::read(&file.path).unwrap();
        let error = file
            .commit(b"big", full(4 * seats), || panic!("must not write"))
            .unwrap_err();
        assert!(matches!(error, ReplaceError::BeforeCommit(_)));
        assert!(fs::read(&file.path).unwrap() == good);
        // The seat file and the mark, with no temporary file left.
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_and_damaged_files_are_refused_on_recovery() {
        let (dir, save) = scratch("seat-damage");
        assert_eq!(
            open_at(&save, Some(b"legacy"), SEED, 2).unwrap_err(),
            SeatFileError::Missing
        );
        let (mut file, _) = open_at(&save, None, SEED, 2).unwrap();
        file.commit(b"legacy", numbers(0), || Ok(())).unwrap();
        let crash = || Err(io::Error::other("crash").into());
        file.commit(b"now", numbers(41), crash).unwrap_err();
        // The old atlas still has a checkpoint, but the pending mark fences it.
        assert_eq!(
            open_at(&save, Some(b"legacy"), SEED, 2).unwrap_err(),
            SeatFileError::PendingMismatch
        );

        let good = fs::read(&file.path).unwrap();
        let text = String::from_utf8(good.clone()).unwrap();
        let body = |schema, checkpoints| {
            encode(&Body {
                schema,
                seed: SEED,
                world_id: WorldInstanceId::from_bytes([1; 16]),
                checkpoints,
                legacy: false,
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
            legacy: false,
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
            let error = open_at(&save, Some(b"now"), SEED, 2).unwrap_err();
            assert!(error.to_string().ends_with(reason), "{error}");
            assert!(!error.to_string().contains("leak"));
            assert_eq!(fs::read(&file.path).unwrap(), bad);
        }
        // Damage is not mistaken for a new world either.
        fs::write(&file.path, b"leak").unwrap();
        assert!(open_at(&save, None, SEED, 2).is_err());
        // Something unreadable at that path is refused, not replaced.
        fs::remove_file(&file.path).unwrap();
        fs::create_dir(&file.path).unwrap();
        assert!(open_at(&save, Some(b"now"), SEED, 2).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    /// cargo test --release --locked -p elnath_net --lib profile_checkpoint -- --ignored --nocapture
    ///
    /// The same changed checkpoint with and without its mark, taken in turns so
    /// that host noise falls on both, and a start or tick that changed nothing.
    #[test]
    #[ignore = "release timing profile"]
    fn profile_checkpoint() {
        const SAMPLES: usize = 220;
        const WARM_UP: usize = 20;
        let mut atlas = crate::load_atlas(None, SEED, 8).unwrap();
        let mut saves = Vec::new();
        for _ in 0..2 {
            saves.push(atlas.save().unwrap());
            atlas.step(&[elnath_sim::RegionIntent::Gather; 8]).unwrap();
        }
        let (dir, save) = scratch("seat-profile");
        let mut cases = [
            ("changed, no mark", "bare", Vec::new()),
            ("changed, with mark", "marked", Vec::new()),
            ("unchanged", "marked", Vec::new()),
        ];
        let mut files = ["bare", "marked"].map(|name| {
            let path = save.with_extension(name);
            let (mut file, _) = open_at(&path, None, SEED, 8).unwrap();
            if name == "bare" {
                file.mark = None;
            }
            (path, file)
        });
        for sample in 0..SAMPLES {
            for (case, name, times) in &mut cases {
                let (path, file) = &mut files[usize::from(*name == "marked")];
                let bytes = &saves[sample % 2];
                let before = file.revision().generation;
                let start = std::time::Instant::now();
                file.commit(bytes, vec![SeatNumbers::default(); 8], || {
                    replace(path, save_temp_name, |file| file.write_all(bytes))
                })
                .unwrap();
                let time = start.elapsed().as_secs_f64() * 1e6;
                let changed = file.revision().generation != before;
                assert_eq!(changed, *case != "unchanged");
                if sample >= WARM_UP {
                    times.push(time);
                }
            }
        }
        println!("case, p50 us, p95 us ({} byte atlas)", saves[0].len());
        for (case, _, mut times) in cases {
            times.sort_by(f64::total_cmp);
            let at = |percent| times[(times.len() - 1) * percent / 100];
            println!("{case}, {:.0}, {:.0}", at(50), at(95));
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
