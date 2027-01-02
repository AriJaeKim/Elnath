//! The server and solo game use the same atlas bytes, independent of peer IDs.
mod common;

use bevy_app::AppExit;
use bevy_time::TimeUpdateStrategy;
use elnath_net::{
    LOOPBACK_KEY, LOOPBACK_SEAT_KEY, TICK, ZoneSave, ZoneServer, enable_zone_saves, load_atlas,
    load_zone, server,
};
use std::fs;

#[test]
fn one_seat_solo_server_solo_preserves_digest() {
    use elnath_sim::RegionIntent::Gather;

    let path = std::env::temp_dir().join(format!("elnath-solo-{}.save", std::process::id()));
    assert!(!path.exists());
    // Same one-seat Atlas and loader as desktop RegionJournal, without rendering.
    let mut solo = load_atlas(None, 42, 1).unwrap();
    solo.step(&[Gather]).unwrap();
    fs::write(&path, solo.save().unwrap()).unwrap();
    assert!(load_zone(&path, 8, 2).is_err());
    ZoneSave::import_solo(&path).unwrap();
    let (incoming, save) = load_zone(&path, 8, 2).unwrap();
    assert_eq!(incoming.digest().unwrap(), solo.digest().unwrap());
    let mut app = server(incoming, LOOPBACK_KEY, LOOPBACK_SEAT_KEY, None);
    enable_zone_saves(&mut app, save);
    app.insert_resource(TimeUpdateStrategy::ManualDuration(TICK));
    app.finish();
    app.cleanup();
    app.update();
    app.world_mut().write_message(AppExit::Success);
    app.update();
    let zone = app.world().resource::<ZoneServer>();
    assert_eq!(zone.atlas().tick(), solo.tick() + 1);
    let mut resumed = load_atlas(Some(&path), 8, 1).unwrap();
    let uninterrupted = elnath_net::replay(solo, zone.frames()).unwrap();
    assert_eq!(resumed.digest().unwrap(), uninterrupted.digest().unwrap());
    assert_eq!(resumed.save().unwrap(), zone.atlas().save().unwrap());
    drop(app);

    // Solo play advances past both server generations without writing seats.
    resumed.step(&[Gather]).unwrap();
    let bytes = resumed.save().unwrap();
    fs::write(&path, &bytes).unwrap();
    let seats = common::seat_file(&path);
    let old = fs::read(&seats).unwrap();
    let error = load_zone(&path, 8, 1).err().unwrap();
    assert!(
        error
            .to_string()
            .contains("no checkpoint matching this atlas generation")
    );
    assert_eq!(fs::read(&seats).unwrap(), old);
    ZoneSave::import_solo(&path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let (imported, _) = load_zone(&path, 8, 1).unwrap();
    assert_eq!(imported.save().unwrap(), bytes);
    assert!(common::remove_zone_save(&path));
}

/// Ticks of a dodge from its start to the next action, 20 of them in motion.
const DODGE_TOTAL_TICKS: u8 = 44;

#[test]
fn a_dodge_survives_solo_server_solo_at_every_phase() {
    for (elapsed, phase) in [
        (1, "before the evade window"),
        (4, "entering the evade window"),
        (15, "last evade tick next"),
        (20, "entering recovery"),
        (43, "last recovery tick next"),
    ] {
        hand_off_mid_dodge(elapsed, phase);
    }
}

fn hand_off_mid_dodge(elapsed: u8, phase: &str) {
    use elnath_sim::RegionIntent::{Dodge, Move};

    let path = std::env::temp_dir().join(format!(
        "elnath-dodge-{elapsed}-{}.save",
        std::process::id()
    ));
    common::remove_zone_save(&path);
    let idle = [Move([0; 3])];
    let mut solo = load_atlas(None, 42, 1).unwrap();
    solo.step(&[Dodge([3, 4])]).unwrap();
    for _ in 1..elapsed {
        solo.step(&idle).unwrap();
    }
    let dodge = solo.region([0, 0]).unwrap().dodge(0).unwrap();
    assert_eq!(dodge.remaining_ticks(), DODGE_TOTAL_TICKS - elapsed);
    assert_eq!(dodge.motion_ticks(), 20_u8.saturating_sub(elapsed));

    // Solo to server: the dodge arrives as it was saved.
    let bytes = solo.save().unwrap();
    fs::write(&path, &bytes).unwrap();
    ZoneSave::import_solo(&path).unwrap();
    let (incoming, save) = load_zone(&path, 42, 1).unwrap();
    assert_eq!(incoming.save().unwrap(), bytes, "{phase}");

    // The server runs one tick of it and saves on exit.
    let mut app = server(incoming, LOOPBACK_KEY, LOOPBACK_SEAT_KEY, None);
    enable_zone_saves(&mut app, save);
    let mut app = common::manual(app);
    app.update();
    app.world_mut().write_message(AppExit::Success);
    app.update();
    assert_eq!(app.world().resource::<ZoneServer>().fault(), None);
    drop(app);

    // Server to solo: the rest plays out as if the server had never run.
    let mut resumed = load_atlas(Some(&path), 42, 1).unwrap();
    solo.step(&idle).unwrap();
    for _ in elapsed..=DODGE_TOTAL_TICKS {
        let (left, right) = (
            resumed.region([0, 0]).unwrap(),
            solo.region([0, 0]).unwrap(),
        );
        assert_eq!(left.dodge(0), right.dodge(0), "{phase}");
        assert_eq!(left.stamina(0), right.stamina(0), "{phase}");
        assert_eq!(left.actor(0), right.actor(0), "{phase}");
        assert_eq!(resumed.digest().unwrap(), solo.digest().unwrap(), "{phase}");
        assert_eq!(resumed.save().unwrap(), solo.save().unwrap(), "{phase}");
        resumed.step(&idle).unwrap();
        solo.step(&idle).unwrap();
    }
    assert_eq!(solo.region([0, 0]).unwrap().dodge(0), None);
    assert!(common::remove_zone_save(&path));
}

#[test]
fn server_checkpoints_on_ticks_and_exit_and_refuses_damaged_files() {
    let path = std::env::temp_dir().join(format!("elnath-server-{}.save", std::process::id()));
    let (atlas, save) = load_zone(&path, 8, 1).unwrap();
    let mut app = server(atlas, LOOPBACK_KEY, LOOPBACK_SEAT_KEY, None);
    enable_zone_saves(&mut app, save);
    app.insert_resource(TimeUpdateStrategy::ManualDuration(TICK));
    app.finish();
    app.cleanup();
    app.update();
    let initial = fs::read(&path).unwrap();
    let initial_seats = fs::read(common::seat_file(&path)).unwrap();
    for _ in 0..299 {
        app.update();
    }
    assert_eq!(fs::read(&path).unwrap(), initial);
    app.update();
    let checkpoint = load_atlas(Some(&path), 42, 1).unwrap();
    assert_eq!(checkpoint.tick(), 300);
    assert_eq!(checkpoint.seed(), 8);
    app.world_mut().write_message(AppExit::Success);
    app.update();
    let resumed = load_atlas(Some(&path), 42, 1).unwrap();
    assert_eq!(resumed.tick(), 301);
    assert_eq!(
        resumed.save().unwrap(),
        app.world().resource::<ZoneServer>().atlas().save().unwrap()
    );
    // Let the success message expire so only the next one can trigger a save.
    for _ in 0..3 {
        app.update();
    }
    let before = fs::read(&path).unwrap();
    app.update();
    assert_eq!(fs::read(&path).unwrap(), before);
    // Bevy reports Ctrl+C as an error exit with code 130. It must still save.
    app.world_mut().write_message(AppExit::from_code(130));
    app.update();
    let atlas = app.world().resource::<ZoneServer>().atlas();
    assert!(atlas.tick() > resumed.tick());
    assert_ne!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read(&path).unwrap(), atlas.save().unwrap());

    drop(app);

    // The library alone must not enable persistence for a rolled-back pair,
    // even when the operator also lost the local mark.
    fs::write(&path, &initial).unwrap();
    fs::write(common::seat_file(&path), initial_seats).unwrap();
    let start = || {
        let (atlas, save) = load_zone(&path, 8, 1)?;
        let mut app = server(atlas, LOOPBACK_KEY, LOOPBACK_SEAT_KEY, None);
        enable_zone_saves(&mut app, save);
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    assert!(
        start()
            .unwrap_err()
            .to_string()
            .contains("--restore-backup")
    );
    fs::remove_file(common::mark_file(&path)).unwrap();
    assert!(
        start()
            .unwrap_err()
            .to_string()
            .contains("--min-generation")
    );
    assert!(!common::mark_file(&path).exists());

    fs::write(&path, b"damaged").unwrap();
    assert!(load_atlas(Some(&path), 42, 1).is_err());
    assert!(load_zone(&path, 42, 1).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"damaged");
    assert!(common::remove_zone_save(&path));
}
