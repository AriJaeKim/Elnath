//! Seat submission numbers beside an atlas save, in `<save>.seats`. The atlas
//! format does not change, and solo play neither reads nor writes this file.
//!
//! Two files cannot be renamed as one. This one is replaced first and holds the
//! numbers for the atlas about to be written and for the one it replaces, each
//! under the BLAKE3 of that atlas file. The atlas rename stays the only commit
//! point: whichever atlas a crash leaves behind finds its own numbers.
use super::{ReplaceError, replace, save_temp_name};
use elnath_core::seal;
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fmt, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const SCHEMA: u32 = 1;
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
    seats: Vec<SeatNumbers>,
}

#[derive(Serialize, Deserialize)]
struct Body {
    schema: u32,
    /// The world's seed. With the seat count it tells most worlds apart.
    seed: u64,
    /// Newest first. The second is the atlas the newest one replaces.
    checkpoints: Vec<Checkpoint>,
}

/// Why a server refused a seat number file. It never repeats the contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SeatFileError {
    Unreadable(io::ErrorKind),
    Damaged,
    Unsupported,
    OtherWorld,
}

impl fmt::Display for SeatFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("The seat number file beside the save ")?;
        match self {
            Self::Unreadable(kind) => write!(f, "cannot be read: {kind}"),
            Self::Damaged => f.write_str("is damaged"),
            Self::Unsupported => f.write_str("has an unsupported schema"),
            Self::OtherWorld => f.write_str("belongs to another world"),
        }
    }
}

fn encode(body: &Body) -> serde_json::Result<Vec<u8>> {
    // The widest pair of numbers takes 41 bytes and the rest under 100 each.
    let seats: usize = body.checkpoints.iter().map(|c| c.seats.len()).sum();
    Ok(seal(body, 256 + 100 * body.checkpoints.len() + 42 * seats)?.1)
}

fn decode(bytes: &[u8]) -> Result<Body, SeatFileError> {
    let (_, body): (String, Body) =
        serde_json::from_slice(bytes).map_err(|_| SeatFileError::Damaged)?;
    // Encoding again covers the digest and anything the parser would ignore.
    if encode(&body).ok().as_deref() != Some(bytes) {
        return Err(SeatFileError::Damaged);
    }
    if body.schema != SCHEMA {
        return Err(SeatFileError::Unsupported);
    }
    Ok(body)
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

/// The numbers to restore with this atlas file.
fn select(
    body: Body,
    atlas: &str,
    seed: u64,
    seats: usize,
) -> Result<Vec<SeatNumbers>, SeatFileError> {
    // An atlas never changes its seed or its seat count.
    if body.seed != seed || body.checkpoints.iter().any(|c| c.seats.len() != seats) {
        return Err(SeatFileError::OtherWorld);
    }
    let newest = body.checkpoints.first().cloned();
    let own = body.checkpoints.into_iter().find(|c| c.atlas == atlas);
    // Without its own numbers, the atlas was replaced by solo play or a backup.
    // At worst the newest ones then drop a resent submission. They can also be
    // older than an atlas that another server build wrote, or belong to another
    // world of the same seed and size. Nothing here can tell.
    own.or(newest)
        .map(|checkpoint| checkpoint.seats)
        .ok_or(SeatFileError::Damaged)
}

/// The seat number file of one save, and what the atlas file on disk goes with.
#[derive(Debug)]
pub(super) struct SeatFile {
    path: PathBuf,
    seed: u64,
    /// None while there is no atlas file.
    committed: Option<Checkpoint>,
}

impl SeatFile {
    /// Read the numbers for the atlas file `atlas`, or for a new world. Damage
    /// is an error in both cases, and the file is left as it is. So is a file
    /// from another world beside an atlas.
    pub fn open(
        save: &Path,
        atlas: Option<&[u8]>,
        seed: u64,
        seats: usize,
    ) -> Result<(Self, Vec<SeatNumbers>), SeatFileError> {
        let mut path = OsString::from(save);
        path.push(".seats");
        let path = PathBuf::from(path);
        let stored = read(&path)?;
        let committed = atlas
            .map(|bytes| {
                let atlas = file_hash(bytes);
                let seats = match stored {
                    Some(stored) => select(stored, &atlas, seed, seats)?,
                    None => vec![SeatNumbers::default(); seats],
                };
                Ok::<_, SeatFileError>(Checkpoint { atlas, seats })
            })
            .transpose()?;
        let numbers = committed.as_ref().map_or_else(
            || vec![SeatNumbers::default(); seats],
            |checkpoint| checkpoint.seats.clone(),
        );
        let file = Self {
            path,
            seed,
            committed,
        };
        Ok((file, numbers))
    }

    /// Store `seats` for `atlas`, then let `write_atlas` replace the atlas file.
    pub fn commit(
        &mut self,
        atlas: &[u8],
        seats: Vec<SeatNumbers>,
        write_atlas: impl FnOnce() -> Result<(), ReplaceError>,
    ) -> Result<(), ReplaceError> {
        let next = Checkpoint {
            atlas: file_hash(atlas),
            seats,
        };
        let checkpoints = std::iter::once(next.clone())
            .chain(self.committed.clone())
            .collect();
        let bytes = encode(&Body {
            schema: SCHEMA,
            seed: self.seed,
            checkpoints,
        })
        .map_err(io::Error::from)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(io::Error::other("too many seats for the seat number file").into());
        }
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

        // An atlas this file has never seen gets the newest numbers.
        assert_eq!(restored(&save, Some(b"solo"), 2), numbers(9));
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
            assert_eq!(restored(&save, Some(atlas), 2), numbers(5));
        }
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
    fn a_missing_file_starts_at_zero_and_a_changed_one_is_refused_unread() {
        let (dir, save) = scratch("seat-damage");
        assert_eq!(restored(&save, Some(b"legacy"), 2), numbers(0));
        let (mut file, _) = SeatFile::open(&save, Some(b"legacy"), SEED, 2).unwrap();
        file.commit(b"now", numbers(41), || Ok(())).unwrap();
        // The save from before the file existed is still covered.
        assert_eq!(restored(&save, Some(b"legacy"), 2), numbers(0));

        let good = fs::read(&file.path).unwrap();
        let text = String::from_utf8(good.clone()).unwrap();
        let body = |schema, checkpoints| {
            encode(&Body {
                schema,
                seed: SEED,
                checkpoints,
            })
            .unwrap()
        };
        let own = |seats| {
            vec![Checkpoint {
                atlas: file_hash(b"now"),
                seats,
            }]
        };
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
            (vec![b' '; MAX_BYTES as usize + 1], "is damaged"),
            (body(SCHEMA + 1, own(numbers(3))), "unsupported schema"),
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
