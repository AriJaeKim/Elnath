//! `restart_gift.rs` against the real `elnath_server --save`, killed without a
//! chance to save. One test per binary: see `convergence.rs`.
#[path = "common/child.rs"]
mod child;
mod common;
#[path = "common/gift.rs"]
mod gift;

use bevy_app::App;
use child::{Running, drain, lines_within, output_within};
use common::{addr, seat_file, udp::free_port};
use elnath_net::*;
use elnath_sim::RegionIntent::{Gift, Move};
use gift::{SEED, beside_a_resident, gifts, items};
use std::{
    fs,
    path::Path,
    process, thread,
    time::{Duration, Instant},
};

/// For anything a healthy server does in a few seconds.
const LIMIT: Duration = Duration::from_secs(60);
/// The server saves every 300 ticks, and a tick's save ends before the next
/// tick is published.
const PAST_A_CHECKPOINT: u64 = 310;

fn command(port: u16, save: &Path) -> process::Command {
    command_for(port, save, SEED, 1)
}

fn command_for(port: u16, save: &Path, seed: u64, players: usize) -> process::Command {
    let mut command = process::Command::new(env!("CARGO_BIN_EXE_elnath_server"));
    command
        .args(["--bind", &format!("127.0.0.1:{port}")])
        .args(["--seed", &seed.to_string()])
        .args(["--max-players", &players.to_string(), "--save"])
        .arg(save);
    command
}

fn serve(port: u16, save: &Path) -> Running {
    serve_with(&mut command(port, save))
}

/// A normal start must refuse without writing. Only the offline command
/// printed by the server can prepare this solo atlas for the next start.
fn refuse_then_import(port: u16, save: &Path, reason: &str) {
    let atlas = fs::read(save).unwrap();
    let seats = seat_file(save);
    let before = fs::read(&seats).ok();
    let (status, output, error) = output_within(&mut command(port, save), LIMIT);
    assert_eq!(status.and_then(|s| s.code()), Some(1), "{error}");
    assert_eq!(output, "");
    assert!(error.contains(reason), "{error}");
    assert!(
        error.contains("elnath_server --import-solo --save <path>"),
        "{error}"
    );
    assert_eq!(fs::read(&seats).ok(), before);
    assert_eq!(fs::read(save).unwrap(), atlas);

    let mut import = process::Command::new(env!("CARGO_BIN_EXE_elnath_server"));
    import.args(["--import-solo", "--save"]).arg(save);
    let (status, output, error) = output_within(&mut import, LIMIT);
    assert_eq!(status.and_then(|s| s.code()), Some(0), "{error}");
    assert!(output.starts_with("Imported world "), "{output}");
    assert_eq!(fs::read(save).unwrap(), atlas);
}

fn serve_with(command: &mut process::Command) -> Running {
    let mut server = Running::spawn(command);
    let errors = drain(server.0.stderr.take().unwrap());
    let banner = lines_within(server.0.stdout.take().unwrap(), 1, LIMIT);
    if !banner
        .iter()
        .any(|l| l.starts_with("Elnath UDP 127.0.0.1:"))
    {
        server.stop();
        panic!("{banner:?} {}", errors.join().unwrap());
    }
    server
}

/// Run the client in real time until `done`.
fn until(client: &mut App, what: &str, done: impl Fn(&OwnerState, &ZoneStamp) -> bool) -> ZoneView {
    let deadline = Instant::now() + LIMIT;
    loop {
        client.update();
        let view = ZoneView::read(client);
        if let (Some(owner), Some(stamp)) = (&view.owner, &view.stamp)
            && done(owner, stamp)
        {
            return view;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(2));
    }
}

/// Take seat 0 as the desktop does with `--token`. Returns the seat's number.
fn join(client: &mut App, port: u16) -> u32 {
    let token = SeatToken::issue(&LOOPBACK_SEAT_KEY, Some(0), 41, unix_now(), 3600).unwrap();
    join_udp(
        client,
        credentials(addr(port), LOOPBACK_KEY, &token).unwrap(),
    )
    .unwrap();
    let owner = until(client, "a seat", |_, _| true).owner.unwrap();
    assert_eq!(owner.slot, 0);
    owner.seq
}

/// The seat file that a real server writes for a new world.
fn foreign_seats(port: u16, save: &Path, seed: u64, players: usize) -> Vec<u8> {
    let mut server = serve_with(&mut command_for(port, save, seed, players));
    // The first tick saves, and the atlas is written last.
    let deadline = Instant::now() + LIMIT;
    while !save.exists() {
        assert!(Instant::now() < deadline, "timed out waiting for a save");
        thread::sleep(Duration::from_millis(20));
    }
    server.stop();
    // It is well formed, and good beside its own atlas.
    load_zone(save, seed, players).unwrap();
    fs::read(seat_file(save)).unwrap()
}

fn tick(view: &ZoneView) -> u64 {
    view.stamp.as_ref().unwrap().tick
}

