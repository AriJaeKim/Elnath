//! The committed or pending revision of a save, in `<save>.mark`.
//!
//! The atlas and its seat file can be put back from a backup as a matching
//! pair, and the next checkpoint would then count its way past the generation
//! that clients have already seen. This file brackets every commit and
//! does not belong in a backup, so an older pair beside it is recognised.
//! A backup that includes it can only be caught by `--min-generation`.
use super::{
    replace_file,
    seat_numbers::{SeatFileError, beside, unseal},
};
use crate::{WorldInstanceId, WorldRevision};
use elnath_core::seal;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const SCHEMA: u32 = 1;
/// Includes room for a pending BLAKE3 atlas hash.
const MAX_BYTES: u64 = 512;

#[derive(Serialize, Deserialize)]
struct Body {
    schema: u32,
    world_id: WorldInstanceId,
    generation: u64,
    /// Absent in committed marks, including those from before write-ahead fencing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_atlas: Option<String>,
    /// Omit false so older marks still round-trip through the seal byte for byte.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    offline_import: bool,
}

#[derive(Debug)]
pub(super) struct GenerationMark {
    path: PathBuf,
    held: Option<WorldRevision>,
    pending_atlas: Option<String>,
    offline_import: bool,
}

impl GenerationMark {
    /// The mark for `save`, as if no file were there.
    pub fn absent(save: &Path) -> Self {
        Self {
            path: beside(save, ".mark"),
            held: None,
            pending_atlas: None,
            offline_import: false,
        }
    }

    pub fn read(save: &Path) -> Result<Self, SeatFileError> {
        let mut mark = Self::absent(save);
        let unreadable = |e: io::Error| SeatFileError::MarkUnreadable(e.kind());
        let file = match fs::File::open(&mark.path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(mark),
            Err(e) => return Err(unreadable(e)),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(unreadable)?;
        let body: Body = unseal(&bytes).map_err(|_| SeatFileError::MarkDamaged)?;
        if body.schema != SCHEMA || body.world_id.is_unbound() {
            return Err(SeatFileError::MarkDamaged);
        }
        mark.pending_atlas = body.pending_atlas;
        mark.offline_import = body.offline_import;
        mark.held = Some(WorldRevision {
            world_id: body.world_id,
            generation: body.generation,
        });
        Ok(mark)
    }

    pub fn is_absent(&self) -> bool {
        self.held.is_none()
    }

    /// The newest generation of `world`. None if this names another world or none.
    pub fn newest(&self, world: WorldInstanceId) -> Option<u64> {
        let held = self.held.filter(|held| held.world_id == world)?;
        Some(held.generation)
    }

    pub fn is_pending(&self) -> bool {
        self.pending_atlas.is_some()
    }

    /// Only the same offline import can retry before the seat rename.
    pub fn pending_import(&self, atlas: &str) -> Result<Option<WorldRevision>, SeatFileError> {
        match &self.pending_atlas {
            None => Ok(None),
            Some(expected) if self.offline_import && expected == atlas => Ok(self.held),
            Some(_) => Err(SeatFileError::PendingMismatch),
        }
    }

    /// A pending write and a restored backup are indistinguishable unless the
    /// atlas and its matching seat checkpoint are exactly the intended pair.
    pub fn reconcile(&self, revision: WorldRevision, atlas: &str) -> Result<(), SeatFileError> {
        if let Some(expected) = &self.pending_atlas
            && (self.held != Some(revision) || expected != atlas)
        {
            return Err(SeatFileError::PendingMismatch);
        }
        self.check(revision)
    }

    /// Refuse a revision older than one this path has already committed.
    pub fn check(&self, held: WorldRevision) -> Result<(), SeatFileError> {
        match self.newest(held.world_id) {
            Some(newest) if held.generation < newest => Err(SeatFileError::RolledBack {
                held: held.generation,
                newest,
            }),
            _ => Ok(()),
        }
    }

    /// Persist the intent before either data file can be replaced.
    pub fn prepare(
        &mut self,
        revision: WorldRevision,
        atlas: &str,
        offline_import: bool,
    ) -> io::Result<()> {
        self.write(revision, Some(atlas.to_owned()), offline_import)
    }

    /// Finalize a matching pending write, or catch up an older committed mark.
    pub fn raise(&mut self, revision: WorldRevision) -> io::Result<()> {
        let newest = self.newest(revision.world_id);
        if self.is_pending() && self.held != Some(revision) {
            return Err(io::Error::other(SeatFileError::PendingMismatch.to_string()));
        }
        if !self.is_pending() && newest.is_some_and(|newest| newest >= revision.generation) {
            return Ok(());
        }
        self.write(revision, None, false)
    }

    fn write(
        &mut self,
        revision: WorldRevision,
        pending_atlas: Option<String>,
        offline_import: bool,
    ) -> io::Result<()> {
        let body = Body {
            schema: SCHEMA,
            world_id: revision.world_id,
            generation: revision.generation,
            pending_atlas,
            offline_import,
        };
        let bytes = seal(&body, MAX_BYTES as usize)?.1;
        replace_file(&self.path, |file| file.write_all(&bytes))?;
        self.pending_atlas = body.pending_atlas;
        self.offline_import = body.offline_import;
        self.held = Some(revision);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_only_rises_within_a_world_and_damage_is_refused() {
        let dir = std::env::temp_dir().join(format!("elnath-mark-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let save = dir.join("zone.save");
        let at = |world, generation| WorldRevision {
            world_id: WorldInstanceId::from_bytes([world; 16]),
            generation,
        };
        let mut mark = GenerationMark::read(&save).unwrap();
        assert!(mark.is_absent());
        mark.check(at(1, 0)).unwrap();
        for (raise, held) in [
            (at(1, 0), at(1, 0)),
            (at(1, 9), at(1, 9)),
            (at(1, 8), at(1, 9)),
            (at(1, u64::MAX), at(1, u64::MAX)),
            (at(2, 1), at(2, 1)),
        ] {
            mark.raise(raise).unwrap();
            mark = GenerationMark::read(&save).unwrap();
            assert_eq!(mark.held, Some(held));
        }
        assert_eq!(mark.newest(at(1, 0).world_id), None);
        mark.check(at(2, 1)).unwrap();
        mark.check(at(1, 0)).unwrap();
        let behind = SeatFileError::RolledBack { held: 0, newest: 1 };
        assert_eq!(mark.check(at(2, 0)), Err(behind));

        let good = fs::read(&mark.path).unwrap();
        assert!(good.len() as u64 <= MAX_BYTES);
        let text = String::from_utf8(good.clone()).unwrap();
        for bad in [
            Vec::new(),
            good[..good.len() / 2].to_vec(),
            text.replace("\"generation\":1", "\"generation\":0").into(),
            format!("{text}\n").into_bytes(),
            vec![b' '; MAX_BYTES as usize + 1],
            seal(&(1, 2), 0).unwrap().1,
        ] {
            fs::write(&mark.path, &bad).unwrap();
            let error = GenerationMark::read(&save).unwrap_err();
            assert_eq!(error, SeatFileError::MarkDamaged);
            assert_eq!(fs::read(&mark.path).unwrap(), bad);
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
