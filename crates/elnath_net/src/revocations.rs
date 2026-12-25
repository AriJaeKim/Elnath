//! Durable admission policy: a bounded UTF-8 file the zone loads at startup
//! and polls while it runs. Errors name the file and line, never the content,
//! because an operator may point the flag at a key file or paste a token.
use crate::{RevocationList, ZoneServer};
use bevy_app::{App, Update};
use bevy_ecs::prelude::*;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// Zone updates between looks at the file, one second at 60 Hz.
const RELOAD_UPDATES: u32 = elnath_core::TICKS_PER_SECOND;

fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let mut bytes = Vec::new();
    Ok(read_into(path, &mut bytes)?.then_some(bytes))
}

/// Replace `bytes` with the file. False if there is none.
fn read_into(path: &Path, bytes: &mut Vec<u8>) -> Result<bool, String> {
    let limit = RevocationList::MAX_FILE_BYTES;
    bytes.clear();
    match File::open(path).and_then(|f| f.take(limit as u64 + 1).read_to_end(bytes)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("Could not read {}: {e}", path.display())),
        Ok(_) if bytes.len() > limit => {
            Err(format!("Revocations file {}: too large", path.display()))
        }
        Ok(_) => Ok(true),
    }
}

fn decode(path: &Path, bytes: &[u8]) -> Result<RevocationList, String> {
    RevocationList::decode(bytes).map_err(|e| format!("Revocations file {}: {e}", path.display()))
}

fn missing(path: &Path) -> String {
    format!("Revocations file {} does not exist", path.display())
}

/// A missing file is an error. Treating it as an empty list would admit every
/// revoked token after a mistyped path.
pub fn load_revocations(path: &Path) -> Result<RevocationList, String> {
    decode(path, &read(path)?.ok_or_else(|| missing(path))?)
}

/// Apply `edit` to the list at `path`, or to an empty one if there is no file
/// yet, and atomically replace the file. A sibling `.lock` file keeps two
/// writers from losing each other's entries. A failed edit changes nothing.
pub fn update_revocations(
    path: &Path,
    edit: impl FnOnce(&mut RevocationList) -> Result<(), &'static str>,
) -> Result<RevocationList, String> {
    let failed = |e: io::Error| format!("Could not save {}: {e}", path.display());
    let mut name = path.as_os_str().to_owned();
    name.push(".lock");
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(name)
        .map_err(failed)?;
    lock.lock().map_err(failed)?;
    let before = read(path)?;
    let mut list = match &before {
        Some(bytes) => decode(path, bytes)?,
        None => RevocationList::default(),
    };
    edit(&mut list)?;
    let after = list.encode().into_bytes();
    if before.as_ref() != Some(&after) {
        crate::persistence::replace_file(path, |file| file.write_all(&after)).map_err(failed)?;
    }
    Ok(list)
}

#[derive(Resource)]
struct Watch {
    path: PathBuf,
    wait: u32,
    applied: Option<blake3::Hash>,
    /// The file as last read. Kept for its capacity.
    bytes: Vec<u8>,
    error: Option<String>,
}

/// Merge the file into the running zone once a second when its bytes change.
/// Reloading only adds: deleting an entry takes effect at the next start. An
/// unreadable file leaves the current policy in force and is logged once.
pub fn enable_revocation_reload(app: &mut App, path: PathBuf) {
    app.insert_resource(Watch {
        path,
        wait: 0,
        applied: None,
        bytes: Vec::new(),
        error: None,
    })
    // Links the new entries cover close in the same update.
    .add_systems(Update, reload_revocations.before(crate::server::links));
}

fn reload_revocations(mut zone: ResMut<ZoneServer>, mut watch: ResMut<Watch>) {
    if watch.wait > 0 {
        watch.wait -= 1;
        return;
    }
    watch.wait = RELOAD_UPDATES - 1;
    match watch.poll(&mut zone) {
        Ok(changed) => {
            watch.error = None;
            if changed > 0 {
                println!("Reloaded revocations: {changed} new or raised");
            }
        }
        Err(error) if watch.error.as_ref() != Some(&error) => {
            eprintln!("{error}. Keeping the current policy");
            watch.error = Some(error);
        }
        Err(_) => {}
    }
}

impl Watch {
    fn poll(&mut self, zone: &mut ZoneServer) -> Result<usize, String> {
        if !read_into(&self.path, &mut self.bytes)? {
            return Err(missing(&self.path));
        }
        let hash = blake3::hash(&self.bytes);
        if self.applied == Some(hash) {
            return Ok(0);
        }
        let list = decode(&self.path, &self.bytes)?;
        // The file may have dropped expired entries to make room. Do the same.
        zone.prune_expired_revocations();
        let changed = zone.merge_revocations(&list)?;
        self.applied = Some(hash);
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MAX_REVOCATION_ENTRIES, SeatToken};
    use std::fs;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("elnath-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn updates_create_merge_and_survive_a_failed_edit_or_a_corrupt_file() {
        let dir = temp("revocation-update");
        let path = dir.join("revoked.txt");
        let error = load_revocations(&path).err().unwrap();
        assert!(error.contains("does not exist") && error.contains("revoked.txt"));
        let token = SeatToken::issue(&[3; 32], Some(5), 42, 100, 60).unwrap();
        update_revocations(&path, |list| list.revoke_exact(&token)).unwrap();
        let list = update_revocations(&path, |list| list.set_client_cutoff(7, 9)).unwrap();
        assert_eq!(list.len(), 2);
        assert!(load_revocations(&path).unwrap() == list);
        // The file holds a digest, not the bearer credential.
        let good = fs::read_to_string(&path).unwrap();
        assert!(!good.contains(&token.to_hex()));

        assert!(update_revocations(&path, |_| Err("refused")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), good);

        let secret = "ab".repeat(32);
        for bad in [
            secret.clone(),
            format!("{good}{secret}\n"),
            format!("{good}{}\n", token.to_hex()),
        ] {
            fs::write(&path, &bad).unwrap();
            for error in [
                load_revocations(&path).err().unwrap(),
                update_revocations(&path, |_| Ok(())).err().unwrap(),
            ] {
                assert!(error.contains("revoked.txt"), "{error}");
                assert!(!error.contains(&secret) && !error.contains(&token.to_hex()));
            }
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
        }
        // Only the list and its lock remain: no temporary files.
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn concurrent_writers_keep_every_entry() {
        let dir = temp("revocation-writers");
        let path = dir.join("revoked.txt");
        std::thread::scope(|scope| {
            for writer in 0..4 {
                let path = &path;
                scope.spawn(move || {
                    for n in 0..5 {
                        update_revocations(path, |l| l.set_client_cutoff(writer * 5 + n, 1))
                            .unwrap();
                    }
                });
            }
        });
        assert_eq!(load_revocations(&path).unwrap().len(), 20);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_full_list_fits_the_file_bound_and_a_longer_file_is_refused() {
        let dir = temp("revocation-bound");
        let path = dir.join("revoked.txt");
        let mut text = String::from("elnath-revocations v1\r\n");
        for n in 0..MAX_REVOCATION_ENTRIES {
            text += &format!("token {n:064x} {}\r\n", u64::MAX);
        }
        assert_eq!(text.len(), RevocationList::MAX_FILE_BYTES);
        fs::write(&path, &text).unwrap();
        assert_eq!(
            load_revocations(&path).unwrap().len(),
            MAX_REVOCATION_ENTRIES
        );
        fs::write(&path, text + "\n").unwrap();
        assert!(load_revocations(&path).err().unwrap().contains("too large"));
        fs::remove_dir_all(dir).unwrap();
    }
}