#[test]
fn a_gift_resent_to_a_killed_and_restarted_server_binary_gives_one_item() {
    let (atlas, npc) = beside_a_resident();
    let dir = std::env::temp_dir().join(format!("elnath-restart-cli-{}", process::id()));
    fs::create_dir(&dir).unwrap();
    let save = dir.join("zone.save");
    let seats = seat_file(&save);
    fs::write(&save, atlas.save().unwrap()).unwrap();
    let port = free_port();

    // Explicitly migrate the solo save before starting the server.
    assert!(!seats.exists());
    refuse_then_import(port, &save, "is missing");
    let mut server = serve(port, &save);
    let mut client = client();
    client.finish();
    client.cleanup();
    assert_eq!(join(&mut client, port), 0);
    for seq in 1..5 {
        assert_eq!(submit(&mut client, Move([0; 3]), 1), Some(seq));
    }
    let first = submit(&mut client, Gift(npc, 0), 1).unwrap();
    assert_eq!(first, 5);
    let ran = until(&mut client, "the gift", |o, _| {
        (o.seq, o.remaining) == (first, 0)
    });
    assert_eq!(ran.owner.as_ref().unwrap().rejected, None);
    let saved = tick(&ran) + PAST_A_CHECKPOINT;
    until(&mut client, "a checkpoint", |_, s| s.tick >= saved);
    server.stop();
    let mut atlas = load_atlas(Some(&save), SEED, 1).unwrap();
    assert_eq!((items(&atlas).len(), gifts(&atlas)), (4, 1));

    // Solo play changes the atlas without touching the server's seat file.
    // The retry of gift #5 must still be a duplicate after re-import.
    atlas.step(&[Move([0; 3])]).unwrap();
    fs::write(&save, atlas.save().unwrap()).unwrap();
    refuse_then_import(
        port,
        &save,
        "has no checkpoint matching this atlas generation",
    );
    let mut server = serve(port, &save);
    leave(&mut client);
    for _ in 0..12 {
        client.update();
    }
    assert_eq!(join(&mut client, port), first);
    assert_eq!(resend(&mut client), Some(first));
    // The channel is ordered, so the new gift arrives after the repeated one.
    let now = tick(&until(&mut client, "a stamp", |_, _| true));
    let repeated = until(&mut client, "the repeat", |_, s| s.tick > now + 30);
    assert_eq!(repeated.owner.unwrap().inventory.items().len(), 4);
    let second = submit(&mut client, Gift(npc, 0), 1).unwrap();
    assert_eq!(second, first + 1);
    let ran = until(&mut client, "the new gift", |o, _| {
        (o.seq, o.remaining) == (second, 0)
    });
    let owner = ran.owner.as_ref().unwrap();
    // The new gift was possible, so the repeated one was as well.
    assert_eq!(owner.rejected, None);
    assert_eq!(owner.inventory.items().len(), 3);
    let saved = tick(&ran) + PAST_A_CHECKPOINT;
    until(&mut client, "a checkpoint", |_, s| s.tick >= saved);
    server.stop();
    let atlas = load_atlas(Some(&save), SEED, 1).unwrap();
    assert_eq!((items(&atlas).len(), gifts(&atlas)), (3, 2));

    // A changed seat file, or one from another world, stops the server before it
    // serves or writes.
    let (atlas, good) = (fs::read(&save).unwrap(), fs::read(&seats).unwrap());
    let text = String::from_utf8(good.clone()).unwrap();
    let lower = text.replace(&format!("\"seq\":{second}"), "\"seq\":0");
    assert_ne!(lower, text);
    let other = dir.join("seed.save");
    let seed = foreign_seats(port, &other, SEED + 1, 1);
    let same_seed = foreign_seats(port, &dir.join("same.save"), SEED, 1);
    let players = foreign_seats(port, &dir.join("players.save"), SEED, 2);
    for (bad, reason) in [
        (lower.as_bytes(), "is damaged"),
        (b"leak", "is damaged"),
        (b"", "is damaged"),
        (&seed, "belongs to another world"),
        (&players, "belongs to another world"),
        (
            &same_seed,
            "has no checkpoint matching this atlas generation",
        ),
    ] {
        fs::write(&seats, bad).unwrap();
        let (status, output, error) = output_within(&mut command(port, &save), LIMIT);
        assert_eq!(status.and_then(|s| s.code()), Some(1), "{status:?} {error}");
        assert_eq!(output, "");
        assert!(
            error.contains(&format!("The seat number file beside the save {reason}")),
            "{error}"
        );
        for hidden in ["leak", "zone.save", "checkpoints"] {
            assert!(!error.contains(hidden), "{error}");
        }
        assert_eq!(fs::read(&seats).unwrap(), bad);
        assert_eq!(fs::read(&save).unwrap(), atlas);
    }
    // The untouched files still serve.
    fs::write(&seats, good).unwrap();
    serve(port, &save).stop();

    // Same UDP endpoint, authenticated peer and slot, but another world.
    leave(&mut client);
    for _ in 0..12 {
        client.update();
    }
    let mut server = serve_with(&mut command_for(port, &other, SEED + 1, 1));
    assert_eq!(join(&mut client, port), 0);
    assert_eq!(resend(&mut client), None);
    let now = tick(&until(&mut client, "a stamp", |_, _| true));
    let seen = until(&mut client, "the new world", |_, s| s.tick > now + 30);
    assert_eq!(seen.owner.unwrap().seq, 0);
    server.stop();
    fs::remove_dir_all(dir).unwrap();
}
