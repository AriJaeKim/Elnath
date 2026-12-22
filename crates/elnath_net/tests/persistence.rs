//! The server and solo game use the same atlas bytes, independent of peer IDs.
use bevy_app::AppExit;
use bevy_time::TimeUpdateStrategy;
use elnath_net::{
    LOOPBACK_KEY, LOOPBACK_SEAT_KEY, TICK, ZoneServer, enable_saves, load_atlas, server,
};
use std::fs;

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
