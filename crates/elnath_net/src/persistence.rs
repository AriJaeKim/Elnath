//! Shared file boundary for the solo journal and the authoritative server.
use bevy_app::{App, AppExit, Last};
use bevy_ecs::prelude::*;
use elnath_core::TICKS_PER_SECOND;
use elnath_sim::Atlas;
use elnath_worldgen::generate;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const CHECKPOINT_TICKS: u64 = 5 * TICKS_PER_SECOND as u64;

/// Only a missing file starts a new world. A malformed save must survive intact.
pub fn load_atlas(
    path: Option<&Path>,
    seed: u64,
    actors: usize,
) -> Result<Atlas, Box<dyn std::error::Error>> {
    if let Some(path) = path {
        match fs::read(path) {
            Ok(bytes) => return Ok(Atlas::restore(generate, &bytes)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(Atlas::new(seed, actors, generate)?)
}

fn write(path: &Path, atlas: &Atlas) -> io::Result<()> {
    let bytes = atlas.save()?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&tmp)?;
    let written = file.write_all(&bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(&tmp, path));
    // Only clean up after our own create_new succeeded. A collision
    // belongs to another attempt and must survive untouched.
    if result.is_err()
        && let Err(error) = fs::remove_file(&tmp)
    {
        eprintln!("Could not remove failed checkpoint {tmp:?}: {error}");
    }
    result
}

#[derive(Resource)]
struct SavePath(PathBuf);

/// Acknowledge a new expedition operation only after its atlas is durable.
pub(crate) fn checkpoint_turn(world: &World, atlas: &Atlas) -> io::Result<()> {
    if let Some(path) = world.get_resource::<SavePath>() {
        write(&path.0, atlas)?;
    }
    Ok(())
}

/// Checkpoint after fixed ticks and on exit, including the server's Ctrl+C.
/// File I/O never supplies a simulation input.
pub fn enable_saves<T: Resource + AsRef<Atlas>>(app: &mut App, path: PathBuf) {
    app.insert_resource(SavePath(path.clone()));
    let mut last = None;
    app.add_systems(
        Last,
        move |authority: Res<T>, mut exits: ResMut<Messages<AppExit>>| {
            // A failed turn checkpoint already requested an error exit.
            // Never retry that unacknowledged state in the exit schedule.
            if exits.get_cursor().read(&exits).any(AppExit::is_error) {
                return;
            }
            let atlas: &Atlas = (*authority).as_ref();
            if exits.is_empty()
                && last.is_some_and(|tick| atlas.tick().saturating_sub(tick) < CHECKPOINT_TICKS)
            {
                return;
            }
            if let Err(error) = write(&path, atlas) {
                eprintln!("Could not save {}: {error}", path.display());
                exits.write(AppExit::error());
            }
            last = Some(atlas.tick());
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_replace_cleans_only_the_temp_file_it_created() {
        let path = std::env::temp_dir().join(format!("elnath-replace-{}", std::process::id()));
        let atlas = load_atlas(None, 8, 1).unwrap();
        // A directory at the destination makes the final rename fail.
        fs::create_dir(&path).unwrap();
        assert!(write(&path, &atlas).is_err());
        fs::remove_dir(&path).unwrap();
        write(&path, &atlas).unwrap();
        assert_eq!(fs::read(&path).unwrap(), atlas.save().unwrap());
        fs::remove_file(&path).unwrap();

        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut existing = fs::File::create_new(&tmp).unwrap();
        existing.write_all(b"occupied").unwrap();
        drop(existing);
        assert_eq!(
            write(&path, &atlas).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&tmp).unwrap(), b"occupied");
        fs::remove_file(tmp).unwrap();
    }
}
