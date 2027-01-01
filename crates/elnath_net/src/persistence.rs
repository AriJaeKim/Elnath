//! Shared file boundary for the solo journal and the authoritative server.
pub mod commit_worker;
mod generation_mark;
mod migrate;
pub mod pg_store;
pub(crate) mod repair_commits;
pub(crate) mod seat_numbers;
pub mod tx_store;

use crate::{WorldFence, ZoneServer};
use bevy_app::{App, AppExit, Last};
use bevy_ecs::prelude::*;
use elnath_core::TICKS_PER_SECOND;
use elnath_sim::Atlas;
use elnath_worldgen::generate;
use generation_mark::GenerationMark;
use seat_numbers::{SeatFile, SeatNumbers};
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const CHECKPOINT_TICKS: u64 = 5 * TICKS_PER_SECOND as u64;

/// Only a missing file starts a new world. A malformed save must survive intact.
pub fn load_atlas(
    path: Option<&Path>,
    seed: u64,
    actors: usize,
) -> Result<Atlas, Box<dyn std::error::Error>> {
    let bytes = path.map(read_save).transpose()?.flatten();
    open_atlas(bytes.as_deref(), seed, actors)
}

/// None if there is no such file.
fn read_save(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match read_atlas_file(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn read_atlas_file(path: &Path) -> io::Result<Vec<u8>> {
    let file = fs::File::open(path)?;
    elnath_sim::check_save_size(file.metadata()?.len())?;
    let mut bytes = Vec::new();
    file.take(elnath_sim::MAX_SAVE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    elnath_sim::check_save_size(bytes.len() as u64)?;
    Ok(bytes)
}

/// Open a save or start a new world, with the living world on. Every loader
/// comes through here, so a save from before the living world gains
/// `living_rev` when it is next written, and one that has it does not change.
fn open_atlas(
    bytes: Option<&[u8]>,
    seed: u64,
    actors: usize,
) -> Result<Atlas, Box<dyn std::error::Error>> {
    let mut atlas = match bytes {
        Some(bytes) => Atlas::restore(generate, bytes)?,
        None => Atlas::new(seed, actors, generate)?,
    };
    atlas.enable_living();
    Ok(atlas)
}

/// A server's save path and the seat numbers that belong to the atlas there.
#[derive(Debug)]
pub struct ZoneSave {
    path: PathBuf,
    file: SeatFile,
    numbers: Vec<SeatNumbers>,
}

/// `load_atlas` for a server. Only a new world starts at zero without
/// `<path>.seats`. An existing atlas requires a matching seat checkpoint.
/// A pair older than the commits counted in `<path>.mark` is refused.
/// Restore the pair together, or prepare a solo save offline with
/// `elnath_server --import-solo --save <path>` ([`ZoneSave::import_solo`]).
pub fn load_zone(
    path: &Path,
    seed: u64,
    actors: usize,
) -> Result<(Atlas, ZoneSave), Box<dyn std::error::Error>> {
    load_zone_with_fence(path, seed, actors, WorldFence::default())
}

/// Apply an explicit operator fence before the save can be enabled. Only a
/// confirmed minimum permits opening a schema 2 pair whose mark is missing.
pub fn load_zone_with_fence(
    path: &Path,
    seed: u64,
    actors: usize,
    fence: WorldFence,
) -> Result<(Atlas, ZoneSave), Box<dyn std::error::Error>> {
    let mark = GenerationMark::read(path).map_err(|error| error.to_string())?;
    let bytes = read_save(path)?;
    let atlas = open_atlas(bytes.as_deref(), seed, actors)?;
    let (seed, seats) = (atlas.seed(), atlas.actors());
    let (file, numbers) = SeatFile::open(path, mark, bytes.as_deref(), seed, seats)
        .map_err(|error| error.to_string())?;
    let path = path.to_owned();
    let mut save = ZoneSave {
        path,
        file,
        numbers,
    };
    save.check_fence(fence)?;
    save.finish_pending()?;
    Ok((atlas, save))
}

/// Open the PostgreSQL world at `ELNATH_DATABASE_URL`, apply outstanding
/// migrations and read everything back, so that a server with unreadable rows
/// refuses to start. It blocks, so call it before the zone starts ticking.
pub fn open_pg_world(
    schema: &str,
) -> Result<(pg_store::PgStore, tx_store::Snapshot), pg_store::PgOpenError> {
    use tx_store::TransactionalStore;
    let store = pg_store::PgStore::open(schema)?;
    let recorded = store.snapshot().map_err(pg_store::PgOpenError::Store)?;
    Ok((store, recorded))
}

#[derive(Debug)]
enum ReplaceError {
    BeforeCommit(io::Error),
    CommittedButNotSynced(io::Error),
}

impl From<io::Error> for ReplaceError {
    fn from(error: io::Error) -> Self {
        Self::BeforeCommit(error)
    }
}

/// Append a process ID and a process-wide counter to the destination name.
type TempName = fn(&OsStr, u32, u64) -> OsString;

/// Atlas saves have no orphan sweep. Transactional stores sweep theirs, so
/// they use the unambiguous tx_store::temp_name instead.
fn save_temp_name(base: &OsStr, pid: u32, counter: u64) -> OsString {
    let mut name = base.to_owned();
    name.push(format!(".{pid}.{counter}.tmp"));
    name
}

fn replace(
    path: &Path,
    name_temp: TempName,
    write_bytes: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> Result<(), ReplaceError> {
    #[cfg(unix)]
    let directory = {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        fs::File::open(parent.unwrap_or(Path::new(".")))?
    };
    replace_with(path, name_temp, write_bytes, || {
        #[cfg(unix)]
        directory.sync_all()?;
        Ok(())
    })
}

/// The rename is the commit point. Never unlink the destination first, even
/// on Windows. A sharing violation must leave the previous save in place.
fn replace_with(
    path: &Path,
    name_temp: TempName,
    write_bytes: impl FnOnce(&mut fs::File) -> io::Result<()>,
    sync_directory: impl FnOnce() -> io::Result<()>,
) -> Result<(), ReplaceError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (tmp, mut file) = loop {
        let counter = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = name_temp(path.as_os_str(), std::process::id(), counter);
        match fs::File::create_new(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    };
    let written = write_bytes(&mut file).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = written.and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(tmp);
        return Err(error.into());
    }
    sync_directory().map_err(ReplaceError::CommittedButNotSynced)
}

/// The atlas save's atomic replacement for other small operator files.
pub(crate) fn replace_file(
    path: &Path,
    write_bytes: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    replace(path, save_temp_name, write_bytes).map_err(|error| match error {
        ReplaceError::BeforeCommit(e) => e,
        ReplaceError::CommittedButNotSynced(e) => io::Error::new(
            e.kind(),
            format!("replaced, but directory sync failed: {e}"),
        ),
    })
}

#[derive(Resource)]
struct Saves {
    path: PathBuf,
    /// None for solo play, which has no seats.
    seats: Option<SeatFile>,
    /// A turn checkpoint failed, so the atlas holds an unacknowledged turn.
    /// Never set by an exit code: Ctrl+C exits with 130 and must still save.
    turn_lost: bool,
}

impl Saves {
    fn write(
        &mut self,
        atlas: &Atlas,
        numbers: impl FnOnce() -> Vec<SeatNumbers>,
    ) -> Result<(), ReplaceError> {
        let bytes = atlas.save().map_err(io::Error::from)?;
        let write_atlas = || replace(&self.path, save_temp_name, |file| file.write_all(&bytes));
        match &mut self.seats {
            Some(seats) => seats.commit(&bytes, numbers(), write_atlas),
            None => write_atlas(),
        }
    }
}

/// Acknowledge a new expedition operation only after its atlas is durable.
/// A failure stops every later save, which keeps the last durable file.
pub(crate) fn checkpoint_turn(world: &mut World, zone: &ZoneServer) -> io::Result<()> {
    let Some(mut saves) = world.get_resource_mut::<Saves>() else {
        return Ok(());
    };
    let result = saves
        .write(zone.atlas(), || zone.seat_numbers())
        .map_err(|error| match error {
            ReplaceError::BeforeCommit(e) | ReplaceError::CommittedButNotSynced(e) => e,
        });
    saves.turn_lost |= result.is_err();
    result
}

/// The atlas save. Exit work that can wait for a while runs after it.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Checkpoint;

/// Checkpoint a solo journal after fixed ticks and on exit. File I/O never
/// supplies a simulation input.
pub fn enable_saves<T: Resource + AsRef<Atlas>>(app: &mut App, path: PathBuf) {
    schedule(app, path, None, |journal: &T| journal.as_ref(), |_| vec![]);
}

/// Give the seats their numbers back, then checkpoint a server like a solo
/// journal, including on Ctrl+C. `app` must serve the atlas loaded with `save`.
pub fn enable_zone_saves(app: &mut App, save: ZoneSave) {
    let mut zone = app.world_mut().resource_mut::<ZoneServer>();
    zone.restore_seat_numbers(&save.numbers);
    zone.restore_revision(save.revision());
    schedule(
        app,
        save.path,
        Some(save.file),
        ZoneServer::atlas,
        ZoneServer::seat_numbers,
    );
}

fn schedule<T: Resource>(
    app: &mut App,
    path: PathBuf,
    seats: Option<SeatFile>,
    atlas: fn(&T) -> &Atlas,
    numbers: fn(&T) -> Vec<SeatNumbers>,
) {
    app.insert_resource(Saves {
        path,
        seats,
        turn_lost: false,
    });
    let mut last = None;
    app.add_systems(
        Last,
        (move |authority: Res<T>,
               mut saves: ResMut<Saves>,
               mut exits: ResMut<Messages<AppExit>>| {
            if saves.turn_lost {
                return;
            }
            let atlas = atlas(&authority);
            if exits.is_empty()
                && last.is_some_and(|tick| atlas.tick().saturating_sub(tick) < CHECKPOINT_TICKS)
            {
                return;
            }
            if let Err(error) = saves.write(atlas, || numbers(&authority)) {
                match error {
                    ReplaceError::BeforeCommit(e) => {
                        eprintln!("Could not save {}: {e}", saves.path.display())
                    }
                    ReplaceError::CommittedButNotSynced(e) => {
                        eprintln!(
                            "Replaced {}, but the commit did not finish: {e}",
                            saves.path.display()
                        )
                    }
                }
                exits.write(AppExit::error());
            }
            last = Some(atlas.tick());
        })
        .in_set(Checkpoint),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_atlas_is_never_treated_as_missing_or_replaced() {
        let path = std::env::temp_dir().join(format!("elnath-oversize-{}", std::process::id()));
        let len = elnath_sim::MAX_SAVE_BYTES as u64 + 1;
        fs::File::create_new(&path).unwrap().set_len(len).unwrap();
        let error = load_atlas(Some(&path), 42, 1).err().unwrap();
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::metadata(&path).unwrap().len(), len);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn partial_write_rolls_back_but_failed_directory_sync_has_committed() {
        let dir = std::env::temp_dir().join(format!("elnath-sync-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("save");
        replace(&path, save_temp_name, |file| file.write_all(b"old")).unwrap();
        let failed = replace_with(
            &path,
            save_temp_name,
            |file| {
                file.write_all(b"partial")?;
                Err(io::Error::other("write failed"))
            },
            || panic!("must not sync after failed write"),
        );
        assert!(matches!(failed, Err(ReplaceError::BeforeCommit(_))));
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        let committed = replace_with(
            &path,
            save_temp_name,
            |file| file.write_all(b"new"),
            || Err(io::Error::other("directory sync failed")),
        );
        assert!(matches!(
            committed,
            Err(ReplaceError::CommittedButNotSynced(_))
        ));
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn failed_replace_cleans_its_temporary_file_and_allows_retry() {
        let dir = std::env::temp_dir().join(format!("elnath-replace-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("save");
        fs::create_dir(&path).unwrap();
        assert!(
            replace(&path, save_temp_name, |file| file
                .write_all(b"cannot replace directory"))
            .is_err()
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir(&path).unwrap();
        replace(&path, save_temp_name, |file| file.write_all(b"first")).unwrap();
        replace(&path, save_temp_name, |file| file.write_all(b"next")).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"next");
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
