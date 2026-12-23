//! The server and solo game use the same atlas bytes, independent of peer IDs.
use bevy_app::AppExit;
use bevy_time::TimeUpdateStrategy;
use elnath_net::{
    LOOPBACK_KEY, LOOPBACK_SEAT_KEY, TICK, ZoneServer, enable_saves, load_atlas,
    load_atlas_with_trust_decay, server,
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
    let incoming = load_atlas(Some(&path), 8, 2).unwrap();
    assert_eq!(incoming.digest().unwrap(), solo.digest().unwrap());
    let mut app = server(incoming, LOOPBACK_KEY, LOOPBACK_SEAT_KEY, None);
    enable_saves::<ZoneServer>(&mut app, path.clone());
    app.insert_resource(TimeUpdateStrategy::ManualDuration(TICK));
    app.finish();
    app.cleanup();
    app.update();
    app.world_mut().write_message(AppExit::Success);
    app.update();
    let zone = app.world().resource::<ZoneServer>();
    assert_eq!(zone.atlas().tick(), solo.tick() + 1);
    let resumed = load_atlas(Some(&path), 8, 1).unwrap();
    let uninterrupted = elnath_net::replay(solo, zone.frames()).unwrap();
    assert_eq!(resumed.digest().unwrap(), uninterrupted.digest().unwrap());
    assert_eq!(resumed.save().unwrap(), zone.atlas().save().unwrap());
    fs::remove_file(path).unwrap();
}

#[test]
fn trust_decay_is_opt_in_and_a_saved_setting_survives_either_loader() {
    let path = std::env::temp_dir().join(format!("elnath-decay-{}.save", std::process::id()));
    assert!(!path.exists());
    let plain = load_atlas(Some(&path), 42, 1).unwrap();
    assert_eq!(plain.trust_decay(), None);
    fs::write(&path, plain.save().unwrap()).unwrap();
    let enabled = load_atlas_with_trust_decay(Some(&path), 42, 1).unwrap();
    let decay = enabled.trust_decay().unwrap();
    assert_eq!((decay.per_day, decay.floor, decay.from_day), (1, 2, 0));
    // The setting is the only difference, and it is saved with the world.
    assert_ne!(enabled.digest().unwrap(), plain.digest().unwrap());
    let saved = enabled.save().unwrap();
    fs::write(&path, &saved).unwrap();
    for load in [load_atlas, load_atlas_with_trust_decay] {
        assert_eq!(load(Some(&path), 42, 1).unwrap().save().unwrap(), saved);
    }
    fs::remove_file(path).unwrap();
}

#[test]
fn server_checkpoints_on_ticks_and_exit_and_refuses_damaged_files() {
    let path = std::env::temp_dir().join(format!("elnath-server-{}.save", std::process::id()));
    let atlas = load_atlas(Some(&path), 8, 1).unwrap();
    let mut app = server(atlas, LOOPBACK_KEY, LOOPBACK_SEAT_KEY, None);
    enable_saves::<ZoneServer>(&mut app, path.clone());
    app.insert_resource(TimeUpdateStrategy::ManualDuration(TICK));
    app.finish();
    app.cleanup();
    app.update();
    let initial = fs::read(&path).unwrap();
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

    fs::write(&path, b"damaged").unwrap();
    assert!(load_atlas(Some(&path), 42, 1).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"damaged");
    fs::remove_file(path).unwrap();
}
